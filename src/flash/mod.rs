pub(crate) mod avr;
mod baud;
mod bossac;
pub(crate) use bossac::rename_muxto;
pub(crate) mod planner;
pub use baud::BaudMode;
mod erase;
pub(crate) mod extract;
mod identity;
pub(crate) mod mcu_info;
mod preflight;
pub(crate) use erase::inactive_image;
pub use erase::supported as erase_supported;
pub use erase::{EraseCheck, EraseMode, ErasePrepared, EraseReport, execute_erase};
pub use identity::{IdentityReport, inspect};
pub(crate) use identity::{can_identify, identify_protocol, programmer_board};
mod bootloader;
pub(crate) mod probe;
mod recovery;
pub(crate) mod reset;
pub(crate) use bootloader::enter_bootloader_for;
pub use bootloader::{BootReport, enter_bootloader};
pub use preflight::FlashCheck;
mod dfu;
mod esp;
pub(crate) mod esp8266;
mod pico;
pub(crate) mod progress;
mod sam;
pub(crate) use sam::isp;
pub(crate) mod usb_descriptors;
pub(crate) use sam::klipper::{
    board_name as klipper_board_name, product_name as klipper_product_name,
    rename as rename_klipper,
};
#[cfg(windows)]
mod serial_touch;
mod uart;
mod uf2;
#[cfg(windows)]
#[doc(hidden)]
pub use serial_touch::{
    WORKER_ARGUMENT as SERIAL_TOUCH_WORKER_ARGUMENT, worker as serial_touch_worker,
};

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

