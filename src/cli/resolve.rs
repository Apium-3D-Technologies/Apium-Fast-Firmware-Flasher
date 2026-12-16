//! Resolve one physical attachment before any active protocol probe.
use super::*;
use anyhow::Context;

use crate::{
    firmware::ImageHint,
    flash::planner::{Action, Profiles, identification_protocols},
};

pub(super) struct WriteRequest<'a> {
    pub selector: &'a Selector,
    pub dry_run: bool,
    pub operation: Operation,
    pub hint: ImageHint,
    pub uf2: bool,
}

impl<'a> WriteRequest<'a> {
    pub fn flash(args: &'a FlashArgs, source: &Source, board: Option<&Board>) -> Result<Self> {
        let hint = if board.is_none() {
            ImageHint::read(source)?
        } else {
            ImageHint::Unknown
        };
        let uf2 = matches!(hint, ImageHint::Uf2(_))
            || (board.is_some_and(|b| b.supports(Protocol::Picoboot))
                && crate::firmware::is_uf2(source));
        Ok(Self {
            selector: &args.selector,
            dry_run: args.dry_run,
            operation: Operation::Flash,
            hint,
            uf2,
        })
    }

    pub fn erase(args: &'a EraseArgs) -> Self {
        Self {
            selector: &args.selector,
            dry_run: args.dry_run,
            operation: Operation::Erase,
            hint: ImageHint::Unknown,
            uf2: false,
        }
    }

    pub fn resolve(
        &self,
        board: Option<&'static Board>,
        settings: &Settings,
        options: RunOptions,
    ) -> Result<(&'static Board, Option<Device>), Error> {
        let discovery = |error| Error::from_anyhow(3, error);
        let protocol = settings
            .protocol
            .or_else(|| board.map(|b| crate::detection::transport(b, None, None)));
        if self.dry_run
            && !self.selector.is_explicit()
            && let Some(board) = board
        {
            return Ok((board, None));
        }
        match protocol {
            Some(p @ (Protocol::Swd | Protocol::Jtag)) => {
                if self.dry_run && board.is_none() {
                    return Err(Error::new(2, "A passive probe preview requires --board"));
                }
                probe_target(self, settings.probe.as_deref(), board, p, options).map_err(discovery)
            }
            Some(Protocol::AvrProgrammer) => {
                let (board, device) = external_target(
                    self.selector,
                    board,
                    settings.programmer.as_deref(),
                    self.dry_run,
                )?;
                Ok((board, Some(device)))
            }
            _ => {
                let snapshot = devices::scan().map_err(discovery)?;
                write_target(self, &snapshot, board, settings, options).map_err(discovery)
            }
        }
    }

    fn plausible(&self, device: &Device, settings: &Settings) -> bool {
        if !relevant(device) {
            return false;
        }
        if matches!(self.hint, ImageHint::Unknown) && settings.protocol.is_none() {
            // Access errors must remain visible for setup. Do not select
            // unrelated USB endpoints simply because they have a location.
            return !device.access.is_empty()
                || crate::detection::availability(device, self.operation).is_ok();
        }
        boards::all().iter().any(|board| {
            let protocol = flash::flash_protocol(board, Some(device), settings, self.uf2);
            if !self.hint.matches(board, protocol) || !device.compatible_protocol(board, protocol) {
                return false;
            }
            if device.esp_serial_jtag() && protocol != Protocol::Esp {
                return false;
            }
            match protocol {
                Protocol::Stm32Dfu => device.boot_ready(protocol),
                Protocol::Uf2 | Protocol::Picoboot => {
                    device.boot_ready(protocol)
                        || device.can_restart_into_uf2(board)
                        || device.board_candidates.contains(&board.id)
                }
                _ => true,
            }
        })
    }
}

