use super::*;
use espflash::connection::ResetBeforeOperation;

#[derive(Debug, Serialize)]
pub struct IdentityReport {
    pub device: String,
    pub protocol: Protocol,
    pub source: &'static str,
    pub silicon_id: Option<String>,
    pub flash_capacity: Option<u32>,
    pub controller_candidates: Vec<String>,
    pub board_candidates: Vec<String>,
}

pub(crate) fn programmer_board(
    target: &Device,
    programmer: &str,
    cancel: &Cancel,
) -> Result<&'static Board> {
    let report = inspect(
        target.clone(),
        None,
        Some(Protocol::AvrProgrammer),
        true,
        Some(programmer),
        cancel,
        |_| {},
    )?;
    let [id] = report.board_candidates.as_slice() else {
        bail!(
            "No unique full-flash AVR profile for signature {:?}; specify --board",
            report.silicon_id
        )
    };
    crate::boards::get(id)
}

/// Inspect the selected attachment. Never runs erase, unprotect, or an erase-triggering
/// boot transition. Opening serial or using a debug probe needs disturbance consent.
pub fn inspect(
    target: Device,
    board: Option<&Board>,
    protocol: Option<Protocol>,
    allow_reset: bool,
    programmer: Option<&str>,
    cancel: &Cancel,
    mut progress: impl FnMut(Progress),
) -> Result<IdentityReport> {
    let detected_programmer = target.programmer().map(str::to_owned);
    let programmer = programmer.or(detected_programmer.as_deref());
    let board = board.or_else(|| crate::detection::board(&target));
    let protocol = protocol
        .or_else(|| programmer.map(|_| Protocol::AvrProgrammer))
        .or_else(|| board.map(|b| crate::detection::transport(b, Some(&target), None)))
        .or_else(|| target.id.starts_with("probe:").then_some(Protocol::Swd))
        .or_else(|| target.boot_ready(Protocol::Picoboot).then_some(Protocol::Picoboot))
        .or(target.boot_protocol)
        .context("Choose the board or transport for this connection; an adapter alone does not identify its MCU")?;
    ensure!(
        allow_reset
            || (protocol == Protocol::Bossac && target.boot_ready(protocol))
            || matches!(
                protocol,
                Protocol::Picoboot | Protocol::Stm32Dfu | Protocol::ArduinoDfu
            ),
        "Probing this connection can interrupt the running application. Confirm with --allow-reset"
    );
    let mut job = Job {
        cancel,
        progress: &mut progress,
        changed: false,
        stage: None,
        prepared: Default::default(),
        evidence: Evidence::default(),
    };
    job.check()?;
    let _lock = lock_target(&target, protocol)?;
    let mut target = if target.id.starts_with("explicit:")
        || (target.programmer().is_some() && target.vid.is_none())
    {
        target
    } else {
        target.revalidate(&devices::scan()?)?
    };
    if let Some(board) = board {
        ensure!(
            target.compatible_protocol(board, protocol),
            "The selected connection does not match the requested board and transport"
        );
    }
    crate::access::release_for_protocol(&target, protocol)?;
    if protocol == Protocol::Picoboot
        && !target.boot_ready(Protocol::Picoboot)
        && let Some(board) = board
        && target.can_restart_into_uf2(board)
    {
        ensure!(
            allow_reset,
            "Entering BOOTSEL interrupts the application; confirm with --allow-reset"
        );
        job.check()?;
        if target.can_pico_reset(board) {
            super::pico::request_bootsel(&target)?;
        } else {
            touch_1200(target.serial_path()?)?;
        }
        let deadline = Instant::now() + Duration::from_secs(30);
        job.emit(
            Stage::WaitingForBootloader,
            "Waiting for the selected Pico in BOOTSEL",
            None,
        );
        loop {
            job.wait()?;
            let mut candidates = devices::scan()?.into_iter().filter(|d| {
                d.location == target.location
                    && d.boot_ready(Protocol::Picoboot)
                    && d.compatible_protocol(board, Protocol::Picoboot)
            });
            if let Some(found) = candidates.next() {
                ensure!(
                    candidates.next().is_none(),
                    "More than one bootloader endpoint appeared"
                );
                target = found;
                break;
            }
            ensure!(
                Instant::now() < deadline,
                "BOOTSEL did not appear. {}",
                board.instructions
            );
        }
    }
    target = crate::setup::prepare_active(&target)?;
    let mut report = IdentityReport {
        device: target.id.clone(),
        protocol,
        source: "silicon",
        silicon_id: None,
        flash_capacity: None,
        board_candidates: Vec::new(),
        controller_candidates: Vec::new(),
    };
    let mut stm_id = None;
    let mut dfu_geometry = None;
    match protocol {
        Protocol::Stm32Uart => {
            let baud = board
                .and_then(|b| b.baud.first().copied())
                .unwrap_or(115200);
            let (id, capacity) = super::uart::inspect(&target, baud, &job)?;
            stm_id = Some(id);
            report.flash_capacity = capacity;
        }
        Protocol::Swd | Protocol::Jtag => {
            let (id, capacity, controller) = super::probe::inspect(board, &target, protocol)?;
            if let Some(controller) = controller {
                report.controller_candidates.push(controller);
                report.silicon_id = Some(format!("0x{id:08x}"));
            } else {
                stm_id = Some(id.try_into()?);
            }
            report.flash_capacity = Some(capacity);
        }
        Protocol::Stm32Dfu => {
            let (base, sizes) = super::dfu::inspect(&target)?;
            report.source = "dfu_geometry";
            report.flash_capacity = sizes.iter().copied().try_fold(0u32, u32::checked_add);
            dfu_geometry = Some((base, sizes));
        }
        Protocol::ArduinoDfu => {
            let board = board.context("Select the Arduino DFU profile")?;
            super::dfu::arduino_transfer(&target, false)?;
            report.source = "bootloader_usb_profile";
            report.controller_candidates.push(board.mcu.clone());
        }
        Protocol::Picoboot if target.boot_ready(Protocol::Picoboot) => {
            report.source = "rom_usb_family";
            report.controller_candidates.push(
                if target.pid == Some(3) {
                    "rp2040"
                } else {
                    "rp2350"
                }
                .into(),
            );
            if let Ok(Some(id)) = super::pico::inspect(&target) {
                report.silicon_id = Some(id);
                report.source = "silicon";
            }
        }
        Protocol::Picoboot | Protocol::Uf2 => bail!(
            "Enter BOOTSEL for ROM identification. Use the board's BOOTSEL button during reconnect."
        ),
        Protocol::Bossac => {
            let board = board.context("Select the SAMD USB board profile")?;
            report.silicon_id = Some(super::bossac::connect(board, &target, &mut job)?.chip);
            report.flash_capacity = Some(board.controller().flash_size);
            report.controller_candidates.push(board.mcu.clone());
        }
        Protocol::SamBa => {
            let chip = if target.boot_ready(Protocol::SamBa) {
                super::sam::inspect(&target, true)?
            } else if crate::detection::due_read_transition(&target) {
                let profile = board.context("Select the FFF Due Native USB profile")?;
                let boot = super::sam::read_endpoint(profile, &target, &mut job)?;
                super::sam::inspect(&boot, true)?
            } else if crate::detection::klipper_due_native(&target) {
                super::sam::klipper::inspect(&target, &mut job)?
            } else if board.is_some_and(|b| b.reset == crate::boards::Reset::DueProgramming) {
                super::sam::inspect(&target, false).context("SAM-BA did not answer on the Programming port. Use the confirmed bootloader workflow if entry requires erasing firmware.")?
            } else {
                bail!(
                    "Use the Due Programming port or enter SAM-BA through the confirmed Bootloader operation"
                );
            };
            report.silicon_id = Some(format!("SAM3X8E CHIPID 0x{chip:08x}"));
            report.controller_candidates.push("sam3x8e".into());
            report.flash_capacity = Some(512 * 1024);
        }
        Protocol::Esp => {
            let mut connection = super::esp::connect(&target, ResetBeforeOperation::DefaultReset)?;
            connection.begin()?;
            let chip = if super::esp8266::identify(&mut connection).unwrap_or(false) {
                "esp8266".into()
            } else {
                let chip = connection.detect_chip(false)?;
                report.flash_capacity = super::esp::flash_size(&mut connection, chip)
                    .ok()
                    .map(|size| size.size());
                chip.to_string()
            };
            report.silicon_id = Some(chip.clone());
            report.controller_candidates.push(chip);
        }
        Protocol::Avr109
        | Protocol::Jtag2Updi
        | Protocol::Stk500v1
        | Protocol::Stk500v2
        | Protocol::AvrProgrammer => {
            let signature = if protocol == Protocol::AvrProgrammer && board.is_none() {
                super::avr::external_signature(
                    &target,
                    programmer.context("Select an AVR programmer")?,
                    &mut job,
                )?
            } else {
                let board = board
                    .context("Choose an AVR board profile before probing its serial bootloader")?;
                super::avr::inspect(board, &target, protocol, programmer, None, &mut job)?
            };
            if !matches!(protocol, Protocol::AvrProgrammer | Protocol::Jtag2Updi) {
                report.source = "bootloader_signature";
            }
            report.silicon_id = Some(format!(
                "{:02x}{:02x}{:02x}",
                signature[0], signature[1], signature[2]
            ));
            if let Some(controller) = super::avr::controller_for_signature(signature) {
                report.controller_candidates.push(controller.into());
            }
        }
    }
    job.check()?;
    if let Some(id) = stm_id {
        report.silicon_id = Some(format!("0x{id:04x}"));
    }
    for candidate in crate::boards::all() {
        let c = candidate.controller();
        let same_controller = if let Some(id) = stm_id {
            c.chip_id == Some(id)
                && report
                    .flash_capacity
                    .is_none_or(|size| c.flash_size == size)
        } else if let Some((base, sizes)) = &dfu_geometry {
            c.flash_start == *base
                && c.sectors()
                    .iter()
                    .map(|r| r.end - r.start)
                    .eq(sizes.iter().copied())
        } else {
            report
                .controller_candidates
                .iter()
                .any(|id| id.eq_ignore_ascii_case(&c.id))
        };
        if same_controller {
            if !report
                .controller_candidates
                .iter()
                .any(|id| id.eq_ignore_ascii_case(&c.id))
            {
                report.controller_candidates.push(c.id.clone());
            }
            if (protocol != Protocol::AvrProgrammer || candidate.protocol == protocol)
                && candidate.supports(protocol)
                && (target.board_candidates.is_empty()
                    || target.board_candidates.contains(&candidate.id))
            {
                report.board_candidates.push(candidate.id.clone());
            }
        }
    }
    Ok(report)
}
