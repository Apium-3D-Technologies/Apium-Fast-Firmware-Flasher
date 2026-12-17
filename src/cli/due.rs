//! "due" is a family selector. Never turn it into a fixed USB port preference.
use super::*;
use crate::usb_name::{self, due::Change};

pub(super) fn family(id: &str) -> bool {
    id.eq_ignore_ascii_case("due") || id.eq_ignore_ascii_case("arduino-due")
}

pub(super) fn require_usb(board: Option<&str>, external: bool) -> Result<()> {
    ensure!(
        !external || !board.is_some_and(family),
        "The due selector requires a Due USB connection. Use an exact board profile for external probes."
    );
    Ok(())
}

pub(super) fn resolve(
    selector: &mut Selector,
    board: &mut Option<String>,
    options: RunOptions,
    wait_native: bool,
) -> Result<()> {
    if !board.as_deref().is_some_and(family) {
        return Ok(());
    }
    let snapshot = devices::scan()?;
    let explicit = manual_selection(selector, &snapshot, None)?;
    let choices = explicit
        .as_ref()
        .map_or(snapshot.as_slice(), std::slice::from_ref);
    let matches = candidates(choices);
    if matches.is_empty() && explicit.is_none() && wait_native {
        *board = Some("arduino-due-native".into());
        return Ok(());
    }
    let (device, profile) = choose(&matches, options.can_prompt())?;
    ensure!(
        device.ports.len() == 1,
        "Due USB detected without a unique serial interface. Check fff list --verbose and USB drivers"
    );
    selector.pinned = Some(device.clone());
    *board = Some(profile.id.clone());
    Ok(())
}

// Include known endpoints that are missing a serial driver in ambiguity checks.
fn profile(device: &Device) -> Option<&'static Board> {
    let [id] = device.board_candidates.as_slice() else {
        return None;
    };
    let board = boards::get(id).ok()?;
    (board.mcu == "sam3x8e" && board.protocol == Protocol::SamBa).then_some(board)
}

fn candidates(devices: &[Device]) -> Vec<(&Device, &'static Board)> {
    devices
        .iter()
        .filter_map(|device| profile(device).map(|board| (device, board)))
        .collect()
}

fn choose<'a>(
    matches: &[(&'a Device, &'static Board)],
    prompt_user: bool,
) -> Result<(&'a Device, &'static Board)> {
    match matches {
        [one] => Ok(*one),
        [] => bail!(
            "No matching Arduino Due connection. Check fff list. For recovery use Native USB and fff flash arduino-due-native <FILE> --wait-for-bootloader 60. ERASE removes the installed firmware."
        ),
        _ => {
            let labels = matches
                .iter()
                .map(|(d, b)| {
                    let mode = if d.boot_ready(Protocol::SamBa) {
                        "SAM-BA ROM"
                    } else {
                        &b.name
                    };
                    format!(
                        "{} · {mode} · {}",
                        d.ports
                            .first()
                            .map_or_else(|| "USB".into(), |p| p.display().to_string()),
                        d.id
                    )
                })
                .collect::<Vec<_>>();
            ensure!(
                prompt_user,
                "Several Arduino Due connections match. Use --port or --device. {}",
                labels.join(", ")
            );
            Ok(matches[prompt::select("Choose the Arduino Due connection", &labels)?])
        }
    }
}

#[derive(Args, Default)]
#[group(id = "bridge_operation", multiple = false, requires = "mc")]
#[command(next_help_heading = "Arduino Due bridge operations")]
pub(super) struct Flags {
    /// List Due USB connections without resetting the SAM3X (default).
    #[arg(hide_short_help = true, long)]
    status: bool,
    /// Test the SRAM helper without driving pins on the selected Native ROM port.
    #[arg(
        hide_short_help = true,
        long,
        requires = "port",
        conflicts_with = "no_reset"
    )]
    isp_test: bool,
    /// Request DFU on an installed FFF Bridge.
    #[arg(
        hide_short_help = true,
        long,
        requires = "port",
        conflicts_with = "no_reset"
    )]
    dfu: bool,
    /// Check a Due bridge BIN or HEX and optional bootloader offline.
    #[arg(hide_short_help = true, long, value_name = "FILE")]
    check: Option<PathBuf>,
    /// Save a verified backup from DFU or wired ISP.
    #[arg(hide_short_help = true, long)]
    backup: bool,
    /// Update or restore the --mc Due bridge from a verified BIN or HEX.
    #[arg(long, visible_alias = "restore", value_name = "FILE")]
    update: Option<PathBuf>,
    /// Change the USB product in a supported stock application.
    #[arg(hide_short_help = true, long, value_name = "PRODUCT")]
    rename: Option<String>,
    /// Install bundled FFF Bridge (DFU) or Bridge and loader (wired ISP).
    #[arg(hide_short_help = true, long)]
    flash_bootloader: bool,
    /// Show the bundled LUFA license.
    #[arg(hide_short_help = true, long)]
    bridge_license: bool,
}

