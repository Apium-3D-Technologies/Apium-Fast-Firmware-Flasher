use super::mcu_info::{self, Report};
use super::{Erase, Job, Prepared, Stage, Verification, lock_target};
use crate::{
    boards::{Board, Protocol},
    devices::{self, Device},
};
use anyhow::{Context, Result, bail, ensure};
use probe_rs::{
    MemoryInterface, Permissions,
    flashing::{DownloadOptions, FlashProgress, ProgressEvent, ProgressOperation},
    probe::{DebugProbeInfo, WireProtocol, list::Lister},
};
use serde::Serialize;
use std::{fs::File, time::Duration};

const SAM3X8E_TARGET: &str = "ATSAM3X8E";

#[derive(Debug, Serialize)]
pub struct ProbeInfo {
    pub selector: String,
    pub name: String,
    pub vendor_id: u16,
    pub product_id: u16,
    pub serial_number: Option<String>,
    pub hardware_validation: &'static str,
}
fn selector(info: &DebugProbeInfo) -> String {
    format!(
        "{:04x}:{:04x}{}{}",
        info.vendor_id,
        info.product_id,
        info.serial_number
            .as_ref()
            .map_or(String::new(), |s| format!(":{s}")),
        info.interface
            .map_or(String::new(), |n| format!("/interface={n}"))
    )
}
pub fn list() -> Vec<ProbeInfo> {
    Lister::new()
        .list_all()
        .iter()
        .map(|info| ProbeInfo {
            selector: selector(info),
            name: info.identifier.clone(),
            vendor_id: info.vendor_id,
            product_id: info.product_id,
            serial_number: info.serial_number.clone(),
            hardware_validation: "unconfirmed",
        })
        .collect()
}

mod silicon;
pub(super) use silicon::family_controller;

fn detected_family(target_name: &str) -> Option<&'static Board> {
    crate::boards::all().iter().find(|board| {
        family_controller(board)
            && (board.controller().probe_target.as_deref() == Some(target_name)
                || (target_name == "ATSAMD11D14AS" && board.mcu == "samd11d14a"))
    })
}

pub(super) fn inspect(
    board: Option<&Board>,
    target: &Device,
    protocol: Protocol,
) -> Result<(u32, u32, Option<String>)> {
    let mut session = inspection_session(board, target, protocol)?;
    let family = board
        .filter(|b| family_controller(b))
        .or_else(|| detected_family(&session.target().name));
    let mut core = session.core(0)?;
    if let Some(board) = family {
        let chip = silicon::identify(&mut core, board)?;
        Ok((chip.id, chip.capacity, Some(board.mcu.clone())))
    } else {
        let (id, capacity) = read_identity(&mut core, board)?;
        Ok((u32::from(id), capacity, None))
    }
}

fn read_identity(core: &mut impl MemoryInterface, board: Option<&Board>) -> Result<(u16, u32)> {
    let address = debug_address(board);
    let identity = (core.read_word_32(u64::from(address))? & 0xfff) as u16;
    let (size_address, _) = mcu_info::stm32_factory_addresses(identity)
        .context("Unknown STM32 factory register map")?;
    if let Some(board) = board {
        ensure!(
            board.controller().chip_id == Some(identity),
            "Probe identified STM32 0x{identity:03x}, which differs from the selected profile"
        );
    }
    let mut capacity = [0; 2];
    core.read_8(u64::from(size_address), &mut capacity)?;
    Ok((identity, u32::from(u16::from_le_bytes(capacity)) * 1024))
}

fn debug_address(board: Option<&Board>) -> u32 {
    board
        .and_then(|board| board.controller().chip_id)
        .map_or(mcu_info::STM32_DBG_ID, mcu_info::stm32_debug_address)
}

pub(super) fn extract(
    board: &Board,
    target: &Device,
    protocol: Protocol,
    job: &mut Job<'_>,
) -> Result<Vec<u8>> {
    let due = board.mcu == "sam3x8e";
    let mut session = if due {
        attach_debug_probe(target, protocol, Some(SAM3X8E_TARGET))
            .context("Could not attach to the Due. Check board power and the SWD connection")?
    } else {
        inspection_session(Some(board), target, protocol)?
    };
    let mut core = session.core(0)?;
    let was_running = !core.core_halted()?;
    if was_running {
        core.halt(Duration::from_secs(2))?;
    }
    let result = (|| {
        if due {
            super::sam::read_chip_registers(|address| Ok(core.read_word_32(u64::from(address))?))?;
        } else {
            silicon::identify(&mut core, board)?;
        }
        super::extract::read_range(
            board.flash_start..board.flash_end,
            4096,
            job,
            |address, data, _| Ok(core.read_8(u64::from(address), data)?),
        )
    })();
    if was_running {
        let resumed = core.run();
        if result.is_ok() {
            resumed.context("Could not resume the debug target")?;
        }
    }
    result
}

