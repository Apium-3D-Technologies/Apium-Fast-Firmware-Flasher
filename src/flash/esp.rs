use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use espflash::{
    connection::{Connection, Port, ResetAfterOperation, ResetBeforeOperation},
    flasher::Flasher,
    image_format::Segment,
    target::{Chip, ProgressCallbacks},
};
use serialport::UsbPortInfo;

use super::{Erase, Job, Prepared, Stage, Verification};
use crate::devices::Device;

pub(super) fn run(plan: &Prepared, target: &Device, job: &mut Job<'_>) -> Result<Verification> {
    let path = target
        .serial_path()?
        .to_str()
        .context("Unsupported serial port name")?;
    let chip = plan.board.mcu.parse::<Chip>()?;
    let deadline = plan.settings.wait.map(|duration| Instant::now() + duration);
    let mut reset = ResetBeforeOperation::DefaultReset;
    let mut flasher = loop {
        job.check()?;
        let port = open(path)?;
        let info = UsbPortInfo {
            vid: target.vid.unwrap_or_default(),
            pid: target.pid.unwrap_or_default(),
            serial_number: target.serial.clone(),
            manufacturer: None,
            product: None,
            location: None,
            interface: None,
        };
        let connection = Connection::new(port, info, ResetAfterOperation::HardReset, reset, 115200);
        match Flasher::connect(
            connection,
            true,
            true,
            false,
            Some(chip),
            plan.settings.baud,
        ) {
            Ok(flasher) => break flasher,
            Err(error) => {
                if matches!(error, espflash::Error::ChipMismatch(..))
                    || deadline.is_none_or(|end| Instant::now() >= end)
                {
                    return Err(error).context(plan.board.instructions.clone());
                }
                job.emit(Stage::WaitingForBootloader, &plan.board.instructions, None);
                reset = ResetBeforeOperation::NoReset;
                job.wait()?;
            }
        }
    };
    ensure!(
        !flasher.secure_download_mode(),
        "ESP secure download mode prevents verified flashing."
    );
    let capacity = flasher.device_info()?.flash_size.size();
    let mut aligned = Vec::with_capacity(plan.firmware.segments.len());
    for segment in &plan.firmware.segments {
        let mut bytes = segment.data.clone();
        bytes.resize(bytes.len().next_multiple_of(4), 0xff);
        ensure!(
            segment.address as usize + bytes.len() <= capacity as usize,
            "Firmware exceeds the detected ESP flash capacity."
        );
        aligned.push((segment.address, bytes));
    }
    let segments: Vec<_> = aligned
        .iter()
        .map(|(address, bytes)| Segment::new(*address, bytes))
        .collect();

    job.mutate()?;
    if plan.settings.erase == Erase::Chip {
        job.emit(Stage::Erasing, "Erasing ESP flash", None);
        flasher.erase_flash()?;
    }
    let mut progress = EspProgress {
        job,
        finished: 0,
        total: segments.len(),
        blocks: 1,
    };
    flasher.write_bins_to_flash(&segments, &mut progress)?;
    job.emit(Stage::Restarting, "ESP flash verified and reset", Some(1.0));
    Ok(Verification::Verified)
}

fn open(path: &str) -> Result<Port> {
    serialport::new(path, 115200)
        .timeout(Duration::from_secs(3))
        .open_native()
        .context("Could not open the ESP serial port. Run `afk guide permissions`.")
}

struct EspProgress<'a, 'b> {
    job: &'a mut Job<'b>,
    finished: usize,
    total: usize,
    blocks: usize,
}

impl ProgressCallbacks for EspProgress<'_, '_> {
    fn init(&mut self, address: u32, total: usize) {
        self.blocks = total.max(1);
        self.job.emit(
            Stage::Writing,
            format!("Writing ESP image at 0x{address:08x}"),
            Some(self.finished as f64 / self.total as f64),
        );
    }

    fn update(&mut self, current: usize) {
        let fraction = (self.finished as f64 + (current as f64 / self.blocks as f64).min(1.0))
            / self.total as f64;
        self.job
            .emit(Stage::Writing, "Writing ESP flash", Some(fraction));
    }

    fn verifying(&mut self) {
        self.job.emit(Stage::Verifying, "Verifying ESP flash", None);
    }

    fn finish(&mut self, _skipped: bool) {
        self.finished += 1;
    }
}