impl Erase {
    pub(crate) fn for_upload(protocol: Protocol) -> Self {
        match protocol {
            Protocol::SamBa | Protocol::AvrProgrammer => Self::Chip,
            _ => Self::Page,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Settings {
    pub protocol: Option<Protocol>,
    pub programmer: Option<String>,
    pub probe: Option<String>,
    pub baud: Option<u32>,
    pub erase: Erase,
    pub confirmed_erase: bool,
    pub allow_unverified: bool,
    pub require_verify: bool,
    pub allow_klipper_takeover: bool,
    pub allow_inactive_firmware: bool,
    pub wait: Option<Duration>,
}

impl Settings {
    pub(crate) fn upload_defaults(
        &mut self,
        board: &Board,
        device: Option<&Device>,
        erase: Option<Erase>,
    ) {
        let protocol = crate::detection::transport(board, device, self.protocol);
        self.erase = erase.unwrap_or_else(|| Erase::for_upload(protocol));
        self.confirmed_erase |= protocol == Protocol::SamBa;
    }

    pub fn validate(&self, board: &Board) -> Result<Protocol> {
        let protocol = crate::detection::transport(board, None, self.protocol);
        ensure!(
            board.supports(protocol),
            "Protocol {} requires a matching board profile.",
            protocol.name()
        );
        ensure!(
            protocol == Protocol::AvrProgrammer || self.programmer.is_none(),
            "--programmer requires --protocol avr-programmer"
        );
        ensure!(
            matches!(protocol, Protocol::Swd | Protocol::Jtag) || self.probe.is_none(),
            "--probe requires SWD or JTAG"
        );
        if protocol == Protocol::AvrProgrammer {
            ensure!(
                self.programmer.as_ref().is_some_and(|s| !s.is_empty()
                    && s.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')),
                "Select a valid AVRDUDE --programmer ID"
            );
            ensure!(
                self.erase == Erase::Chip && self.confirmed_erase,
                "External AVR programming requires explicit --erase chip --yes"
            );
            ensure!(
                board.flash_start == board.controller().flash_start
                    && board.flash_end == board.controller().end(),
                "External AVR erase requires a generic full-controller profile to avoid erasing a protected bootloader"
            );
        }
        ensure!(
            self.erase != Erase::Chip || (board.chip_erase && self.confirmed_erase),
            "Full-chip erase requires a compatible board profile and explicit confirmation."
        );
        ensure!(
            self.erase != Erase::Chip || !matches!(protocol, Protocol::Swd | Protocol::Jtag),
            "Use page/sector erase for probe uploads; automatic mass-unlock is not supported"
        );
        ensure!(
            protocol != Protocol::SamBa || (self.erase == Erase::Chip && self.confirmed_erase),
            "Arduino Due uploads over SAM-BA erase both flash banks. Remove --erase page to use the required chip erase."
        );
        ensure!(
            protocol.verifies_upload() || !self.require_verify,
            "This upload transport cannot satisfy --verify required."
        );
        ensure!(
            protocol.verifies_upload() || self.allow_unverified,
            "This upload transport requires --verify optional."
        );
        ensure!(
            !self.allow_inactive_firmware,
            "Deactivation firmware requires the erase operation"
        );
        ensure!(self.baud != Some(0), "Baud rate must be greater than zero.");
        ensure!(
            self.baud.is_none() || protocol.accepts_baud(),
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
    pub(crate) erase_only: Option<EraseMode>,
}

/// Choose the mounted drive only for an ordinary UF2 upload on this exact attachment.
pub(crate) fn flash_protocol(
    board: &Board,
    device: Option<&Device>,
    settings: &Settings,
    uf2_image: bool,
) -> Protocol {
    planner::OperationPlan::flash(board, device, settings, uf2_image).protocol
}

impl Prepared {
    fn protocol_for(&self, device: &Device) -> Protocol {
        if self.erase_only.is_some() {
            return self.protocol;
        }
        flash_protocol(
            self.board,
            Some(device),
            &self.settings,
            self.firmware.uf2.is_some(),
        )
    }

    pub(crate) fn upload_erase_sectors(&self) -> Result<Vec<(u16, crate::firmware::Range)>> {
        let board = self.board;
        let controller = board.controller();
        if self.protocol == Protocol::Bossac {
            return controller
                .sectors()
                .into_iter()
                .enumerate()
                .filter(|(_, range)| {
                    range.start >= board.flash_start && range.end <= board.flash_end
                })
                .map(|(index, range)| Ok((index.try_into()?, range)))
                .collect();
        }
        let touched = controller.erase_sectors(
            &self.firmware.segments,
            board.flash_start,
            board.flash_end,
            self.settings.erase == Erase::Chip,
        )?;
        // Arduino's Mega stk500v2 bootloader increments eraseAddress independently
        // of CMD_LOAD_ADDRESS. Feed every page in order from zero up to the last write.
        if self.protocol == Protocol::Stk500v2 && board.mcu == "atmega2560" {
            ensure!(
                board.flash_start == 0,
                "Mega serial programming requires a zero-based application"
            );
            let count = usize::from(touched.last().context("No writable Mega pages")?.0) + 1;
            return controller
                .sectors()
                .into_iter()
                .take(count)
                .enumerate()
                .map(|(index, range)| Ok((index.try_into()?, range)))
                .collect();
        }
        Ok(touched)
    }

    pub fn new(
        board: &'static Board,
        device: Option<Device>,
        settings: Settings,
        source: &Source,
    ) -> Result<Self> {
        let mut settings = settings;
        if settings.programmer.is_none() {
            settings.programmer = device
                .as_ref()
                .and_then(Device::programmer)
                .map(str::to_owned);
        }
        let uf2_image = board.supports(Protocol::Picoboot)
            && device.is_some()
            && settings.protocol.is_none()
            && firmware::is_uf2(source);
        let protocol = flash_protocol(board, device.as_ref(), &settings, uf2_image);
        let mut selected = settings.clone();
        selected.protocol = Some(protocol);
        selected.allow_unverified |= settings.protocol.is_none() && protocol == Protocol::Uf2;
        selected.validate(board)?;
        if let Some(device) = &device {
            ensure!(
                planner::Action::Flash.supports(board, Some(device), protocol, board.erase_default),
                "The selected device is incompatible with {}.",
                board.name
            );
        }
        let firmware = firmware::load(source, board, protocol)?;
        if matches!(protocol, Protocol::ArduinoDfu | Protocol::Bossac) {
            let [image] = firmware.segments.as_slice() else {
                bail!("This bootloader requires one contiguous application image");
            };
            ensure!(
                image.address == board.flash_start,
                "Bootloader downloads must start at 0x{:08x}",
                board.flash_start
            );
            board.controller().validate_boot_vectors(
                &image.data,
                board.flash_start,
                board.flash_end,
            )?;
        }
        if protocol == Protocol::SamBa {
            sam::validate_boot_vectors(&firmware.segments)?;
        }
        if board.id == "arduino-nano-every-muxto-bootloader" {
            let [image] = firmware.segments.as_slice() else {
                bail!("Select a contiguous MuxTO bootloader image");
            };
            ensure!(image.address == 0, "MuxTO bootloader must start at zero");
            board
                .controller()
                .validate_boot_vectors(&image.data, 0, board.flash_end)?;
        }
        if board.mcu.starts_with("stm32")
            && let Some(segment) = firmware.segments.first()
            && segment.address == board.flash_start
        {
            board.controller().validate_boot_vectors(
                &segment.data,
                board.flash_start,
                board.flash_end,
            )?;
        }
        let prepared = Self {
            board,
            protocol,
            device,
            settings,
            firmware,
            erase_only: None,
        };
        if protocol == Protocol::Uf2 && prepared.settings.protocol.is_none() {
            uf2::check_automatic_ranges(&prepared)?;
        }
        FlashCheck::new(&prepared)?;
        Ok(prepared)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    Connecting,
    WaitingForBootloader,
    WaitingForReconnect,
    Reading,
    Erasing,
    Writing,
    Verifying,
    Restarting,
}

#[derive(Clone, Debug, Serialize, serde::Deserialize)]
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
    pub addressed_image_sha256: String,
    pub source_sha256: Option<String>,
    pub evidence: Evidence,
}

#[derive(Debug, Default, Serialize)]
pub struct Evidence {
    pub chip_identity: Option<String>,
    pub verification_method: Option<String>,
    pub bytes_verified: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub physical_flash_capacity: Option<u32>,
    pub restart_requested: bool,
    pub application_observed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transfer: Option<TransferInfo>,
    pub recovery_attempts: u8,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub recovery: Vec<RecoveryEvent>,
}

#[derive(Debug, Serialize)]
pub struct RecoveryEvent {
    pub attempt: u8,
    pub stage: Option<Stage>,
    pub cause: String,
}

#[derive(Debug, Serialize)]
pub struct TransferInfo {
    pub mode: &'static str,
    pub requested_baud: Option<u32>,
    pub selected_baud: Option<u32>,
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

#[derive(Debug, Clone, Copy, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureKind {
    Flash,
    Target,
    Cancelled,
}

#[derive(Debug, thiserror::Error, Serialize)]
#[error("{message}")]
pub struct Failure {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remedy: Option<Box<crate::diagnostics::Remedy>>,
    pub kind: FailureKind,
    pub message: String,
    pub last_stage: Option<Stage>,
    pub flash_may_have_changed: bool,
    pub evidence: Box<Evidence>,
}

struct Job<'a> {
    cancel: &'a Cancel,
    progress: &'a mut dyn FnMut(Progress),
    changed: bool,
    stage: Option<Stage>,
    evidence: Evidence,
    prepared: std::collections::BTreeMap<&'static str, Vec<firmware::Segment>>,
}

impl Job<'_> {
    fn prepared(&self, key: &'static str) -> Option<Vec<firmware::Segment>> {
        self.prepared.get(key).cloned()
    }

    fn remember(&mut self, key: &'static str, data: &[firmware::Segment]) {
        self.prepared.entry(key).or_insert_with(|| data.to_vec());
    }

    fn confirm_identity(&mut self, key: &'static str, identity: &[u8]) -> Result<()> {
        if let Some(previous) = self.prepared(key) {
            ensure!(
                previous[0].data == identity,
                crate::diagnostics::Remedy::new(
                    "chip_mismatch",
                    "Target identity or physical capacity changed; automatic recovery stopped"
                )
            );
        } else {
            self.remember(
                key,
                &[firmware::Segment {
                    address: 0,
                    data: identity.to_vec(),
                }],
            );
        }
        Ok(())
    }

    fn emit(&mut self, stage: Stage, message: impl Into<String>, fraction: Option<f64>) {
        self.stage = Some(stage);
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
    progress: impl FnMut(Progress),
) -> Result<Report, Failure> {
    progress::Scale::upload(&plan).track(progress, |send| execute_upload(plan, cancel, send))
}

fn execute_upload(
    plan: Prepared,
    cancel: &Cancel,
    progress: &mut dyn FnMut(Progress),
) -> Result<Report, Failure> {
    assert!(
        plan.erase_only.is_none(),
        "Use execute_erase for erase operations"
    );
    let mut job = Job {
        cancel,
        progress,
        changed: false,
        stage: None,
        prepared: Default::default(),
        evidence: Evidence::default(),
    };
    let mut plan = plan;
    let run = || -> Result<Report, Failure> {
        job.check().map_err(target_failure)?;
        job.emit(Stage::Connecting, "Checking target", None);
        let (target, _lock) = find_target(&plan, &mut job).map_err(target_failure)?;
        plan.protocol = plan.protocol_for(&target);
        let result = recovery::retry(
            plan.board,
            plan.protocol,
            &target,
            &mut job,
            |target, job| dispatch(&plan, target, job),
        );
        let verification = result.map_err(|error| {
            let kind = if error.is::<Cancelled>() { FailureKind::Cancelled } else { FailureKind::Flash };
            let mut message = format!("{error:#}");
            if job.evidence.verification_method.is_some() {
                message.push_str(" Flash verification completed before this failure.");
            } else if job.changed {
                message.push_str(" The target may contain an incomplete firmware image. Re-enter the bootloader before retrying.");
            }
            Failure { kind, message, remedy:crate::diagnostics::Remedy::for_error(&error).map(Box::new), last_stage:job.stage, flash_may_have_changed:job.changed, evidence:Box::new(std::mem::take(&mut job.evidence)) }
        })?;
        if job.evidence.restart_requested
            && matches!(
                plan.board.reset,
                crate::boards::Reset::DueNative | crate::boards::Reset::Touch1200
            )
            && target.location.is_some()
        {
            // A successful Native SAM-BA session already proves an intervening
            // ROM enumeration. Windows may reuse the application's attachment.
            let native_rom = plan.protocol == Protocol::SamBa
                && plan.board.reset == crate::boards::Reset::DueNative;
            let deadline =
                Instant::now() + Duration::from_millis(if native_rom { 3500 } else { 1500 });
            while Instant::now() < deadline && !cancel.requested() {
                if let Ok(snapshot) = devices::scan() {
                    job.evidence.application_observed = snapshot.iter().any(|device| {
                        device.location == target.location
                            && device.boot_protocol.is_none()
                            && !device.ports.is_empty()
                            && device.board_candidates.contains(&plan.board.id)
                            && (native_rom || !device.same_attachment(&target))
                    });
                    if job.evidence.application_observed {
                        break;
                    }
                }
                thread::sleep(POLL_INTERVAL);
            }
        }
        let ranges = plan.firmware.ranges();
        Ok(Report {
            bytes_written: plan
                .firmware
                .segments
                .iter()
                .map(|segment| segment.data.len() as u64)
                .sum(),
            addressed_image_sha256: plan.firmware.sha256(),
            source_sha256: plan.firmware.source_sha256.clone(),
            evidence: std::mem::take(&mut job.evidence),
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

fn dispatch(plan: &Prepared, target: &Device, job: &mut Job<'_>) -> Result<Verification> {
    match plan.protocol {
        Protocol::Avr109
        | Protocol::AvrProgrammer
        | Protocol::Stk500v1
        | Protocol::Stk500v2
        | Protocol::Jtag2Updi => avr::run(plan, target, job),
        Protocol::Swd | Protocol::Jtag => probe::run(plan, target, job),
        Protocol::Stm32Dfu => dfu::run(plan, target, job),
        Protocol::ArduinoDfu => dfu::run_arduino(plan, target, job),
        Protocol::Stm32Uart => uart::run(plan, target, job),
        Protocol::Bossac => bossac::run(plan, target, job),
        Protocol::SamBa => sam::run(plan, target, job),
        Protocol::Esp => esp::run(plan, target, job),
        Protocol::Uf2 => uf2::run(plan, target, job),
        Protocol::Picoboot => pico::run(plan, target, job),
    }
}

pub(crate) fn lock_target(device: &Device, protocol: Protocol) -> Result<File> {
    lock_connection(device, Some(protocol))
}

/// USB configuration uses the same physical lock as firmware and monitor sessions.
pub(crate) fn lock_connection(device: &Device, protocol: Option<Protocol>) -> Result<File> {
    let dir = crate::aliases::target_lock_directory()?;
    fs::create_dir_all(&dir)?;
    let mut hash = DefaultHasher::new();
    if protocol == Some(Protocol::AvrProgrammer)
        && let Ok(port) = device.serial_path()
        && port
            .to_str()
            .is_some_and(|p| p == "usb" || p.starts_with("usb:"))
    {
        "avr-usb-programmer".hash(&mut hash);
    } else if let Some(location) = &device.location {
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
    match file.try_lock() {
        Ok(()) => {}
        Err(std::fs::TryLockError::WouldBlock) => {
            // A separate fff monitor holds both the port and the target lock.
            // Keep the lock authoritative for transfers that do not hold this port.
            if let Some(protocol) = protocol {
                crate::access::release_for_protocol(device, protocol)?;
            } else {
                crate::access::release_port(device)?;
            }
            file.try_lock()
                .context("The selected target is already being used by another fff process")?;
        }
        Err(error) => return Err(error.into()),
    }
    Ok(file)
}

pub(crate) fn install_katapult(
    plan: &Prepared,
    backup: &Path,
    expected_uuid: Option<crate::katapult::Uuid>,
    cancel: &Cancel,
    written: &mut bool,
    progress: impl FnMut(Progress),
) -> Result<crate::katapult::Uuid> {
    let target = plan.device.as_ref().context("Select a ROM DFU device")?;
    let _lock = lock_target(target, Protocol::Stm32Dfu)?;
    let target = target.revalidate(&devices::scan()?)?;
    let target = crate::setup::prepare_active(&target)?;
    progress::Scale::upload(plan).track(progress, |progress| {
        let mut job = Job {
            cancel,
            progress,
            changed: false,
            stage: None,
            prepared: Default::default(),
            evidence: Evidence::default(),
        };
        let uuid = dfu::katapult_backup(plan.board, &target, backup, expected_uuid, &mut job)?;
        job.check()?;
        // Let a boot-region write finish once started. Cancelling between DFU erase
        // and readback would leave the board with an incomplete bootloader.
        let complete = Cancel::default();
        job.cancel = &complete;
        let result = dfu::run(plan, &target, &mut job);
        *written |= job.changed;
        result.with_context(|| {
            format!("Katapult ROM DFU. Boot-region backup: {}", backup.display())
        })?;
        Ok(uuid)
    })
}

fn target_failure(error: anyhow::Error) -> Failure {
    let kind = if error.is::<Cancelled>() {
        FailureKind::Cancelled
    } else {
        FailureKind::Target
    };
    Failure {
        remedy: crate::diagnostics::Remedy::for_error(&error).map(Box::new),
        kind,
        message: format!("{error:#}"),
        last_stage: Some(Stage::Connecting),
        flash_may_have_changed: false,
        evidence: Box::default(),
    }
}

fn find_target(plan: &Prepared, job: &mut Job<'_>) -> Result<(Device, File)> {
    let pico_bootloader = plan.board.supports(Protocol::Picoboot)
        && matches!(plan.protocol, Protocol::Picoboot | Protocol::Uf2);
    let waiting_due = plan.protocol == Protocol::SamBa
        && plan.board.reset == crate::boards::Reset::DueNative
        && plan.device.is_none()
        && plan.erase_only.is_none();
    let is_boot_volume = waiting_due
        || matches!(
            plan.protocol,
            Protocol::Uf2 | Protocol::Picoboot | Protocol::Stm32Dfu | Protocol::ArduinoDfu
        );
    if matches!(plan.protocol, Protocol::Swd | Protocol::Jtag) {
        return probe::select(plan);
    }
    if plan.protocol == Protocol::AvrProgrammer {
        let target = plan.device.clone().ok_or_else(|| {
            anyhow!(
                "Select --port for serial programmers or --port usb[:serial] for USB programmers"
            )
        })?;
        let lock = lock_target(&target, plan.protocol)?;
        if target.vid.is_some() {
            let current = target.revalidate(&devices::scan()?)?;
            #[cfg(target_os = "linux")]
            if let Some(issue) = current.protocol_access_issue(plan.protocol) {
                return Err(issue.clone().into());
            }
            #[cfg(not(target_os = "linux"))]
            let _ = current;
        }
        crate::access::release_port(&target)?;
        return Ok((target, lock));
    }
    let initial = devices::scan()?;
    let selected = match &plan.device {
        Some(device) if device.id.starts_with("explicit:") => Some(device.clone()),
        Some(device) => Some(device.revalidate(&initial)?),
        None => None,
    };
    #[cfg(target_os = "linux")]
    if let Some(device) = selected.as_ref()
        && device.id.starts_with("explicit:")
        && let Ok(port) = device.serial_path()
        && port.is_absolute()
        && let Some(issue) =
            devices::linux_path_access_issue(port, devices::AccessTransport::Serial)
    {
        return Err(issue.into());
    }
    let lock = selected
        .as_ref()
        .map(|device| lock_target(device, plan.protocol))
        .transpose()?;
    let selected = selected
        .map(|device| {
            let protocol = plan.protocol_for(&device);
            if matches!(
                protocol,
                Protocol::Picoboot | Protocol::Uf2 | Protocol::Stm32Dfu | Protocol::ArduinoDfu
            ) {
                Ok(device)
            } else {
                crate::access::prepare(&device, plan.settings.allow_klipper_takeover)
            }
        })
        .transpose()?;
    if plan.protocol == Protocol::Avr109 {
        let device = selected.ok_or_else(|| anyhow!("Select the Caterina device"))?;
        let lock = lock.ok_or_else(|| anyhow!("Target lock unavailable"))?;
        let boot = recovery::caterina(plan.board, plan.settings.wait, &device, job)?;
        return Ok((boot, lock));
    }
    let lock_selected = |device: Device| {
        let device = crate::setup::prepare_active(&device)?;
        let protocol = plan.protocol_for(&device);
        if let Some(issue) = device.protocol_access_issue(protocol) {
            return Err(issue.clone().into());
        }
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
        && device.boot_ready(plan.protocol_for(device))
    {
        return lock_selected(device.clone());
    }

    let automatic = selected
        .as_ref()
        .filter(|device| device.can_restart_into_uf2(plan.board));
    let timeout = plan
        .settings
        .wait
        .or_else(|| {
            (automatic.is_some()
                || (pico_bootloader && (selected.is_some() || plan.erase_only.is_none()))
                || plan.protocol == Protocol::ArduinoDfu)
                .then_some(Duration::from_secs(30))
        })
        .ok_or_else(|| crate::diagnostics::Remedy::boot(&plan.board.instructions))?;
    let request = if let Some(device) = automatic {
        pico::request_bootloader(
            device,
            plan.board,
            plan.settings.allow_klipper_takeover,
            job,
        )?
    } else {
        None
    };
    let wait = |timeout, job: &Job<'_>| {
        wait_for_bootloader(plan, &initial, selected.as_ref(), timeout, job)
    };
    let boot = if pico_bootloader {
        wait_for_pico_bootloader(request, timeout, &plan.board.instructions, job, wait)?
    } else {
        if let Some(Err(error)) = request {
            if crate::diagnostics::linux_access_denied(&error) {
                return Err(error);
            }
            job.emit(
                Stage::WaitingForBootloader,
                format!("Could not request BOOTSEL: {error:#}"),
                None,
            );
        }
        job.emit(Stage::WaitingForBootloader, &plan.board.instructions, None);
        wait(timeout, job)?
    };
    let boot = boot.ok_or_else(|| {
        anyhow!(crate::diagnostics::Remedy::boot(&plan.board.instructions))
            .context("Timed out waiting for the selected bootloader")
    })?;
    if waiting_due {
        let (device, lock) = lock_selected(boot)?;
        return Ok((
            crate::access::prepare(&device, plan.settings.allow_klipper_takeover)?,
            lock,
        ));
    }
    lock_selected(boot)
}

fn wait_for_pico_bootloader(
    request: Option<Result<()>>,
    manual_timeout: Duration,
    instructions: &str,
    job: &mut Job<'_>,
    mut wait: impl FnMut(Duration, &Job<'_>) -> Result<Option<Device>>,
) -> Result<Option<Device>> {
    let reason = match request {
        Some(Ok(())) => {
            if let Some(device) = wait(manual_timeout.min(Duration::from_secs(10)), job)? {
                return Ok(Some(device));
            }
            "The selected Pico did not enter BOOTSEL automatically".to_owned()
        }
        Some(Err(error)) if crate::diagnostics::linux_access_denied(&error) => return Err(error),
        Some(Err(error)) => format!("Could not request BOOTSEL: {error:#}"),
        None => "Automatic BOOTSEL is unavailable".to_owned(),
    };
    job.check()?;
    job.emit(
        Stage::WaitingForBootloader,
        format!("{reason}. {instructions}"),
        None,
    );
    wait(manual_timeout, job)
}

fn wait_for_bootloader(
    plan: &Prepared,
    initial: &[Device],
    selected: Option<&Device>,
    timeout: Duration,
    job: &Job<'_>,
) -> Result<Option<Device>> {
    let end = Instant::now() + timeout;
    while Instant::now() < end {
        job.wait()?;
        let snapshot = devices::scan()?;
        if let Some(device) = bootloader_in_snapshot(plan, initial, selected, snapshot)? {
            return Ok(Some(device));
        }
    }
    Ok(None)
}

fn bootloader_in_snapshot(
    plan: &Prepared,
    initial: &[Device],
    selected: Option<&Device>,
    snapshot: Vec<Device>,
) -> Result<Option<Device>> {
    let matches: Vec<_> = snapshot
        .into_iter()
        .filter(|device| {
            let protocol = plan.protocol_for(device);
            device.boot_ready(protocol) && device.compatible_protocol(plan.board, protocol)
        })
        .filter(|device| {
            if let Some(target) = selected.filter(|device| device.location.is_some()) {
                recovery::matches_bootloader(device, target, plan.board, plan.protocol_for(device))
            } else if let Some(selected) = selected {
                device.id == selected.id && device.same_attachment(selected)
            } else {
                !initial.iter().any(|before| {
                    before.boot_ready(plan.protocol_for(before)) && before.same_attachment(device)
                })
            }
        })
        .collect();
    match matches.as_slice() {
        [device] => Ok(Some(device.clone())),
        [] => Ok(None),
        _ => {
            bail!("Several bootloader targets appeared. Select the intended device explicitly.")
        }
    }
}

fn touch_1200(path: &Path) -> Result<()> {
    touch_baud(path, 1200)
}

// On Windows, opening or configuring a serial port can block outside COMMTIMEOUTS.
fn touch_1200_cancellable(path: &Path, job: &Job<'_>) -> Result<()> {
    job.check()?;
    #[cfg(windows)]
    serial_touch::execute(path, job)?;
    #[cfg(not(windows))]
    touch_1200(path)?;
    job.check()
}

fn touch_baud(path: &Path, baud: u32) -> Result<()> {
    let access_error = |error| {
        crate::diagnostics::device_access_error(error, devices::AccessTransport::Serial, Some(path))
    };
    let mut port = serialport::new(path.to_str().context("Unsupported serial port name")?, baud)
        .dtr_on_open(true)
        .timeout(Duration::from_millis(500))
        .open()
        .with_context(|| format!("Could not open {} for the serial reset", path.display()))
        .map_err(access_error)?;
    // Give firmware time to observe DTR asserted before sending the falling edge.
    thread::sleep(Duration::from_millis(50));
    port.write_data_terminal_ready(false)
        .context("Could not signal the serial reset")
        .map_err(access_error)?;
    Ok(())
}

pub fn helper_smoke_test() -> Result<()> {
    avr::smoke_test()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn denied_pico_reset_reports_access_instead_of_waiting_for_bootsel() {
        let reset = crate::diagnostics::device_access_error(
            std::io::Error::from_raw_os_error(libc::EACCES).into(),
            devices::AccessTransport::Serial,
            Some(Path::new("/dev/ttyACM0")),
        );
        let mut job = Job {
            cancel: &Cancel::default(),
            progress: &mut |_| panic!("A denied reset must not start a manual wait"),
            changed: false,
            stage: None,
            prepared: Default::default(),
            evidence: Evidence::default(),
        };
        let error = wait_for_pico_bootloader(
            Some(Err(reset)),
            Duration::from_secs(30),
            "Hold BOOTSEL while reconnecting the board.",
            &mut job,
            |_, _| panic!("A denied reset must not poll for a bootloader"),
        )
        .unwrap_err();
        let remedy = crate::diagnostics::Remedy::for_error(&error).unwrap();
        assert_eq!(remedy.reason, "permission_denied");
        assert_eq!(remedy.transport, Some(devices::AccessTransport::Serial));
        assert!(remedy.action.contains("/dev/ttyACM0"));
        assert!(remedy.action.contains("fff setup"));
        assert!(!job.changed);
    }

    #[test]
    fn native_recovery_only_uses_a_single_new_rom() -> Result<()> {
        let board = crate::boards::get("arduino-due-native")?;
        let plan = Prepared {
            board,
            device: None,
            protocol: Protocol::SamBa,
            settings: Settings::default(),
            firmware: Firmware {
                segments: vec![],
                uf2: None,
                name: "test".into(),
                source_sha256: None,
            },
            erase_only: None,
        };
        let rom = |port: &str| Device {
            id: port.into(),
            ports: vec![port.into()],
            boot_protocol: Some(Protocol::SamBa),
            board_candidates: vec![board.id.clone()],
            ..Default::default()
        };
        let mut application = rom("COM34");
        application.boot_protocol = None;
        let old = rom("COM1");
        let initial = std::slice::from_ref(&old);
        assert!(
            bootloader_in_snapshot(&plan, initial, None, vec![old.clone(), application])?.is_none()
        );
        let next =
            bootloader_in_snapshot(&plan, initial, None, vec![old.clone(), rom("COM39")])?.unwrap();
        assert_eq!(next.id, "COM39");
        assert!(
            bootloader_in_snapshot(&plan, initial, None, vec![rom("COM2"), rom("COM39")]).is_err()
        );
        Ok(())
    }

    #[test]
    fn pico_flash_prompts_only_when_automatic_bootsel_fails() -> Result<()> {
        let manual_timeout = Duration::from_secs(30);
        for (request, appears_during_auto, expected_waits) in [
            (Some(Ok(())), true, vec![Duration::from_secs(10)]),
            (
                Some(Ok(())),
                false,
                vec![Duration::from_secs(10), manual_timeout],
            ),
            (
                Some(Err(anyhow!("reset rejected"))),
                false,
                vec![manual_timeout],
            ),
            (None, false, vec![manual_timeout]),
        ] {
            let cancel = Cancel::default();
            let mut messages = Vec::new();
            let mut job = Job {
                cancel: &cancel,
                progress: &mut |progress| messages.push(progress),
                changed: false,
                stage: None,
                prepared: Default::default(),
                evidence: Evidence::default(),
            };
            let mut waits = Vec::new();
            let boot = wait_for_pico_bootloader(
                request,
                manual_timeout,
                "Hold BOOTSEL while reconnecting the board.",
                &mut job,
                |timeout, job| {
                    waits.push(timeout);
                    if timeout == manual_timeout {
                        assert_eq!(job.stage, Some(Stage::WaitingForBootloader));
                    } else {
                        assert_ne!(job.stage, Some(Stage::WaitingForBootloader));
                    }
                    Ok((appears_during_auto || timeout == manual_timeout).then(Device::default))
                },
            )?;
            assert!(boot.is_some());
            assert_eq!(waits, expected_waits);
            assert_eq!(messages.len(), usize::from(!appears_during_auto));
            if let Some(prompt) = messages.first() {
                assert!(prompt.message.contains("Hold BOOTSEL"));
            }
        }
        Ok(())
    }
}