fn write_target(
    args: &WriteRequest<'_>,
    snapshot: &[Device],
    explicit: Option<&'static Board>,
    settings: &Settings,
    options: RunOptions,
) -> Result<(&'static Board, Option<Device>)> {
    let flashing = matches!(args.operation, Operation::Flash);
    let uf2 = args.uf2;
    let pico_upload = flashing
        && explicit.is_some_and(|board| {
            board.supports(Protocol::Picoboot)
                && matches!(
                    crate::detection::transport(board, None, settings.protocol),
                    Protocol::Picoboot | Protocol::Uf2
                )
        });
    let selected = manual_selection(args.selector, snapshot, explicit)?;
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
                        // A USB location alone is enough for a manually selected DFU
                        // transition, but does not identify a board during discovery.
                        let dfu_endpoint = protocol != Protocol::Stm32Dfu
                            || device.boot_ready(protocol)
                            || device.board_candidates.contains(&board.id);
                        dfu_endpoint
                            && pico_endpoint
                            && (flashing || protocol != Protocol::Uf2)
                            && (device.compatible_protocol(board, protocol)
                                || (relevant(device)
                                    && device.ports.is_empty()
                                    && !device.access.is_empty()
                                    && (device.board_candidates.is_empty()
                                        || device.board_candidates.contains(&board.id))))
                    } else {
                        args.plausible(device, settings)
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
                || (settings.wait.is_some()
                    && explicit.is_some_and(|board| {
                        (flashing
                            && board.reset == crate::boards::Reset::DueNative
                            && settings.protocol.is_none_or(|p| p == Protocol::SamBa))
                            || matches!(
                                crate::detection::transport(board, None, settings.protocol),
                                Protocol::Uf2
                                    | Protocol::Picoboot
                                    | Protocol::Stm32Dfu
                                    | Protocol::ArduinoDfu
                            )
                    })) =>
            {
                return Ok((explicit.unwrap(), None));
            }
            [] => {
                if let Some(board) = explicit {
                    bail!(
                        "No matching controller for {}. {} Run fff list to check the connection.",
                        board.name,
                        board.instructions
                    );
                }
                bail!(
                    "No controller detected. Connect one and run fff list, or use fff boards --search to find a profile for an offline preview."
                )
            }
            _ if !args.dry_run && options.can_prompt() => {
                let labels = candidates
                    .iter()
                    .map(|device| {
                        let mut parts = vec![device.name.clone(), device.id.clone()];
                        parts.extend(
                            device
                                .ports
                                .iter()
                                .chain(&device.volume)
                                .map(|p| p.display().to_string()),
                        );
                        parts.join(" · ")
                    })
                    .collect::<Vec<_>>();
                let action = if !flashing {
                    "Choose the controller to erase"
                } else {
                    "Choose the controller to flash"
                };
                candidates[prompt::select(action, &labels)?].clone()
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
        && flashing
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
    } else {
        operation_profile(
            &selected,
            args.operation,
            settings.protocol,
            settings.baud,
            &args.hint,
            options,
            args.dry_run,
        )?
    };
    Ok((profile, Some(selected)))
}

pub(super) fn operation_profile(
    target: &Device,
    operation: Operation,
    requested: Option<Protocol>,
    baud: Option<u32>,
    hint: &ImageHint,
    options: RunOptions,
    dry_run: bool,
) -> Result<&'static Board> {
    let action =
        Action::for_operation(operation).context("This operation needs no programming profile")?;
    let mut profiles = Profiles::connected(target, operation, requested);
    if let Some(board) = profiles.automatic {
        let protocol = crate::detection::transport(board, Some(target), requested);
        ensure!(
            hint.matches(board, protocol),
            "The firmware does not match {} ({}) over {}.",
            board.name,
            board.mcu,
            protocol.name()
        );
        return Ok(board);
    }
    let pico = crate::detection::pico_rom_profile(target);
    let can_read = action == Action::Flash
        || target.boot_ready(Protocol::Stm32Dfu)
        || (action != Action::Reset && (target.esp_serial_jtag() || requested.is_some()));
    if !dry_run
        && can_read
        && (pico.is_none() || (target.boot_ready(Protocol::Picoboot) && action == Action::Flash))
        && (target.boot_protocol != Some(Protocol::Uf2) || target.boot_ready(Protocol::Picoboot))
        && !matches!(requested, Some(Protocol::Uf2))
    {
        let identity = active_identity(target, hint, requested, baud)?;
        return identified_profile(target, action, &identity, hint, options);
    }
    if let Some(rom) = pico {
        profiles.choices.retain(|b| b.mcu == rom.mcu);
    }
    profiles
        .choices
        .retain(|b| hint.matches(b, crate::detection::transport(b, Some(target), requested)));
    pick_profile(target, &profiles.choices, options, dry_run)
}

