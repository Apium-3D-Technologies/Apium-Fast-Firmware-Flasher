//! Resolve one physical attachment before any active protocol probe.
use super::*;
use anyhow::Context;

pub(super) fn flash_target(
    args: &FlashArgs,
    snapshot: &[Device],
    explicit: Option<&'static Board>,
    settings: &Settings,
    options: RunOptions,
) -> Result<(&'static Board, Option<Device>)> {
    let source = args.firmware.as_ref().map(|path| Source::File {
        path: path.clone(),
        offset: args.offset,
    });
    let uf2 = source.as_ref().is_some_and(crate::firmware::is_uf2);
    let pico_upload = source.is_some()
        && explicit.is_some_and(|board| {
            board.supports(Protocol::Picoboot)
                && matches!(
                    crate::detection::transport(board, None, settings.protocol),
                    Protocol::Picoboot | Protocol::Uf2
                )
        });
    let selected = manual_selection(&args.selector, snapshot, explicit)?;
    let selected = if let Some(selected) = selected {
        selected
    } else {
        let collect = |snapshot: &[Device]| {
            snapshot
                .iter()
                .filter(|device| {
                    if let Some(board) = explicit {
                        let protocol = flash::flash_protocol(board, Some(device), settings, uf2);
                        let pico_endpoint = !matches!(protocol, Protocol::Picoboot | Protocol::Uf2)
                            || device.boot_ready(protocol)
                            || device.can_restart_into_uf2(board)
                            || (pico_upload
                                && device.location.is_some()
                                && device.board_candidates.contains(&board.id));
                        pico_endpoint
                            && (args.firmware.is_some() || protocol != Protocol::Uf2)
                            && (device.compatible_protocol(board, protocol)
                                || (relevant(device)
                                    && device.ports.is_empty()
                                    && !device.access.is_empty()
                                    && (device.board_candidates.is_empty()
                                        || device.board_candidates.contains(&board.id))))
                    } else {
                        relevant(device)
                    }
                })
                .cloned()
                .collect::<Vec<_>>()
        };
        let mut candidates = collect(snapshot);
        let native_usb = candidates.iter().any(|device| {
            device.boot_protocol.is_some()
                || device.pico_reset_interface.is_some()
                || crate::detection::due_read_transition(device)
        });
        if (candidates.len() != 1 || native_usb) && !args.dry_run {
            // Composite USB and drive endpoints can appear separately while
            // changing boot modes. Settle passive discovery before selection.
            let start = std::time::Instant::now();
            let mut changed = start;
            while (candidates.is_empty() || changed.elapsed() < devices::SETTLE)
                && start.elapsed() < Duration::from_secs(3)
            {
                thread::sleep(devices::POLL_INTERVAL);
                let next = collect(&devices::scan()?);
                if next != candidates {
                    candidates = next;
                    changed = std::time::Instant::now();
                }
            }
        }
        match candidates.as_slice() {
            [device] => device.clone(),
            [] if pico_upload
                || (args.wait_for_bootloader.is_some()
                    && explicit.is_some_and(|board| {
                        matches!(
                            board.protocol,
                            Protocol::Uf2
                                | Protocol::Picoboot
                                | Protocol::Stm32Dfu
                                | Protocol::ArduinoDfu
                        )
                    })) =>
            {
                return Ok((explicit.unwrap(), None));
            }
            [] => bail!("No matching controller is connected. Connect it and run fff list."),
            _ if !args.dry_run && options.can_prompt() => {
                let labels = candidates
                    .iter()
                    .map(|device| {
                        format!(
                            "{} · {} · {}",
                            device.name,
                            device.id,
                            device
                                .ports
                                .iter()
                                .map(|path| path.display().to_string())
                                .collect::<Vec<_>>()
                                .join(", ")
                        )
                    })
                    .collect::<Vec<_>>();
                candidates[prompt::select("Choose the controller to flash", &labels)?].clone()
            }
            _ => bail!(
                "Several controllers match: {}. Select one with --device, --port or --alias; --board alone cannot distinguish identical boards. Run fff list.",
                candidates
                    .iter()
                    .map(|device| device.id.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        }
    };
    let pico_rom = crate::detection::pico_rom_profile(&selected);
    let pico_application = selected.boot_protocol.is_none()
        && source.is_some()
        && (pico_upload
            || explicit.is_none()
                && crate::detection::board(&selected)
                    .or(pico_rom)
                    .is_some_and(|board| {
                        matches!(
                            crate::detection::transport(board, None, settings.protocol),
                            Protocol::Picoboot | Protocol::Uf2
                        )
                    }));
    let selected = if args.dry_run || pico_application {
        selected
    } else {
        crate::setup::prepare_active(&selected)?
    };
    let profile = if let Some(board) = explicit {
        board
    } else if let Some(programmer) = selected.programmer() {
        ensure!(!args.dry_run, "Offline programmer previews require --board");
        flash::programmer_board(
            &selected,
            programmer,
            &interruptible().map_err(|e| anyhow!(e.message))?,
        )?
    } else if let Some(board) = crate::detection::board(&selected) {
        board
    } else if let Some(rom) = pico_rom.filter(|_| selected.boot_protocol.is_none()) {
        // Ask for a flash layout before resetting. The running firmware only identifies the MCU family.
        pico_operation_profile(
            &selected,
            rom,
            Operation::Flash,
            settings.protocol,
            options,
            args.dry_run,
        )?
    } else if let Some(source) = source.as_ref().filter(|_| !args.dry_run) {
        let hint = crate::firmware::controller_hint(source)?;
        let identity = active_identity(&selected, hint.as_deref())?;
        let [controller] = identity.controller_candidates.as_slice() else {
            bail!("The connection did not identify one controller. Select --board explicitly.");
        };
        if let Some(hint) = hint {
            ensure!(
                hint == *controller,
                "Firmware targets {hint}, but the selected controller is {controller}"
            );
        }
        safe_profile(&selected, controller, identity.protocol)
            .or_else(|_| pick_profile(&selected, &identity.board_candidates, options, false))?
    } else {
        return pick_profile(&selected, &selected.board_candidates, options, args.dry_run)
            .map(|board| (board, Some(selected)));
    };
    Ok((profile, Some(selected)))
}

pub(super) fn probe_target(
    selector: &Selector,
    probe: Option<&str>,
    board: Option<&'static Board>,
    protocol: Protocol,
    dry_run: bool,
    options: RunOptions,
) -> Result<(&'static Board, Option<Device>)> {
    if let Some(board) = board
        && !selector.is_explicit()
        && probe.is_none()
    {
        return Ok((board, None));
    }
    let devices = devices::scan()?;
    let target = if let Some(probe) = probe {
        devices::by_id(&devices, &format!("probe:{probe}"))?.clone()
    } else if let Some(selected) = manual_selection(selector, &devices, board)? {
        selected
    } else {
        let mut probes = devices.into_iter().filter(|d| d.id.starts_with("probe:"));
        let selected = probes.next().context("Connect a debug probe")?;
        ensure!(
            probes.next().is_none(),
            "Several debug probes match. Select one with --probe"
        );
        selected
    };
    ensure!(
        target.id.starts_with("probe:"),
        "Select a debug probe for SWD or JTAG"
    );
    let board = if let Some(board) = board {
        board
    } else {
        ensure!(!dry_run, "A passive probe preview requires --board");
        let cancel = interruptible().map_err(|e| anyhow!(e.message))?;
        let identity = flash::inspect(
            target.clone(),
            None,
            Some(protocol),
            true,
            None,
            &cancel,
            |_| {},
        )?;
        pick_profile(&target, &identity.board_candidates, options, false)?
    };
    Ok((board, Some(target)))
}

fn active_identity(target: &Device, hint: Option<&str>) -> Result<flash::IdentityReport> {
    let cancel = interruptible().map_err(|error| anyhow!(error.message))?;
    if target.id.starts_with("probe:")
        || target.boot_ready(Protocol::Picoboot)
        || matches!(
            target.boot_protocol,
            Some(Protocol::SamBa | Protocol::Bossac | Protocol::Stm32Dfu)
        )
    {
        return flash::inspect(
            target.clone(),
            None,
            target.boot_protocol.map(|protocol| {
                if protocol == Protocol::Uf2 {
                    Protocol::Picoboot
                } else {
                    protocol
                }
            }),
            true,
            None,
            &cancel,
            |_| {},
        );
    }
    if hint.is_none_or(|value| value.starts_with("esp")) {
        match flash::inspect(
            target.clone(),
            None,
            Some(Protocol::Esp),
            true,
            None,
            &cancel,
            |_| {},
        ) {
            Ok(identity) => return Ok(identity),
            Err(error) if hint.is_some() || error.is::<crate::access::PortBusy>() => {
                return Err(error);
            }
            Err(_) => {}
        }
    }
    let mut failures = Vec::new();
    for id in ["arduino-nano-atmega328p", "arduino-mega-2560"] {
        let board = boards::get(id)?;
        match flash::inspect(
            target.clone(),
            Some(board),
            Some(board.protocol),
            true,
            None,
            &cancel,
            |_| {},
        ) {
            Ok(identity) if !identity.controller_candidates.is_empty() => return Ok(identity),
            Ok(_) => failures.push(format!("{id}: unknown signature")),
            Err(error) if error.is::<crate::access::PortBusy>() => return Err(error),
            Err(error) => failures.push(format!("{id}: {error}")),
        }
    }
    bail!(
        "Automatic identification could not establish a safe programming profile. Select --board explicitly. {}",
        failures.join("; ")
    )
}

fn safe_profile(target: &Device, controller: &str, protocol: Protocol) -> Result<&'static Board> {
    // Reviewed conservative defaults for the nine-board acceptance set. Unknown
    // families or layouts require an explicit choice rather than a guessed offset.
    let id = match (controller, protocol) {
        ("atmega328p", Protocol::Stk500v1) => "arduino-nano-atmega328p", // shared safe 30 KiB range, both known baud rates
        ("atmega2560", Protocol::Stk500v2) => "arduino-mega-2560",
        ("atmega4809", Protocol::Jtag2Updi) => "arduino-nano-every",
        ("rp2040", Protocol::Picoboot) => "pico", // conservative 2 MiB; backend confirms physical capacity
        ("rp2350", Protocol::Picoboot) => "pico-2",
        ("sam3x8e", Protocol::SamBa) => "arduino-due-native",
        (value, Protocol::Esp) => {
            return boards::all()
                .iter()
                .find(|board| board.mcu == value && board.protocol == Protocol::Esp)
                .context("No matching ESP profile");
        }
        _ => bail!("No reviewed automatic profile for this controller/transport"),
    };
    let board = boards::get(id)?;
    ensure!(
        target.compatible_protocol(board, protocol),
        "The selected endpoint is incompatible with the conservative profile"
    );
    Ok(board)
}

fn pick_profile(
    target: &Device,
    candidates: &[String],
    options: RunOptions,
    dry_run: bool,
) -> Result<&'static Board> {
    let profiles = candidates
        .iter()
        .filter_map(|id| boards::get(id).ok())
        .collect::<Vec<_>>();
    if let [profile] = profiles.as_slice() {
        return Ok(profile);
    }
    ensure!(
        !dry_run && options.can_prompt() && !profiles.is_empty(),
        "Choose a board profile with --board for {}. Run fff boards for profiles.",
        target.id
    );
    let labels = profiles
        .iter()
        .map(|board| format!("{} ({})", board.name, board.id))
        .collect::<Vec<_>>();
    Ok(profiles[prompt::select("Choose the board's flash layout", &labels)?])
}