fn inspection_session(
    board: Option<&crate::boards::Board>,
    target: &Device,
    protocol: Protocol,
) -> Result<probe_rs::Session> {
    let chip = board.and_then(|board| board.controller().probe_target.as_deref());
    let session = attach_debug_probe(target, protocol, chip)
        .context("Could not identify the debug target. Check wiring or specify --board.")?;
    let target_name = &session.target().name;
    ensure!(
        target_name.starts_with("STM32") || detected_family(target_name).is_some(),
        "Debug probe identified {target_name}, outside the selected debug profiles"
    );
    Ok(session)
}

fn attach_debug_probe(
    target: &Device,
    protocol: Protocol,
    chip: Option<&str>,
) -> Result<probe_rs::Session> {
    let requested = target
        .id
        .strip_prefix("probe:")
        .context("Select a debug probe")?;
    let probes: Vec<_> = Lister::new()
        .list_all()
        .into_iter()
        .filter(|probe| selector(probe) == requested)
        .collect();
    let [info] = probes.as_slice() else {
        bail!("The selected probe disconnected or became ambiguous")
    };
    let mut probe = info.open()?;
    probe.select_protocol(if protocol == Protocol::Jtag {
        WireProtocol::Jtag
    } else {
        WireProtocol::Swd
    })?;
    Ok(probe.attach(chip, Permissions::default())?)
}

pub(super) fn mcu_info(
    board: Option<&crate::boards::Board>,
    target: &Device,
    protocol: Protocol,
    job: &Job<'_>,
    report: &mut Report,
) -> Result<()> {
    let mut session = inspection_session(board, target, protocol)?;
    let family = board
        .filter(|b| family_controller(b))
        .or_else(|| detected_family(&session.target().name));
    let mut core = session.core(0)?;
    job.check()?;
    if let Some(board) = family {
        let chip = silicon::identify(&mut core, board)?;
        report.add("device_id", "chip_register", format!("0x{:08x}", chip.id));
        report.add("controller", "chip_register", &board.mcu);
        report.add("flash_bytes", "chip_register", chip.capacity);
        report.add(
            "unique_id",
            "chip_register",
            crate::checksum::hex(&chip.uid(&mut core)?),
        );
        return Ok(());
    }
    let word = core.read_word_32(u64::from(debug_address(board)))?;
    let identity = (word & 0xfff) as u16;
    ensure!(
        identity != 0 && identity != 0xfff,
        "Invalid STM32 debug device ID"
    );
    mcu_info::stm32_identity(report, identity, "chip_register");
    report.add("revision", "chip_register", mcu_info::stm32_revision(word));
    mcu_info::stm32_registers(report, identity, job, |address, bytes| {
        Ok(core.read_8(u64::from(address), bytes)?)
    })
}

pub(super) fn reset(board: &crate::boards::Board, target: &Device) -> Result<()> {
    let requested = target
        .id
        .strip_prefix("probe:")
        .context("Invalid probe selection")?;
    let chip = board
        .controller()
        .probe_target
        .as_deref()
        .context("Controller has no debug target")?;
    let probes = Lister::new().list_all();
    let matches: Vec<_> = probes
        .iter()
        .filter(|info| selector(info) == requested)
        .collect();
    let [info] = matches.as_slice() else {
        bail!("The selected probe disconnected or became ambiguous");
    };
    let mut probe = info.open()?;
    probe.select_protocol(WireProtocol::Swd)?;
    let mut session = probe.attach(chip, Permissions::default())?;
    let mut core = session.core(0)?;
    silicon::identify(&mut core, board)?;
    let controller = board.controller();
    let mut vectors = [0; 8];
    core.read_8(u64::from(controller.flash_start), &mut vectors)?;
    controller
        .validate_boot_vectors(&vectors, controller.flash_start, controller.end())
        .context("No valid reset vectors; flash firmware before releasing the core")?;
    core.reset_and_halt(Duration::from_secs(2))?;
    core.run()?;
    Ok(())
}