#[derive(Args, Default)]
pub(super) struct BridgeArgs {
    /// Show Due USB status or select one bridge operation. Accepts Due or Arduino-Due.
    #[arg(
        long,
        visible_alias = "micro-controller",
        value_parser = ["Due", "Arduino-Due"],
        ignore_case = true,
        conflicts_with_all = ["target", "board", "programmer", "probe", "protocol", "auto", "alias", "dry_run", "_allow_reset"]
    )]
    pub mc: Option<String>,
    #[command(flatten)]
    flags: Flags,
    /// Also validate a loader with --check or program it with --update --wired.
    #[arg(hide_short_help = true, long, requires = "mc", value_name = "FILE")]
    bootloader: Option<PathBuf>,
    /// Confirm external level-shifted ICSP wiring to the Native ROM board.
    #[arg(hide_short_help = true, long, requires_all = ["mc", "port"], conflicts_with = "no_reset")]
    wired: bool,
    /// Approve the selected bridge operation without prompting.
    #[arg(
        hide_short_help = true,
        long,
        requires = "mc",
        conflicts_with = "no_reset"
    )]
    yes: bool,
}

fn custom(d: &Device) -> bool {
    usb_name::fff::detected(d).is_some_and(|m| m.id == 1)
        || (d.vid, d.pid, d.usb_product.as_deref(), d.usb_revision)
            == (Some(0x1209), Some(1), Some("FFF Due Bridge"), Some(0x0100))
}

pub(crate) fn guidance(d: &Device) -> Option<(&'static str, &'static str)> {
    if usb_name::due_dfu(d) {
        return Some((
            "16U2 DFU candidate",
            "Board unknown. Use fff info --mc Due --backup --device <ID> to check the application.",
        ));
    }
    let board = profile(d)?;
    if d.ports.len() != 1 {
        return Some((
            "Due USB / serial unavailable",
            "Check USB drivers and fff list --verbose before proceeding.",
        ));
    }
    match board.id.as_str() {
        "arduino-due-native" if d.boot_ready(Protocol::SamBa) => Some((
            "Native USB / SAM-BA ROM",
            "Ready for fff flash due <FILE> --port <PORT>. FFF checks the SAM3X8E before writing.",
        )),
        "arduino-due-native" => Some((
            "Native USB / application",
            "Use fff flash due <FILE> --port <PORT>. If USB stops responding, use Native recovery.",
        )),
        "arduino-due-programming" if custom(d) => Some((
            "Programming / FFF Due Bridge",
            "Use fff info --mc Due --dfu --port <PORT> for bridge maintenance.",
        )),
        "arduino-due-programming" => Some((
            "Programming / USB serial",
            "Use fff flash due <FILE> --port <PORT>. Entering SAM-BA can erase the SAM3X application. Use ISP for the 16U2.",
        )),
        _ => None,
    }
}

pub(crate) fn details(d: &Device) -> Option<(&'static str, String)> {
    let (mode, hint) = guidance(d)?;
    let port = d
        .ports
        .first()
        .map_or_else(String::new, |p| p.display().to_string());
    Some((
        mode,
        hint.replace("<PORT>", &port)
            .replace("<ID>", &shell_argument(&d.id)),
    ))
}

fn status(snapshot: &[Device]) -> Output {
    let mut connections = Vec::new();
    let mut lines = Vec::new();
    for d in snapshot {
        let Some((mode, hint)) = details(d) else {
            continue;
        };
        let ports = d
            .ports
            .iter()
            .map(|p| p.display().to_string())
            .collect::<Vec<_>>()
            .join(", ");
        lines.push(format!("{mode}  {ports}\n  {}\n  {hint}", d.id));
        connections.push(json!({"device":d.id,"ports":d.ports,"mode":mode,"hint":hint,"software_dfu":custom(d),"dfu_candidate":usb_name::due_dfu(d)}));
    }
    if lines.is_empty() {
        lines.push("No Due USB connection detected. For Native USB recovery use fff flash arduino-due-native <FILE> --wait-for-bootloader 60. ERASE deletes the existing application.".into());
    }
    Output::new(json!({"connections":connections}), lines.join("\n"))
}