fn identified_profile(
    target: &Device,
    action: Action,
    identity: &flash::IdentityReport,
    hint: &ImageHint,
    options: RunOptions,
) -> Result<&'static Board> {
    if let [controller] = identity.controller_candidates.as_slice()
        && let Some(hint) = hint.controller()
    {
        ensure!(
            hint.eq_ignore_ascii_case(controller),
            "Firmware targets {hint}, but the selected controller is {controller}"
        );
    }
    let mut profiles = Profiles::identified(target, action, identity);
    if let Some(board) = profiles.automatic {
        return Ok(board);
    }
    profiles
        .choices
        .retain(|b| hint.matches(b, identity.protocol));
    pick_profile(target, &profiles.choices, options, false)
}

fn probe_target(
    request: &WriteRequest<'_>,
    probe: Option<&str>,
    board: Option<&'static Board>,
    protocol: Protocol,
    options: RunOptions,
) -> Result<(&'static Board, Option<Device>)> {
    let selector = request.selector;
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
        let identity = active_identity(&target, &request.hint, Some(protocol), None)?;
        identified_profile(
            &target,
            Action::for_operation(request.operation).unwrap(),
            &identity,
            &request.hint,
            options,
        )?
    };
    Ok((board, Some(target)))
}

fn active_identity(
    target: &Device,
    hint: &ImageHint,
    requested: Option<Protocol>,
    baud: Option<u32>,
) -> Result<flash::IdentityReport> {
    let cancel = interruptible().map_err(|error| anyhow!(error.message))?;
    let protocols = identification_protocols(target, hint, requested);
    ensure!(
        !protocols.is_empty(),
        "No compatible identification protocol for {}. Select --board or --protocol explicitly.",
        target.id
    );
    let mut failures = Vec::new();
    for protocol in protocols {
        match flash::identify_protocol(target, protocol, baud, &cancel) {
            Ok(identity) => return Ok(identity),
            Err(error) if error.is::<crate::access::PortBusy>() || cancel.requested() => {
                return Err(error);
            }
            Err(error) => failures.push(format!("{}: {error:#}", protocol.name())),
        }
    }
    bail!(
        "Automatic identification could not establish a safe programming profile. Select --board explicitly. {}",
        failures.join("; ")
    )
}