pub(super) fn select(plan: &Prepared) -> Result<(Device, File)> {
    let requested = plan.settings.probe.as_deref().or_else(|| {
        plan.device
            .as_ref()
            .and_then(|d| d.id.strip_prefix("probe:"))
    });
    let probes: Vec<_> = Lister::new()
        .list_all()
        .into_iter()
        .filter(|info| requested.is_none_or(|s| s == selector(info)))
        .collect();
    let [info] = probes.as_slice() else {
        bail!(
            "Select exactly one debug probe with --probe. Run fff list to find connected probes."
        );
    };
    let id = format!("probe:{}", selector(info));
    let snapshot = devices::scan()?;
    #[cfg(target_os = "linux")]
    if let Some(issue) = snapshot
        .iter()
        .find(|device| device.id == id)
        .and_then(|device| device.protocol_access_issue(plan.protocol))
    {
        return Err(issue.clone().into());
    }
    let attached = snapshot
        .into_iter()
        .filter(|d| {
            !d.id.starts_with("probe:")
                && d.vid == Some(info.vendor_id)
                && d.pid == Some(info.product_id)
                && d.serial == info.serial_number
        })
        .collect::<Vec<_>>();
    ensure!(attached.len() <= 1, "Ambiguous debug probe identity");
    let device = Device {
        id,
        name: info.identifier.clone(),
        vid: Some(info.vendor_id),
        pid: Some(info.product_id),
        serial: info.serial_number.clone(),
        location: attached.first().and_then(|d| d.location.clone()),
        ..Device::default()
    };
    let lock = lock_target(&device, plan.protocol)?;
    Ok((device, lock))
}