pub(crate) fn enter_dfu(d: &Device) -> Result<Device> {
    ensure!(
        (custom(d) || usb_name::fff::detected(d).is_some()) && d.location.is_some(),
        "Software DFU requires an FFF Due Bridge with a known USB location. Stock Due bridges require ISP"
    );
    drop(usb_name::fff::maintenance(d, 19200)?);
    let start = std::time::Instant::now();
    while start.elapsed() < Duration::from_secs(10) {
        let matches = devices::scan()?
            .into_iter()
            .filter(|v| v.location == d.location && usb_name::due_dfu(v))
            .collect::<Vec<_>>();
        if let [boot] = matches.as_slice() {
            return Ok(boot.clone());
        }
        thread::sleep(devices::POLL_INTERVAL);
    }
    bail!(
        "No 16U2 DFU endpoint returned at the selected USB socket. Check the DFU bootloader and USB driver"
    )
}

pub(super) fn run(
    args: InfoArgs,
    options: RunOptions,
    progress: &progress::Bar,
) -> Result<Output, Error> {
    let invalid = |e| Error::from_anyhow(2, e);
    let failed = |e| Error::from_anyhow(3, e);
    let BridgeArgs {
        flags,
        bootloader,
        wired,
        yes,
        ..
    } = args.bridge;
    let selected_arg = args.selector.is_explicit();
    let service =
        flags.backup || flags.flash_bootloader || flags.rename.is_some() || flags.update.is_some();
    if (wired && !service)
        || (yes && !service && !flags.dfu)
        || (bootloader.is_some() && !(flags.check.is_some() || (wired && flags.update.is_some())))
    {
        return Err(Error::new(
            2,
            "Use --wired with a bridge operation. --bootloader requires --check or --update --wired.",
        ));
    }
    if flags.bridge_license || flags.check.is_some() {
        if selected_arg {
            return Err(Error::new(
                2,
                "This operation is offline. Omit the device selector.",
            ));
        }
        if let Some(file) = flags.check {
            Change::update(&file, bootloader.as_deref()).map_err(invalid)?;
            return Ok(Output::new(
                json!({"application":file,"bootloader":bootloader}),
                "Supported Due bridge image. No device access.",
            ));
        }
        return Ok(Output::new(
            json!({"lufa":usb_name::fff::LICENSE}),
            usb_name::fff::LICENSE,
        ));
    }
    if args.no_reset && (flags.dfu || flags.isp_test || service) {
        return Err(Error::new(2, "Use --no-reset only for passive USB status"));
    }
    if service
        && ((!wired && args.selector.device.is_none()) || (wired && args.selector.port.is_none()))
    {
        return Err(Error::new(
            2,
            "Select a DFU endpoint with --device or confirm a level-shifted ISP connection with --wired --port <ROM-PORT>",
        ));
    }
    let snapshot = devices::scan().map_err(failed)?;
    let selection = manual_selection(&args.selector, &snapshot, None).map_err(invalid)?;
    if !service && !flags.isp_test && !flags.dfu {
        if let Some(d) = selection {
            if guidance(&d).is_none() {
                return Err(Error::new(
                    2,
                    "Selected connection is not a Due or 16U2 DFU candidate",
                ));
            }
            return Ok(status(&[d]));
        }
        return Ok(status(&snapshot));
    }
    let selected = selection
        .ok_or_else(|| Error::new(2, "Select the exact interface with --port or --device"))?;
    if flags.isp_test || flags.dfu {
        if flags.dfu {
            if !custom(&selected) {
                return Err(Error::new(
                    2,
                    "No FFF Due Bridge here. Stock bridges require ISP.",
                ));
            }
            if !yes {
                confirm(
                    options,
                    progress,
                    &format!("Disconnect {} and enter bridge DFU", selected.id),
                    "Enter DFU",
                )?;
            }
        }
        let _guard = flash::lock_connection(&selected, None).map_err(failed)?;
        let d = selected
            .revalidate(&devices::scan().map_err(failed)?)
            .map_err(failed)?;
        if flags.dfu {
            return Ok(status(&[enter_dfu(&d).map_err(failed)?]));
        }
        flash::isp::service(&d, false, |_| unreachable!()).map_err(failed)?;
        return Ok(Output::new(
            json!({"device":d.id,"sram_verified":true,"gpio":false}),
            "SAM3X8E SRAM applet verified. No GPIO used.",
        ));
    }
    if (wired && !usb_name::fff::wired(&selected)) || (!wired && !usb_name::due_dfu(&selected)) {
        return Err(Error::new(
            2,
            "Select the active Native SAM-BA ROM for wired ISP or a 16U2 DFU device. Run fff info --mc Due.",
        ));
    }
    let change = if let Some(file) = flags.update {
        Change::update(&file, bootloader.as_deref()).map_err(invalid)?
    } else if let Some(product) = flags.rename {
        Change::Rename(product)
    } else if flags.flash_bootloader {
        Change::Install("arduino-due-programming")
    } else {
        Change::Backup
    };
    if !yes && (!flags.backup || wired) {
        let action = match (&change, wired) {
            (Change::Backup, _) => "Read the 16U2 via level-shifted ISP",
            (Change::Install(_) | Change::Update(_, Some(_)), true) => {
                "Erase and reprogram the 16U2 including its DFU bootloader"
            }
            (_, true) => {
                "Erase and reprogram the 16U2 via level-shifted ISP, preserving its boot section"
            }
            _ => "Replace the 16U2 application via DFU. The bootloader stays installed",
        };
        confirm(
            options,
            progress,
            &format!("{action} at {}", selected.id),
            "Continue",
        )?;
    }
    let receipt =
        usb_name::due::service(&selected, wired, change, &interruptible()?).map_err(failed)?;
    let message = if receipt.written {
        "Bridge written and verified"
    } else if receipt.recognized {
        "Supported 16U2 bridge"
    } else {
        "Unrecognized 16U2 application"
    };
    Ok(Output::new(
        json!({"device":selected.id,"backup":receipt.backup,"sha256":receipt.hash,"recognized":receipt.recognized,"written":receipt.written}),
        format!("{message}. Backup saved to {}", receipt.backup.display()),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn maintenance_requires_exact_transport_and_version() {
        let mut d = Device {
            vid: Some(0x2341),
            pid: Some(0x003d),
            location: Some("usb:1".into()),
            ports: vec!["COM4".into()],
            board_candidates: vec!["arduino-due-programming".into()],
            ..Default::default()
        };
        assert!(!custom(&d));
        assert!(!usb_name::candidate(&d));
        assert!(guidance(&d).unwrap().1.contains("ISP"));
        d.vid = Some(0x1209);
        d.pid = Some(1);
        d.usb_product = Some("FFF Due Bridge".into());
        assert!(!custom(&d));
        d.usb_revision = Some(0x100);
        assert!(custom(&d));
        d.pid = Some(0x2fef);
        assert!(!usb_name::due_dfu(&d));
        d.vid = Some(0x03eb);
        assert!(usb_name::due_dfu(&d) && !custom(&d));
        assert!(guidance(&d).unwrap().1.contains("unknown"));
    }

    #[test]
    fn bridge_cli_rejects_conflicting_operations() {
        for args in [
            "fff due status",
            "fff info --backup",
            "fff info --mc Due --dfu",
            "fff info --mc Due --backup --wired",
            "fff info --mc Due --status --backup",
            "fff info --micro-controller Due --status --backup",
            "fff info --mc Due --flash-bootloader --dry-run",
            "fff info --mc Due --backup --device usb:1 --wired --port COM4",
        ] {
            assert!(
                Cli::try_parse_from(args.split_whitespace()).is_err(),
                "{args}"
            );
        }
        for args in [
            "fff info --mc Due",
            "fff info --micro-controller Due --status --no-reset",
            "fff info --mc Due --backup --device usb:1",
            "fff info --micro-controller arduino-due --update app.bin --wired --port COM4 --bootloader dfu.bin",
            "fff info --mc Due --restore app.bin --device usb:1",
        ] {
            assert!(
                Cli::try_parse_from(args.split_whitespace()).is_ok(),
                "{args}"
            );
        }
    }
    #[test]
    fn due_selection_is_independent_of_enumeration_order() -> Result<()> {
        let mut devices = [
            "arduino-due-programming",
            "arduino-due-native",
            "arduino-uno-r3",
        ]
        .map(|id| Device {
            id: id.into(),
            board_candidates: vec![id.into()],
            ports: vec![id.into()],
            ..Default::default()
        });
        for _ in 0..2 {
            assert!(choose(&candidates(&devices), false).is_err());
            devices.reverse();
        }
        assert_eq!(
            choose(&candidates(&devices[0..1]), false)?.1.id,
            "arduino-due-programming"
        );
        devices[1].boot_protocol = Some(Protocol::SamBa);
        assert_eq!(
            choose(&candidates(&devices[1..]), false)?.1.id,
            "arduino-due-native"
        );
        assert!(choose(&candidates(&devices[2..]), false).is_err());
        Ok(())
    }
}
