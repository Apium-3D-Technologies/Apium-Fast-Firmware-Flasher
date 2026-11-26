mod avr;
mod dfu;
mod esp;
mod sam;
mod uart;
mod uf2;

use std::{
    fs::{self, File, OpenOptions},
    hash::{DefaultHasher, Hash, Hasher},
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, anyhow, bail, ensure};
use clap::ValueEnum;
use serde::Serialize;

use crate::{
    boards::{Board, Protocol},
    devices::{self, Device, POLL_INTERVAL},
    firmware::{self, Firmware, Source},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ValueEnum)]
pub enum Erase {
    #[default]
    Page,
    Chip,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Settings {
    pub protocol: Option<Protocol>,
    pub baud: Option<u32>,
    pub erase: Erase,
    pub confirmed_erase: bool,
    pub allow_unverified: bool,
    pub wait: Option<Duration>,
}

impl Settings {
    pub fn validate(self, board: &Board) -> Result<Protocol> {
        let protocol = self.protocol.unwrap_or(board.protocol);
        ensure!(
            protocol == board.protocol,
            "Protocol {} requires a matching board profile.",
            protocol.name()
        );
        ensure!(
            self.erase != Erase::Chip || (board.chip_erase && self.confirmed_erase),
            "Full-chip erase requires a compatible board profile and explicit confirmation."
        );
        ensure!(
            protocol != Protocol::SamBa || (self.erase == Erase::Chip && self.confirmed_erase),
            "Arduino Due uploads erase both flash banks. Use --erase chip --yes to confirm."
        );
        ensure!(
            protocol != Protocol::Uf2 || self.allow_unverified,
            "UF2 drive uploads require --allow-unverified because this transport cannot read back flash."
        );
        ensure!(self.baud != Some(0), "Baud rate must be greater than zero.");
        ensure!(
            self.baud.is_none()
                || matches!(
                    protocol,
                    Protocol::Stk500v1
                        | Protocol::Stk500v2
                        | Protocol::Jtag2Updi
                        | Protocol::Esp
                        | Protocol::Stm32Uart
                ),
            "This transport has no baud rate."
        );
        Ok(protocol)
    }
}

pub struct Prepared {
    pub board: &'static Board,
    pub protocol: Protocol,
    pub device: Option<Device>,
    pub settings: Settings,
    pub firmware: Firmware,
}

impl Prepared {
    pub fn new(
        board: &'static Board,
        device: Option<Device>,
        settings: Settings,
        source: &Source,
    ) -> Result<Self> {
        let protocol = settings.validate(board)?;
        if let Some(device) = &device {
            ensure!(
                device.compatible(board),
                "The selected device is incompatible with {}.",
                board.name
            );
        }
        let firmware = firmware::load(source, board, protocol)?;
        if protocol == Protocol::SamBa {
            sam::validate_boot_vectors(&firmware.segments)?;
        }
        Ok(Self {
            board,
            protocol,
            device,
            settings,
            firmware,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    Connecting,
    WaitingForBootloader,
    Erasing,
    Writing,
    Verifying,
    Restarting,
}

#[derive(Clone, Debug)]
pub struct Progress {
    pub stage: Stage,
    pub message: String,
    pub fraction: Option<f64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Verification {
    Verified,
    Unverified,
}

#[derive(Debug, Serialize)]
pub struct Report {
    pub board: &'static str,
    pub protocol: Protocol,
    pub device: String,
    pub firmware: String,
    pub ranges: Vec<firmware::Range>,
    pub verification: Verification,
    /// Successfully transferred firmware payload, excluding framing and page padding.
    pub bytes_written: u64,
}

#[derive(Clone, Default)]
pub struct Cancel(Arc<AtomicBool>);

impl Cancel {
    pub fn request(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    pub fn requested(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum FailureKind {
    Flash,
    Target,
    Cancelled,
}

#[derive(Debug, thiserror::Error)]
#[error("{message}")]
pub struct Failure {
    pub kind: FailureKind,
    pub message: String,
}

struct Job<'a> {
    cancel: &'a Cancel,
    progress: &'a mut dyn FnMut(Progress),
    changed: bool,
}

impl Job<'_> {
    fn emit(&mut self, stage: Stage, message: impl Into<String>, fraction: Option<f64>) {
        (self.progress)(Progress {
            stage,
            message: message.into(),
            fraction,
        });
    }

    fn check(&self) -> Result<()> {
        ensure!(!self.cancel.requested(), Cancelled);
        Ok(())
    }

    fn mutate(&mut self) -> Result<()> {
        self.check()?;
        self.changed = true;
        Ok(())
    }

    fn wait(&self) -> Result<()> {
        self.check()?;
        thread::sleep(POLL_INTERVAL);
        Ok(())
    }
}

#[derive(Debug, thiserror::Error)]
#[error("Upload cancelled.")]
struct Cancelled;

pub fn execute(
    plan: Prepared,
    cancel: &Cancel,
    mut progress: impl FnMut(Progress),
) -> Result<Report, Failure> {
    let mut job = Job {
        cancel,
        progress: &mut progress,
        changed: false,
    };
    let run = || -> Result<Report, Failure> {
        job.check().map_err(target_failure)?;
        job.emit(Stage::Connecting, "Checking target", None);
        let (target, _lock) = find_target(&plan, &mut job).map_err(target_failure)?;
        let result = match plan.protocol {
            Protocol::Stk500v1 | Protocol::Stk500v2 | Protocol::Jtag2Updi => {
                avr::run(&plan, &target, &mut job)
            }
            Protocol::Stm32Dfu => dfu::run(&plan, &target, &mut job),
            Protocol::Stm32Uart => uart::run(&plan, &target, &mut job),
            Protocol::SamBa => sam::run(&plan, &target, &mut job),
            Protocol::Esp => esp::run(&plan, &target, &mut job),
            Protocol::Uf2 => uf2::run(&plan, &target, &mut job),
        };
        let verification = result.map_err(|error| {
            let kind = if error.is::<Cancelled>() { FailureKind::Cancelled } else { FailureKind::Flash };
            let mut message = format!("{error:#}");
            if job.changed {
                message.push_str(" The target may contain an incomplete firmware image. Re-enter the bootloader before retrying.");
            }
            Failure { kind, message }
        })?;
        let ranges = plan.firmware.ranges();
        Ok(Report {
            bytes_written: plan
                .firmware
                .segments
                .iter()
                .map(|segment| segment.data.len() as u64)
                .sum(),
            board: &plan.board.id,
            protocol: plan.protocol,
            device: target.id,
            firmware: plan.firmware.name,
            ranges,
            verification,
        })
    };
    run()
}

fn lock_target(device: &Device, protocol: Protocol) -> Result<File> {
    let dir = crate::aliases::location()?.join("locks");
    fs::create_dir_all(&dir)?;
    let mut hash = DefaultHasher::new();
    if matches!(protocol, Protocol::SamBa | Protocol::Uf2)
        && let Some(location) = &device.location
    {
        location.hash(&mut hash);
    } else if let [port] = device.ports.as_slice() {
        let path = fs::canonicalize(port).unwrap_or_else(|_| port.clone());
        if cfg!(windows) {
            path.to_string_lossy().to_ascii_uppercase().hash(&mut hash);
        } else {
            path.hash(&mut hash);
        }
    } else {
        device.id.hash(&mut hash);
    }
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join(format!("{:016x}.lock", hash.finish())))?;
    file.try_lock()
        .context("The selected target is already being used by another afk process")?;
    Ok(file)
}

fn target_failure(error: anyhow::Error) -> Failure {
    let kind = if error.is::<Cancelled>() {
        FailureKind::Cancelled
    } else {
        FailureKind::Target
    };
    Failure {
        kind,
        message: format!("{error:#}"),
    }
}

fn find_target(plan: &Prepared, job: &mut Job<'_>) -> Result<(Device, File)> {
    let is_boot_volume = matches!(plan.protocol, Protocol::Uf2 | Protocol::Stm32Dfu);
    let initial = devices::scan()?;
    let selected = match &plan.device {
        Some(device) if device.id.starts_with("explicit:") => Some(device.clone()),
        Some(device) => {
            let current = devices::by_id(&initial, &device.id)?;
            ensure!(
                device.same_attachment(current),
                "The selected connection changed. Identify the target again."
            );
            Some(if device.ports.len() == 1 && current.ports.len() > 1 {
                let mut selected = current.clone();
                selected.ports.clone_from(&device.ports);
                selected
            } else {
                current.clone()
            })
        }
        None => None,
    };
    let lock = selected
        .as_ref()
        .map(|device| lock_target(device, plan.protocol))
        .transpose()?;
    let lock_selected = |device| {
        let lock = if let Some(lock) = lock {
            lock
        } else {
            lock_target(&device, plan.protocol)?
        };
        Ok((device, lock))
    };
    if !is_boot_volume {
        return lock_selected(selected.ok_or_else(|| {
            anyhow!("Select a serial target using --device, --port, or --alias.")
        })?);
    }
    if let Some(device) = &selected
        && device.boot_ready(plan.protocol)
    {
        return lock_selected(device.clone());
    }

    let automatic = selected
        .as_ref()
        .filter(|device| device.can_restart_into_uf2(plan.board));
    let timeout = plan
        .settings
        .wait
        .or(automatic.map(|_| Duration::from_secs(15)))
        .ok_or_else(|| {
            anyhow!(
                "Bootloader required. {} Set --wait-for-bootloader to wait for the device.",
                plan.board.instructions
            )
        })?;
    if let Some(device) = automatic {
        job.check()?;
        job.emit(
            Stage::Connecting,
            "Requesting RP2040 BOOTSEL with a 1200-baud touch",
            None,
        );
        if let Err(error) = touch_1200(device.serial_path()?) {
            job.emit(
                Stage::WaitingForBootloader,
                format!("Could not request BOOTSEL: {error:#}"),
                None,
            );
        }
    }
    job.emit(Stage::WaitingForBootloader, &plan.board.instructions, None);
    let end = Instant::now() + timeout;
    while Instant::now() < end {
        job.wait()?;
        let snapshot = devices::scan()?;
        let matches: Vec<_> = snapshot
            .into_iter()
            .filter(|device| device.boot_ready(plan.protocol) && device.compatible(plan.board))
            .filter(|device| {
                if let Some(location) = selected
                    .as_ref()
                    .and_then(|device| device.location.as_ref())
                {
                    device.location.as_ref() == Some(location)
                } else if let Some(selected) = &selected {
                    device.id == selected.id && device.same_attachment(selected)
                } else {
                    !initial.iter().any(|before| {
                        before.boot_ready(plan.protocol) && before.same_attachment(device)
                    })
                }
            })
            .collect();
        match matches.as_slice() {
            [device] => return lock_selected(device.clone()),
            [] => {}
            _ => {
                bail!("Several bootloader targets appeared. Select the intended device explicitly.")
            }
        }
    }
    bail!(
        "Timed out waiting for the bootloader. {}",
        plan.board.instructions
    )
}

fn touch_1200(path: &Path) -> Result<()> {
    let mut port = serialport::new(path.to_str().context("Unsupported serial port name")?, 1200)
        .dtr_on_open(true)
        .timeout(Duration::from_millis(500))
        .open()?;
    port.write_data_terminal_ready(false)?;
    Ok(())
}

pub fn helper_smoke_test() -> Result<()> {
    avr::smoke_test()
}