pub(super) fn run(plan: &Prepared, target: &Device, job: &mut Job<'_>) -> Result<Verification> {
    let controller = plan.board.controller();
    let chip = controller
        .probe_target
        .as_deref()
        .context("Controller has no debug flash algorithm")?;
    let requested = target
        .id
        .strip_prefix("probe:")
        .context("Invalid probe selection")?;
    let open = || -> Result<probe_rs::probe::Probe> {
        let probes: Vec<_> = Lister::new()
            .list_all()
            .into_iter()
            .filter(|p| selector(p) == requested)
            .collect();
        let [info] = probes.as_slice() else {
            bail!("The selected probe disconnected or became ambiguous");
        };
        let mut probe = info.open()?;
        probe.select_protocol(if plan.protocol == Protocol::Jtag {
            WireProtocol::Jtag
        } else {
            WireProtocol::Swd
        })?;
        Ok(probe)
    };
    job.check()?;
    let mut session = match open()?.attach(chip, Permissions::default()) {
        Ok(session) => session,
        Err(error) => {
            job.check()?;
            job.emit(
                Stage::Connecting,
                format!("Connecting under reset: {error}"),
                None,
            );
            open()?.attach_under_reset(chip,Permissions::default()).context("Could not attach; check target power, wiring, reset line and read protection. FFF does not unlock automatically")?
        }
    };
    let mut core = session.core(0)?;
    let silicon = silicon::identify(&mut core, plan.board)?;
    if plan.board.id == "arduino-nano-every-muxto-bootloader" {
        ensure!(
            core.read_word_32(0x00804000)? & 7 == 7,
            "SAMD11 BOOTPROT protects the bootloader; write refused"
        );
    }
    core.halt(Duration::from_secs(2))?;
    let identity = silicon.id;
    let capacity = silicon.capacity;
    let uid = silicon.uid(&mut core)?;
    let uid_text = uid
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    let mut recovery_identity = uid.to_vec();
    recovery_identity.extend(capacity.to_le_bytes());
    job.confirm_identity("probe-identity", &recovery_identity)?;
    job.evidence.chip_identity = Some(format!(
        "{} 0x{identity:x}, {capacity} bytes, UID {uid_text}",
        plan.board.mcu
    ));
    if plan.erase_only.is_some() {
        drop(core);
        let sectors = plan.erase_sectors()?;
        let total = super::progress::sector_bytes(&sectors);
        for (index, (_, range)) in sectors.iter().enumerate() {
            job.check()?;
            let current_uid = silicon.uid(&mut session.core(0)?)?;
            ensure!(current_uid == uid, "Connected controller changed");
            job.mutate()?;
            job.emit(
                Stage::Erasing,
                "Erasing flash sectors",
                Some(index as f64 / sectors.len() as f64),
            );
            probe_rs::flashing::erase(
                &mut session,
                &mut FlashProgress::empty(),
                u64::from(range.start),
                u64::from(range.end),
                false,
            )?;
        }
        for (_, range) in sectors {
            let mut address = range.start;
            while address < range.end {
                job.check()?;
                let mut data = vec![0; (range.end - address).min(4096) as usize];
                session.core(0)?.read_8(u64::from(address), &mut data)?;
                super::erase::verify_blank(address, &data)?;
                address += data.len() as u32;
                job.evidence.bytes_verified += data.len() as u64;
                job.checking_blank(total);
            }
        }
        job.evidence.verification_method = Some("probe-blank-readback".into());
        return Ok(Verification::Verified);
    }
    let sectors = controller.touched_sectors(
        &plan.firmware.segments,
        plan.board.flash_start,
        plan.board.flash_end,
    )?;
    let total = super::progress::sector_bytes(&sectors);
    let merged = if let Some(cached) = job.prepared("probe") {
        cached
    } else {
        let mut merged = Vec::new();
        let mut read = 0;
        job.preserving(read, total);
        for (_, range) in sectors {
            job.check()?;
            let mut data = vec![0; (range.end - range.start) as usize];
            core.read_8(u64::from(range.start), &mut data)
                .context("Cannot preserve protected or unreadable flash; no erase performed")?;
            read += data.len() as u64;
            job.preserving(read, total);
            merged.push(crate::controllers::preserve_sector(
                range.start,
                data,
                &plan.firmware.segments,
            )?);
        }
        job.remember("probe", &merged);
        merged
    };
    drop(core);
    // The library receives only normal flash data, never option bytes or an unlock permission.
    // Erase one sector per commit so cancellation is honored between erase units.
    if plan.settings.erase == Erase::Chip {
        bail!("Use page/sector erase for probe uploads; automatic mass-unlock is not supported");
    }
    for segment in &merged {
        job.check()?;
        let current_uid = silicon.uid(&mut session.core(0)?)?;
        ensure!(
            current_uid == uid,
            "Connected controller changed; refusing to erase"
        );
        if job.evidence.recovery_attempts > 0 {
            let mut actual = vec![0; segment.data.len()];
            session
                .core(0)?
                .read_8(u64::from(segment.address), &mut actual)?;
            if actual == segment.data {
                job.evidence.bytes_verified += actual.len() as u64;
                continue;
            }
        }
        let mut loader = session.target().flash_loader();
        loader.add_data(u64::from(segment.address), &segment.data)?;
        let mut options = DownloadOptions::default();
        options.verify = true;
        options.keep_unwritten_bytes = true;
        job.mutate()?;
        let mut processed = 0;
        let mut length = 0;
        options.progress = FlashProgress::new(|event| {
            let (operation, part) = match event {
                ProgressEvent::AddProgressBar {
                    operation: ProgressOperation::Program,
                    total,
                } => {
                    length = total.unwrap_or(0);
                    return;
                }
                ProgressEvent::Started(operation) => (operation, 0.0),
                ProgressEvent::Progress {
                    operation: ProgressOperation::Program,
                    size,
                    ..
                } if length > 0 => {
                    processed += size;
                    (
                        ProgressOperation::Program,
                        (processed as f64 / length as f64).min(1.0),
                    )
                }
                _ => return,
            };
            let (stage, fraction) = match operation {
                ProgressOperation::Erase => (Stage::Erasing, 0.0),
                ProgressOperation::Fill => (Stage::Writing, 0.0),
                ProgressOperation::Program => (Stage::Writing, 0.1 + 0.8 * part),
                ProgressOperation::Verify => (Stage::Verifying, 0.9),
            };
            let done = job.evidence.bytes_verified as f64 + fraction * segment.data.len() as f64;
            job.emit(
                stage,
                "Programming and verifying flash via debug probe",
                Some(done / total as f64),
            );
        });
        loader.commit(&mut session, options)?;
        job.evidence.bytes_verified += segment.data.len() as u64;
        job.emit(
            Stage::Verifying,
            "Programming and verifying flash via debug probe",
            Some(job.evidence.bytes_verified as f64 / total as f64),
        );
    }
    job.evidence.verification_method = Some("probe-readback".into());
    job.check()?;
    let mut vectors = [0; 8];
    session
        .core(0)?
        .read_8(u64::from(controller.flash_start), &mut vectors)?;
    if controller
        .validate_boot_vectors(&vectors, controller.flash_start, controller.end())
        .is_err()
    {
        job.emit(
            Stage::Restarting,
            "Flash verified; no valid reset vectors. Core remains halted.",
            None,
        );
        return Ok(Verification::Verified);
    }
    job.emit(Stage::Restarting, "Resetting and releasing the core", None);
    let mut core = session.core(0)?;
    core.reset_and_halt(Duration::from_secs(2))?;
    job.evidence.restart_requested = true;
    core.run()?;
    Ok(Verification::Verified)
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_configured_probe_target_has_a_flash_algorithm() {
        let registry = probe_rs::config::Registry::from_builtin_families();
        for controller in crate::controllers::all()
            .iter()
            .filter(|c| c.probe_target.is_some())
        {
            let target = registry
                .get_target_by_name(controller.probe_target.as_ref().unwrap())
                .unwrap();
            assert!(!target.flash_algorithms.is_empty());
        }
    }
}