fn pick_profile(
    target: &Device,
    profiles: &[&'static Board],
    options: RunOptions,
    dry_run: bool,
) -> Result<&'static Board> {
    ensure!(
        !dry_run && options.can_prompt() && !profiles.is_empty(),
        "Choose a board profile with --board for {}. {}",
        target.id,
        if profiles.is_empty() {
            "Run fff boards --search <MCU> to find profiles.".into()
        } else {
            format!(
                "Matching profiles: {}.",
                profiles
                    .iter()
                    .map(|board| board.id.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        }
    );
    let labels = profiles
        .iter()
        .map(|board| {
            format!(
                "{} ({}) · {} · 0x{:08x}..0x{:08x}",
                board.name, board.id, board.mcu, board.flash_start, board.flash_end
            )
        })
        .collect::<Vec<_>>();
    Ok(profiles[prompt::select("Choose the board's flash layout", &labels)?])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_evidence_limits_serial_handshakes_and_honors_explicit_protocols() {
        let target = Device {
            ports: vec!["mock".into()],
            ..Default::default()
        };
        let stm = ImageHint::Hex(crate::firmware::Range {
            start: 0x0800_0000,
            end: 0x0800_1000,
        });
        assert_eq!(
            identification_protocols(&target, &stm, None),
            [Protocol::Stm32Uart]
        );
        assert!(identification_protocols(&target, &stm, Some(Protocol::Esp)).is_empty());
        assert_eq!(
            identification_protocols(&target, &ImageHint::Elf(83), None),
            [Protocol::Stk500v1, Protocol::Stk500v2]
        );
        assert_eq!(
            identification_protocols(&target, &ImageHint::Esp(None), None),
            [Protocol::Esp]
        );
        assert!(
            identification_protocols(&target, &ImageHint::Uf2("rp2040".into()), None).is_empty()
        );
        let native = Device {
            vid: Some(0x303a),
            pid: Some(0x1001),
            ..target
        };
        assert_eq!(
            identification_protocols(&native, &ImageHint::Unknown, None),
            [Protocol::Esp]
        );
        assert_eq!(
            flash::mcu_info::transport(&native, None),
            Some(Protocol::Esp)
        );
        assert!(!flash::mcu_info::supports_no_reset(&native, Protocol::Esp));
    }

    #[test]
    fn uf2_narrows_devices_but_not_shared_layouts_or_explicit_selectors() -> Result<()> {
        let cli = Cli::try_parse_from(["fff", "flash", "image.uf2", "--dry-run"])?;
        let Some(Command::Flash(mut args)) = cli.command else {
            panic!("flash arguments")
        };
        let devices = ["pico", "pico-2"].map(|id| Device {
            id: id.into(),
            board_candidates: vec![id.into()],
            location: Some(id.into()),
            ports: vec![id.into()],
            ..Default::default()
        });
        let select = |args: &FlashArgs, devices: &[Device]| {
            let request = WriteRequest {
                selector: &args.selector,
                dry_run: true,
                operation: Operation::Flash,
                hint: ImageHint::Uf2("rp2350".into()),
                uf2: true,
            };
            assert!(request.hint.offline_profile().is_none());
            write_target(
                &request,
                devices,
                None,
                &Settings::default(),
                RunOptions::default(),
            )
        };
        assert_eq!(select(&args, &devices)?.0.id, "pico-2");
        assert!(select(&args, &[devices[1].clone(), devices[1].clone()]).is_err());
        args.selector.device = Some("pico".into());
        assert!(
            select(&args, &devices)
                .unwrap_err()
                .to_string()
                .contains("does not match")
        );
        Ok(())
    }

    #[test]
    fn firmware_cannot_override_a_live_chip_read() {
        let target = Device {
            ports: vec!["mock".into()],
            ..Default::default()
        };
        let identity = flash::IdentityReport {
            device: target.id.clone(),
            protocol: Protocol::Esp,
            source: "silicon",
            silicon_id: None,
            flash_capacity: None,
            controller_candidates: vec!["esp32s3".into()],
            board_candidates: vec!["esp32-s3".into()],
        };
        let error = identified_profile(
            &target,
            Action::Flash,
            &identity,
            &ImageHint::Esp(Some("esp32c3".into())),
            RunOptions::default(),
        )
        .unwrap_err();
        assert!(error.to_string().contains("esp32s3") && error.to_string().contains("esp32c3"));
    }

    fn flash_target(
        args: &FlashArgs,
        snapshot: &[Device],
        board: Option<&'static Board>,
        settings: &Settings,
        options: RunOptions,
    ) -> Result<(&'static Board, Option<Device>)> {
        write_target(
            &WriteRequest {
                selector: &args.selector,
                dry_run: args.dry_run,
                operation: if args.firmware.is_some() {
                    Operation::Flash
                } else {
                    Operation::Erase
                },
                hint: ImageHint::Unknown,
                uf2: false,
            },
            snapshot,
            board,
            settings,
            options,
        )
    }

    #[test]
    fn dfu_selection_ignores_unrelated_usb_but_never_picks_between_two_roms() -> Result<()> {
        let board = boards::get("btt-octopus-v1.1-f446")?;
        let cli = Cli::try_parse_from(["fff", "flash", "image.bin", "--dry-run"])?;
        let Some(Command::Flash(mut args)) = cli.command else {
            panic!("flash arguments")
        };
        let unrelated = Device {
            id: "arduino".into(),
            location: Some("usb:1:1".into()),
            board_candidates: vec!["arduino-uno-r3".into()],
            ports: vec!["serial".into()],
            ..Device::default()
        };
        let dfu = Device {
            id: "dfu-a".into(),
            location: Some("usb:1:2".into()),
            boot_protocol: Some(Protocol::Stm32Dfu),
            ..Device::default()
        };
        let other = Device {
            id: "dfu-b".into(),
            location: Some("usb:1:3".into()),
            ..dfu.clone()
        };
        let resolve = |args: &FlashArgs, devices: &[Device]| {
            flash_target(
                args,
                devices,
                Some(board),
                &Settings::default(),
                RunOptions::default(),
            )
        };
        assert!(resolve(&args, std::slice::from_ref(&unrelated)).is_err());
        let (_, selected) = resolve(&args, &[unrelated, dfu.clone()])?;
        assert_eq!(selected.unwrap().id, "dfu-a");
        let both = [dfu, other];
        assert!(
            resolve(&args, &both)
                .unwrap_err()
                .to_string()
                .contains("Several controllers")
        );
        args.selector.device = Some("dfu-b".into());
        assert_eq!(resolve(&args, &both)?.1.unwrap().id, "dfu-b");
        Ok(())
    }

    #[test]
    fn shared_geometry_reports_matching_layouts_without_guessing() {
        let target = Device {
            id: "dfu".into(),
            boot_protocol: Some(Protocol::Stm32Dfu),
            ..Device::default()
        };
        let mut identity = flash::IdentityReport {
            device: target.id.clone(),
            protocol: Protocol::Stm32Dfu,
            source: "dfu_geometry",
            silicon_id: None,
            flash_capacity: None,
            controller_candidates: vec!["stm32f405rg".into(), "stm32f407vg".into()],
            board_candidates: vec!["stm32f405rg".into(), "stm32f407vg".into()],
        };
        let options = RunOptions {
            unattended: true,
            ..Default::default()
        };
        let error = identified_profile(
            &target,
            Action::Flash,
            &identity,
            &ImageHint::Unknown,
            options,
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("stm32f405rg") && error.contains("stm32f407vg"));
        identity.board_candidates.pop();
        assert!(
            identified_profile(
                &target,
                Action::Flash,
                &identity,
                &ImageHint::Unknown,
                options
            )
            .is_err()
        );
    }

    #[test]
    fn protocol_only_selection_ignores_incompatible_connections() -> Result<()> {
        let cli = Cli::try_parse_from([
            "fff",
            "flash",
            "image.bin",
            "--protocol",
            "stk500v1",
            "--dry-run",
        ])?;
        let Some(Command::Flash(args)) = cli.command else {
            panic!("flash arguments")
        };
        let devices = ["arduino-uno-r3", "arduino-mega-2560"].map(|profile| Device {
            id: profile.into(),
            ports: vec![profile.into()],
            board_candidates: vec![profile.into()],
            ..Device::default()
        });
        let settings = Settings {
            protocol: args.protocol,
            ..Settings::default()
        };
        let (board, selected) =
            flash_target(&args, &devices, None, &settings, RunOptions::default())?;
        assert_eq!(board.id, "arduino-uno-r3");
        assert_eq!(selected.unwrap().id, board.id);
        Ok(())
    }

    #[test]
    fn explicit_dfu_wait_works_for_profiles_with_a_uart_default() -> Result<()> {
        let board = boards::get("stm32f411ce")?;
        let cli = Cli::try_parse_from([
            "fff",
            "flash",
            "image.bin",
            "--dry-run",
            "--protocol",
            "stm32-dfu",
            "--wait-for-bootloader",
            "5",
        ])?;
        let Some(Command::Flash(args)) = cli.command else {
            panic!("flash arguments")
        };
        let settings = Settings {
            protocol: args.protocol,
            wait: args.wait_for_bootloader.map(Duration::from_secs),
            ..Settings::default()
        };
        let (_, selected) =
            flash_target(&args, &[], Some(board), &settings, RunOptions::default())?;
        assert!(selected.is_none());
        Ok(())
    }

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
        let identity = flash::IdentityReport {
            device: target.id.clone(),
            protocol: Protocol::Stk500v1,
            source: "bootloader_signature",
            silicon_id: None,
            flash_capacity: None,
            controller_candidates: vec!["atmega328p".into()],
            board_candidates: vec!["arduino-uno-r3".into(), "arduino-nano-atmega328p".into()],
        };
        let board = Profiles::identified(&target, Action::Flash, &identity)
            .automatic
            .unwrap();
        assert_eq!(board.flash_end, 0x7800);
        assert_eq!(board.baud, [115200, 57600]);
        assert!(
            Profiles::identified(&target, Action::Erase, &identity)
                .automatic
                .is_none()
        );
        Ok(())
    }
}
