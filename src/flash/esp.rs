use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use espflash::{
    connection::{Connection, Port, ResetAfterOperation, ResetBeforeOperation},
    flasher::{FlashSize, Flasher},
    image_format::Segment,
    target::{Chip, ProgressCallbacks},
};
use serialport::UsbPortInfo;

use super::{Erase, Job, Prepared, Stage, Verification};
use crate::devices::Device;

pub(super) fn run(plan: &Prepared, target: &Device, job: &mut Job<'_>) -> Result<Verification> {
    if plan.board.mcu == "esp8266" {
        return super::esp8266::run(plan, target, job);
    }
    let chip = plan.board.mcu.parse::<Chip>()?;
    let deadline = plan.settings.wait.map(|duration| Instant::now() + duration);
    let mut reset = ResetBeforeOperation::DefaultReset;
    let mut flasher = loop {
        job.check()?;
        let connection = connect(target, reset)?;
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
    if chip == Chip::Esp32 {
        // ESP32 ROM predates GET_SECURITY_INFO. Read only the public status fields
        // documented in Espressif's esptool targets/esp32.py; never read key blocks.
        let crypt = flasher.connection().read_reg(0x3ff5_a000)?;
        let boot = flasher.connection().read_reg(0x3ff5_a018)?;
        validate_security(u32::from(boot & 0x30 != 0), ((crypt >> 20) & 0x7f) as u8)?;
    } else {
        let info = flasher
            .security_info()
            .context("Cannot determine ESP security state; no erase or write performed")?;
        validate_security(info.flags, info.flash_crypt_cnt)?;
    }
    let flash_size = flash_size(flasher.connection(), chip)?;
    let capacity = flash_size.size();
    ensure!(
        capacity <= plan.board.controller().flash_size,
        "Detected ESP flash exceeds the profile's supported range"
    );
    flasher.set_flash_size(flash_size);
    job.evidence.physical_flash_capacity = Some(capacity);
    job.evidence.chip_identity = Some(format!("{chip}, {capacity} bytes detected flash"));
    if plan.erase_only.is_some() {
        let range = plan.erase_range(Some(capacity))?;
        ensure!(
            range.start == 0 && range.end == capacity,
            "ESP standalone erase requires detected full flash"
        );
        job.mutate()?;
        job.emit(
            Stage::Erasing,
            "Erasing ESP flash including flash bootloader",
            None,
        );
        flasher.erase_flash()?;
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("blank.bin");
        let mut address = range.start;
        while address < range.end {
            job.check()?;
            let size = (range.end - address).min(64 * 1024);
            flasher.read_flash(address, size, 4096, 1, path.clone())?;
            let data = std::fs::read(&path)?;
            ensure!(data.len() == size as usize, "Incomplete ESP blank readback");
            super::erase::verify_blank(address, &data)?;
            address += size;
            job.evidence.bytes_verified += u64::from(size);
            job.emit(
                Stage::Verifying,
                "Verifying erased ESP flash",
                Some(f64::from(address) / f64::from(capacity)),
            );
        }
        job.evidence.verification_method = Some("blank-readback".into());
        return Ok(Verification::Verified);
    }
    let mut aligned = Vec::new();
    if plan.settings.erase == Erase::Page {
        job.emit(
            Stage::Connecting,
            "Reading ESP erase sectors to preserve existing data",
            None,
        );
        let directory = tempfile::tempdir()?;
        for (_, range) in plan.board.controller().touched_sectors(
            &plan.firmware.segments,
            plan.board.flash_start,
            plan.board.flash_end,
        )? {
            job.check()?;
            ensure!(
                range.end <= capacity,
                "Erase exceeds detected flash capacity"
            );
            let path = directory.path().join("sector.bin");
            flasher.read_flash(range.start, range.end - range.start, 4096, 1, path.clone())?;
            let bytes = std::fs::read(path)?;
            ensure!(
                bytes.len() == (range.end - range.start) as usize,
                "Incomplete preservation read"
            );
            let merged =
                crate::controllers::preserve_sector(range.start, bytes, &plan.firmware.segments)?;
            aligned.push((merged.address, merged.data));
        }
    } else {
        for segment in &plan.firmware.segments {
            let mut bytes = segment.data.clone();
            bytes.resize(bytes.len().next_multiple_of(4), 0xff);
            ensure!(
                segment.address as usize + bytes.len() <= capacity as usize,
                "Firmware exceeds detected flash capacity"
            );
            aligned.push((segment.address, bytes));
        }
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
    for segment in &segments {
        progress.job.check()?;
        flasher.write_bins_to_flash(std::slice::from_ref(segment), &mut progress)?;
    }
    job.check()?;
    job.evidence.bytes_verified = aligned.iter().map(|(_, data)| data.len() as u64).sum();
    job.evidence.verification_method = Some("espflash-checksum".into());
    job.evidence.restart_requested = true;
    flasher.connection().reset()?;
    job.emit(Stage::Restarting, "ESP flash verified and reset", Some(1.0));
    Ok(Verification::Verified)
}

pub(super) fn reset(target: &Device) -> Result<()> {
    connect(target, ResetBeforeOperation::NoReset)?.reset()?;
    Ok(())
}

pub(super) fn boot_only(
    board: &crate::boards::Board,
    target: &Device,
    job: &Job<'_>,
) -> Result<()> {
    job.check()?;
    let mut connection = connect(target, ResetBeforeOperation::DefaultReset)?;
    connection
        .begin()
        .with_context(|| board.instructions.clone())?;
    job.check()?;
    let matches = if board.mcu == "esp8266" {
        super::esp8266::identify(&mut connection)?
    } else {
        connection.detect_chip(false)? == board.mcu.parse::<Chip>()?
    };
    ensure!(
        matches,
        "ESP ROM identity does not match the selected profile"
    );
    Ok(())
}

pub(super) fn connect(target: &Device, before: ResetBeforeOperation) -> Result<Connection> {
    let path = target
        .serial_path()?
        .to_str()
        .context("Unsupported serial port name")?;
    let port = open(path)?;
    Ok(Connection::new(
        port,
        UsbPortInfo {
            vid: target.vid.unwrap_or_default(),
            pid: target.pid.unwrap_or_default(),
            serial_number: target.serial.clone(),
            manufacturer: None,
            product: None,
            location: None,
            interface: None,
        },
        ResetAfterOperation::NoResetNoStub,
        before,
        115200,
    ))
}

pub(super) fn flash_size(connection: &mut Connection, chip: Chip) -> Result<FlashSize> {
    let spi = chip.spi_registers();
    let (length_register, length) = spi
        .miso_length()
        .map_or((spi.usr1(), 23 << 8), |addr| (addr, 23));
    let jedec = read_jedec(
        connection,
        spi.cmd(),
        spi.w0(),
        [
            (spi.usr(), (1 << 31) | (1 << 28)),
            (length_register, length),
            (spi.usr2(), (7 << 28) | 0x9f),
            (spi.w0(), 0),
        ],
    )?;
    FlashSize::from_detected((jedec >> 16) as u8)
        .context("ESP flash capacity could not be confirmed")
}

pub(super) fn read_jedec(
    connection: &mut Connection,
    command: u32,
    data: u32,
    registers: [(u32, u32); 4],
) -> Result<u32> {
    let mut previous = [0; 4];
    for (&(address, _), saved) in registers.iter().zip(&mut previous) {
        *saved = connection.read_reg(address)?;
    }
    let result = (|| -> Result<u32> {
        for (address, value) in registers {
            connection.write_reg(address, value, None)?;
        }
        connection.write_reg(command, 1 << 18, None)?;
        for _ in 0..32 {
            if connection.read_reg(command)? & (1 << 18) == 0 {
                let id = connection.read_reg(data)? & 0x00ff_ffff;
                ensure!(
                    !matches!(id as u8, 0 | 0xff),
                    "Unknown JEDEC flash ID {id:06x}"
                );
                return Ok(id);
            }
        }
        anyhow::bail!("ESP flash identification timed out");
    })();
    let mut restoration = Ok(());
    for ((address, _), value) in registers.into_iter().zip(previous) {
        if let Err(error) = connection.write_reg(address, value, None) {
            restoration = Err(error);
        }
    }
    let id = result?;
    restoration.context("Could not restore ESP SPI configuration")?;
    Ok(id)
}

fn open(path: &str) -> Result<Port> {
    serialport::new(path, 115200)
        .timeout(Duration::from_secs(3))
        .dtr_on_open(false)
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

fn validate_security(flags: u32, crypt_counter: u8) -> Result<()> {
    ensure!(
        flags & 1 == 0 && crypt_counter.count_ones().is_multiple_of(2),
        "Secure Boot or Flash Encryption is enabled. AFK will not erase or overwrite secured firmware automatically"
    );
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn secured_firmware_is_not_overwritten() {
        assert!(validate_security(1, 0).is_err());
        assert!(validate_security(0, 1).is_err());
        assert!(validate_security(0, 7).is_err());
        assert!(validate_security(0, 0).is_ok());
        assert!(validate_security(0, 3).is_ok());
    }
}