pub(super) fn pico_operation_profile(
    target: &Device,
    rom: &Board,
    operation: Operation,
    requested: Option<Protocol>,
    options: RunOptions,
    dry_run: bool,
) -> Result<&'static Board> {
    let protocol = crate::detection::transport(rom, Some(target), requested);
    let candidates = crate::detection::profiles_for(target, operation)
        .filter(|board| board.mcu == rom.mcu && board.supports(protocol))
        .map(|board| board.id.clone())
        .collect::<Vec<_>>();
    pick_profile(target, &candidates, options, dry_run)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn running_klipper_pico_requires_flash_layout_before_any_reset() -> Result<()> {
        let cli = Cli::try_parse_from([
            "fff",
            "flash",
            "unused.uf2",
            "--device",
            "usb:1:2",
            "--json",
        ])?;
        let Some(Command::Flash(args)) = cli.command else {
            panic!("flash arguments");
        };
        let target = Device {
            id: "usb:1:2".into(),
            location: Some("usb:1:2".into()),
            vid: Some(0x1d50),
            pid: Some(0x614e),
            name: "Chamber_Heater_rp2040".into(),
            usb_manufacturer: Some("Klipper".into()),
            ports: vec!["unused-port".into()],
            ..Device::default()
        };
        let error = flash_target(
            &args,
            &[target],
            None,
            &Settings::default(),
            RunOptions {
                json: Some(JsonFormat::Compact),
                ..RunOptions::default()
            },
        )
        .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("Choose a board profile with --board")
        );
        Ok(())
    }

    #[test]
    fn pico_flash_can_use_a_known_run_mode_attachment_without_reset_support() -> Result<()> {
        let cli =
            Cli::try_parse_from(["fff", "flash", "unused.uf2", "--board", "pico", "--dry-run"])?;
        let Some(Command::Flash(args)) = cli.command else {
            panic!("flash arguments");
        };
        assert!(args.wait_for_bootloader.is_none());
        let board = boards::get("pico")?;
        let pico = Device {
            id: "known-pico".into(),
            location: Some("usb:1:2".into()),
            board_candidates: vec![board.id.clone()],
            ..Device::default()
        };
        let unrelated = Device {
            id: "usb:serial-bridge".into(),
            location: Some("usb:1:3".into()),
            ports: vec!["other-port".into()],
            ..Device::default()
        };
        let (_, selected) = flash_target(
            &args,
            &[unrelated, pico],
            Some(board),
            &Settings::default(),
            RunOptions::default(),
        )?;
        assert_eq!(selected.unwrap().id, "known-pico");
        Ok(())
    }

    #[test]
    fn erase_ignores_a_stale_drive_only_endpoint_for_the_same_pico() -> Result<()> {
        let cli =
            Cli::try_parse_from(["fff", "flash", "unused.bin", "--board", "pico", "--dry-run"])?;
        let Some(Command::Flash(mut args)) = cli.command else {
            panic!("flash arguments");
        };
        args.firmware = None; // Erase reuses this target resolver without a firmware source.
        let board = boards::get("pico")?;
        let drive = Device {
            id: "old-volume".into(),
            volume: Some("BOOTSEL".into()),
            boot_protocol: Some(Protocol::Uf2),
            board_candidates: vec![board.id.clone()],
            ..Device::default()
        };
        let physical = Device {
            id: "physical-pico".into(),
            vid: Some(0x2e8a),
            pid: Some(3),
            location: Some("usb:1:2".into()),
            ..drive.clone()
        };
        let unrelated_usb = Device {
            id: "usb:keyboard".into(),
            location: Some("usb:9:1".into()),
            vid: Some(0x046d),
            pid: Some(0xc628),
            ..Device::default()
        };
        let unrelated_serial = Device {
            id: "usb:serial-bridge".into(),
            location: Some("usb:9:2".into()),
            ports: vec!["other-port".into()],
            ..Device::default()
        };
        let (_, selected) = flash_target(
            &args,
            &[drive, unrelated_usb, unrelated_serial, physical],
            Some(board),
            &Settings::default(),
            RunOptions::default(),
        )?;
        assert_eq!(selected.unwrap().id, "physical-pico");
        Ok(())
    }

    #[test]
    fn conservative_avr_profile_keeps_the_larger_bootloader_protected() -> Result<()> {
        let target = Device {
            ports: vec!["mock".into()],
            ..Device::default()
        };
        let board = safe_profile(&target, "atmega328p", Protocol::Stk500v1)?;
        assert_eq!(board.flash_end, 0x7800);
        assert_eq!(board.baud, [115200, 57600]);
        assert!(safe_profile(&target, "atmega328p", Protocol::Stk500v2).is_err());
        Ok(())
    }
}
