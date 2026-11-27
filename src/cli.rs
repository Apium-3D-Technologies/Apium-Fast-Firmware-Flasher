use std::{
    collections::BTreeSet,
    ffi::OsString,
    io::{self, IsTerminal, Write},
    path::PathBuf,
    thread,
    time::{Duration, Instant},
};

use anyhow::{Result, anyhow, bail, ensure};
use clap::{Args, Parser, Subcommand, error::ErrorKind};
use serde::Serialize;
use serde_json::{Value, json};

use crate::{
    DESCRIPTION, NAME, VERSION, aliases,
    boards::{self, Board, Protocol},
    devices::{self, Device, Identification, Round},
    firmware::Source,
    flash::{self, Cancel, Erase, FailureKind, Prepared, Settings, Verification},
};

#[derive(Parser)]
#[command(name = NAME, version = VERSION, about = DESCRIPTION, max_term_width = 100)]
#[command(
    after_long_help = "Run afk in a terminal to launch the interactive interface.\n\
    Run afk guide offsets, afk guide architectures, or afk guide permissions for offline reference."
)]
pub struct Cli {
    /// Write one machine-readable result to stdout.
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// List connected firmware targets or identify a board by unplugging it.
    Detect {
        /// Guide the user through an unplug and reconnect round.
        #[arg(long, conflicts_with = "active")]
        identify: bool,
        /// Identify the selected target through its programming connection.
        #[arg(long)]
        active: bool,
        #[command(flatten)]
        selector: Selector,
        #[arg(long, requires = "active")]
        board: Option<String>,
        #[arg(long, value_enum, requires = "active")]
        protocol: Option<Protocol>,
        /// Permit resets or interruptions caused by opening a serial port or probe.
        #[arg(long, requires = "active")]
        allow_reset: bool,
        /// AVRDUDE programmer ID for a read-only AVR signature probe.
        #[arg(long, requires_all = ["active", "board", "port"])]
        programmer: Option<String>,
    },
    /// Read hardware information from one selected MCU.
    #[command(
        after_long_help = "Examples\n  afk mcu-info --device DEV_ID --allow-reset\n  afk mcu-info --port COM4 --protocol esp --allow-reset --json\n  afk mcu-info --probe VID:PID:SERIAL --board stm32f411ce --allow-reset"
    )]
    McuInfo(McuInfoArgs),
    /// List board profiles or show flash details for one profile.
    Boards { id: Option<String> },
    /// Upload local firmware to one target.
    #[command(
        after_long_help = "Examples\n  afk flash sketch.hex --board arduino-uno-r3 --port COM4\n  afk flash firmware.bin --board btt-octopus-v1.1-f446 --wait-for-bootloader 30\n  afk flash --board esp32 --alias controller --segment 0x1000=bootloader.bin --segment 0x10000=app.bin\n  afk flash blink.uf2 --board pico\n  afk flash blink.uf2 --board pico --protocol uf2 --allow-unverified\n\nSee afk guide offsets, afk guide architectures, and afk guide permissions."
    )]
    Flash(FlashArgs),
    /// Remove the installed application and verify the resulting flash.
    Erase(EraseArgs),
    /// Diagnose USB, serial ports, debug probes, and embedded programmer availability.
    Doctor {
        /// Explicitly open the selected serial port; driver defaults may reset a board.
        #[arg(long, requires = "device")]
        active: bool,
        #[arg(long)]
        device: Option<String>,
    },
    /// List the platform bundle's complete AVRDUDE programmer catalog.
    Programmers,
    /// Open a serial monitor with bounded buffering and safe reconnect.
    Monitor(MonitorArgs),
    /// Reset an identified target without uploading or erasing firmware.
    Reset {
        #[command(flatten)]
        selector: Selector,
        /// Exact board profile for shared BOOTSEL IDs or custom Pico SDK firmware.
        #[arg(long)]
        board: Option<String>,
    },
    /// Enter the detected USB bootloader without a firmware file.
    Bootloader {
        #[command(flatten)]
        selector: Selector,
        /// Exact board profile for shared BOOTSEL IDs or custom Pico SDK firmware.
        #[arg(long)]
        board: Option<String>,
        /// Confirm the Due bootloader's firmware erase.
        #[arg(long)]
        yes: bool,
        /// Allow a temporary disconnect of the selected Linux USB port held by Klipper.
        #[arg(long)]
        allow_klipper_takeover: bool,
    },
    /// Manage persistent device names and export Linux serial links.
    Alias {
        #[command(subcommand)]
        command: AliasCommand,
    },
    /// Read an offline reference topic.
    Guide {
        /// Reference topic to display.
        #[arg(value_enum)]
        topic: Topic,
    },
    #[command(name = "__helper-smoke-test", hide = true)]
    HelperSmokeTest,
}

#[derive(Args, Default)]
struct Selector {
    /// Device ID shown by afk detect.
    #[arg(long, conflicts_with_all = ["port", "alias"])]
    device: Option<String>,
    /// Serial endpoint such as COM4, /dev/cu.usbmodem..., or /dev/serial/by-id/...
    #[arg(long, conflicts_with = "alias")]
    port: Option<PathBuf>,
    /// Persistent afk device alias.
    #[arg(long)]
    alias: Option<String>,
}

#[derive(Args)]
struct McuInfoArgs {
    #[command(flatten)]
    selector: Selector,
    /// Exact debug probe selector shown by afk doctor.
    #[arg(long, conflicts_with_all = ["device", "port", "alias", "programmer"])]
    probe: Option<String>,
    /// Board profile used to configure the connection, when needed.
    #[arg(long)]
    board: Option<String>,
    /// Override automatic selection of the programming transport.
    #[arg(long, value_enum)]
    protocol: Option<Protocol>,
    /// AVRDUDE programmer ID. Select its exact endpoint with --port.
    #[arg(long, requires_all = ["board", "port"])]
    programmer: Option<String>,
    /// Allow interruption from a reset, serial or debug session, or temporary RAM probe.
    #[arg(long)]
    allow_reset: bool,
}

#[derive(Args)]
struct EraseArgs {
    #[command(flatten)]
    selector: Selector,
    #[arg(long)]
    board: Option<String>,
    #[arg(long, value_enum)]
    protocol: Option<Protocol>,
    #[arg(long)]
    programmer: Option<String>,
    #[arg(long, conflicts_with_all = ["device", "port", "alias", "programmer"])]
    probe: Option<String>,
    /// Preserve reviewed bootloader regions, or erase all flash including flash bootloaders.
    #[arg(long, value_enum, default_value_t)]
    mode: flash::EraseMode,
    /// Confirm this erase operation (also applies to application-only erase).
    #[arg(long)]
    yes: bool,
    /// Install verified deactivation firmware in the application area.
    #[arg(long)]
    allow_inactive_firmware: bool,
    /// Allow a temporary disconnect of the selected Linux USB port held by Klipper.
    #[arg(long)]
    allow_klipper_takeover: bool,
    /// Show a provisional plan without opening or resetting hardware; requires --board.
    #[arg(long)]
    dry_run: bool,
    #[arg(long)]
    report: Option<PathBuf>,
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..))]
    baud: Option<u32>,
    #[arg(long, value_name = "SECONDS", value_parser = clap::value_parser!(u64).range(1..=600))]
    wait_for_bootloader: Option<u64>,
}

#[derive(Args)]
struct FlashArgs {
    /// Local .bin, .hex, .elf, or .uf2 image.
    #[arg(required_unless_present = "segment", conflicts_with = "segment")]
    firmware: Option<PathBuf>,
    /// ESP image segment, repeatable. Use a hexadecimal or decimal address.
    #[arg(long, value_name = "ADDRESS=FILE", value_parser = parse_segment, conflicts_with = "offset")]
    segment: Vec<(u32, PathBuf)>,
    #[command(flatten)]
    selector: Selector,
    /// Board profile ID shown by afk boards.
    #[arg(long)]
    board: Option<String>,
    /// Require a specific upload protocol.
    #[arg(long, value_enum)]
    protocol: Option<Protocol>,
    /// AVRDUDE programmer ID. Use --protocol avr-programmer and a full-controller profile.
    #[arg(long)]
    programmer: Option<String>,
    /// Exact debug probe selector shown by afk doctor.
    #[arg(long, conflicts_with_all=["device","port","alias","programmer"])]
    probe: Option<String>,
    /// Validate the addressed image and show erase ranges without opening or resetting hardware.
    #[arg(long)]
    dry_run: bool,
    /// Save the final JSON report to a new file.
    #[arg(long)]
    report: Option<PathBuf>,
    /// Override the serial baud rate.
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..))]
    baud: Option<u32>,
    /// Absolute flash address for a raw binary.
    #[arg(long, value_name = "ADDRESS", value_parser = parse_address)]
    offset: Option<u32>,
    /// Erase touched pages or sectors, or explicitly erase the entire chip.
    #[arg(long, value_enum, default_value_t)]
    erase: Erase,
    /// Confirm full-chip erase.
    #[arg(long)]
    yes: bool,
    /// Allow a UF2 drive upload without device readback.
    #[arg(long)]
    allow_unverified: bool,
    /// Allow a temporary disconnect of the selected Linux USB port held by Klipper.
    #[arg(long)]
    allow_klipper_takeover: bool,
    /// Wait for bootloader mode, in seconds, after automatic or manual entry.
    #[arg(long, value_name = "SECONDS", value_parser = clap::value_parser!(u64).range(1..=600))]
    wait_for_bootloader: Option<u64>,
}

#[derive(Args)]
struct MonitorArgs {
    #[command(flatten)]
    selector: Selector,
    #[arg(long, default_value_t=115200, value_parser=clap::value_parser!(u32).range(1..))]
    baud: u32,
    #[arg(long, default_value_t=8, value_parser=clap::value_parser!(u8).range(5..=8))]
    data_bits: u8,
    #[arg(long, default_value_t=1, value_parser=clap::value_parser!(u8).range(1..=2))]
    stop_bits: u8,
    #[arg(long, value_enum, default_value_t=crate::monitor::MonitorParity::None)]
    parity: crate::monitor::MonitorParity,
    #[arg(long, value_enum, default_value_t=crate::monitor::LineEnding::CrLf)]
    line_ending: crate::monitor::LineEnding,
    #[arg(long)]
    hex: bool,
    #[arg(long)]
    timestamps: bool,
    /// Assert DTR on open. This may reset the connected board.
    #[arg(long)]
    dtr: bool,
    /// Assert RTS on open.
    #[arg(long)]
    rts: bool,
    /// Allow a temporary disconnect of the selected Linux USB port held by Klipper.
    #[arg(long)]
    allow_klipper_takeover: bool,
    #[arg(long)]
    log: Option<PathBuf>,
}

#[derive(Subcommand)]
enum AliasCommand {
    /// List saved device names.
    List,
    /// Create a name for a selected device.
    Set {
        name: String,
        #[arg(long)]
        device: String,
    },
    /// Change an existing device name.
    Rename { old: String, new: String },
    /// Remove a saved device name.
    Remove { name: String },
    /// Print a Linux udev rule for /dev/serial/by-afk/NAME.
    ExportUdev { name: String },
}

#[derive(Clone, Copy, clap::ValueEnum)]
enum Topic {
    Recovery,
    Monitor,
    Programmers,
    Offsets,
    Architectures,
    Permissions,
}

impl Topic {
    fn content(self) -> &'static str {
        match self {
            Self::Recovery => include_str!("../resources/help/recovery.md"),
            Self::Monitor => include_str!("../resources/help/monitor.md"),
            Self::Programmers => include_str!("../resources/help/programmers.md"),
            Self::Offsets => include_str!("../resources/help/offsets.md"),
            Self::Architectures => include_str!("../resources/help/architectures.md"),
            Self::Permissions => include_str!("../resources/help/permissions.md"),
        }
    }
}

pub fn parse_address(text: &str) -> Result<u32, String> {
    let text = text.trim();
    let number = text
        .strip_prefix("0x")
        .or_else(|| text.strip_prefix("0X"))
        .map_or_else(|| text.parse(), |hex| u32::from_str_radix(hex, 16));
    number.map_err(|_| {
        format!("Invalid 32-bit address `{text}`. Use hexadecimal (0x...) or decimal.")
    })
}

fn parse_segment(value: &str) -> Result<(u32, PathBuf), String> {
    let (address, path) = value.split_once('=').ok_or("Expected ADDRESS=FILE.")?;
    if path.is_empty() {
        return Err("A firmware path is required.".into());
    }
    Ok((parse_address(address)?, PathBuf::from(path)))
}

struct Output {
    data: Value,
    text: String,
}

impl Output {
    fn new(data: impl Serialize, text: impl Into<String>) -> Self {
        Self {
            data: json!(data),
            text: text.into(),
        }
    }
}

struct Error {
    code: u8,
    message: String,
    details: Option<Value>,
}

impl Error {
    fn new(code: u8, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            details: None,
        }
    }

    fn from_anyhow(code: u8, error: anyhow::Error) -> Self {
        Self::new(code, format!("{error:#}"))
    }
}

pub fn run(args: impl IntoIterator<Item = OsString>) -> u8 {
    let args: Vec<_> = args.into_iter().collect();
    let json_requested = args
        .iter()
        .take_while(|arg| arg.as_os_str() != "--")
        .any(|arg| arg == "--json");
    let cli = match Cli::try_parse_from(args) {
        Ok(cli) => cli,
        Err(error)
            if matches!(
                error.kind(),
                ErrorKind::DisplayHelp | ErrorKind::DisplayVersion
            ) || !json_requested =>
        {
            let code = error.exit_code() as u8;
            let _ = error.print();
            return code;
        }
        Err(error) => return send_error(true, Error::new(2, error.to_string())),
    };
    let Some(command) = cli.command else {
        return if !cli.json && io::stdin().is_terminal() && io::stdout().is_terminal() {
            match crate::tui::run() {
                Ok(()) => 0,
                Err(error) => send_error(false, Error::from_anyhow(1, error)),
            }
        } else {
            send_error(
                cli.json,
                Error::new(
                    2,
                    "Use a terminal for the TUI, or run `afk --help` for CLI commands.",
                ),
            )
        };
    };
    if let Command::Monitor(args) = command {
        if cli.json {
            return send_error(
                true,
                Error::new(2, "Monitor is a byte stream. Use --log instead of --json."),
            );
        }
        return match monitor_command(args) {
            Ok(()) => 0,
            Err(error) => send_error(false, Error::from_anyhow(1, error)),
        };
    }
    match dispatch(command) {
        Ok(output) => {
            let result = if cli.json {
                write_json(&json!({"schema_version": 2, "status": "ok", "result": output.data}))
            } else {
                writeln!(io::stdout().lock(), "{}", output.text.trim_end())
            };
            if result.is_ok()
                || result.is_err_and(|error| error.kind() == io::ErrorKind::BrokenPipe)
            {
                0
            } else {
                1
            }
        }
        Err(error) => send_error(cli.json, error),
    }
}

fn write_json(document: &Value) -> io::Result<()> {
    writeln!(io::stdout().lock(), "{document}")
}

pub(crate) fn save_report(path: &std::path::Path, document: &Value) -> Result<()> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| std::path::Path::new("."));
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    serde_json::to_writer_pretty(temporary.as_file_mut(), document)?;
    temporary.as_file().sync_all()?;
    temporary.persist_noclobber(path)?;
    Ok(())
}

fn send_error(json: bool, error: Error) -> u8 {
    if json {
        let _ = write_json(&json!({
            "schema_version": 2,
            "status": "error",
            "error": { "exit_code": error.code, "message": error.message, "details":error.details }
        }));
    } else {
        eprintln!("afk: {}", error.message);
    }
    error.code
}

fn interruptible() -> Result<Cancel, Error> {
    let cancel = Cancel::default();
    let handler = cancel.clone();
    ctrlc::set_handler(move || handler.request())
        .map_err(|error| Error::new(1, error.to_string()))?;
    Ok(cancel)
}

fn dispatch(command: Command) -> Result<Output, Error> {
    match command {
        Command::McuInfo(args) => mcu_info_command(args),
        Command::Detect {
            active: true,
            selector,
            board,
            protocol,
            allow_reset,
            programmer,
            ..
        } => {
            let explicit =
                selector.device.is_some() || selector.port.is_some() || selector.alias.is_some();
            if !explicit {
                return Err(Error::new(
                    2,
                    "Active detection requires --device, --port, or --alias",
                ));
            }
            let board = board
                .as_deref()
                .map(boards::get)
                .transpose()
                .map_err(|e| Error::from_anyhow(2, e))?;
            let target = if programmer.is_some() {
                if protocol.is_some_and(|p| p != Protocol::AvrProgrammer) {
                    return Err(Error::new(2, "--programmer requires avr-programmer"));
                }
                Device::explicit_port(selector.port.as_deref().expect("programmer port"))
            } else {
                let snapshot = devices::scan().map_err(|e| Error::from_anyhow(3, e))?;
                manual_selection(&selector, &snapshot)
                    .map_err(|e| Error::from_anyhow(3, e))?
                    .expect("an explicit selector")
            };
            let cancel = interruptible()?;
            let report = flash::inspect(
                target,
                board,
                protocol,
                allow_reset,
                programmer.as_deref(),
                &cancel,
                |p| eprintln!("{}", p.message),
            )
            .map_err(|e| Error::from_anyhow(if cancel.requested() { 130 } else { 3 }, e))?;
            let text = serde_json::to_string_pretty(&report)
                .map_err(|e| Error::from_anyhow(1, e.into()))?;
            Ok(Output::new(report, text))
        }
        Command::Detect { selector, .. }
            if selector.device.is_some() || selector.port.is_some() || selector.alias.is_some() =>
        {
            Err(Error::new(
                2,
                "Device selectors for detect require --active",
            ))
        }
        Command::Detect {
            identify: false, ..
        } => {
            let (devices, warnings) =
                devices::scan_with_diagnostics().map_err(|error| Error::from_anyhow(3, error))?;
            let aliases = aliases::load().map_err(|error| Error::from_anyhow(2, error))?;
            let devices: Vec<_> = devices.iter().filter(|device| relevant(device)).collect();
            let text = devices
                .iter()
                .map(|device| describe(device, &aliases))
                .collect::<Vec<_>>()
                .join("\n");
            let entries: Vec<_> = devices
                .iter()
                .map(|device| device_json(device, &aliases))
                .collect();
            let text = if text.is_empty() {
                "No firmware targets detected.".into()
            } else {
                text
            };
            let output = if warnings.is_empty() {
                text
            } else {
                format!("{text}\n{}", warnings.join("\n"))
            };
            Ok(Output::new(
                json!({"devices": entries, "warnings": warnings}),
                output,
            ))
        }
        Command::Detect { identify: true, .. } => {
            let device = identify(&interruptible()?)?;
            let aliases = aliases::load().map_err(|error| Error::from_anyhow(2, error))?;
            Ok(Output::new(
                device_json(&device, &aliases),
                describe(&device, &aliases),
            ))
        }
        Command::Boards { id } => {
            list_boards(id.as_deref()).map_err(|error| Error::from_anyhow(2, error))
        }
        Command::Flash(args) => flash_command(args),
        Command::Erase(args) => erase_command(args),
        Command::Doctor { active, device } => {
            let report = crate::diagnostics::doctor(active, device.as_deref())
                .map_err(|e| Error::from_anyhow(3, e))?;
            let text =
                serde_json::to_string_pretty(&report).map_err(|e| Error::new(1, e.to_string()))?;
            Ok(Output::new(report, text))
        }
        Command::Programmers => {
            let entries = flash::avr::programmers().map_err(|e| Error::from_anyhow(2, e))?;
            let text = entries
                .iter()
                .map(|p| format!("{:<24} {}", p.id, p.name))
                .collect::<Vec<_>>()
                .join("\n");
            Ok(Output::new(entries, text))
        }
        Command::Monitor(_) => unreachable!("monitor handled before result serialization"),
        Command::Reset { selector, board } => {
            let snapshot = devices::scan().map_err(|e| Error::from_anyhow(3, e))?;
            let target = operation_target(&selector, &snapshot, true)
                .map_err(|e| Error::from_anyhow(3, e))?;
            let board = board
                .as_deref()
                .map(boards::get)
                .transpose()
                .map_err(|e| Error::from_anyhow(2, e))?
                .or_else(|| crate::detection::board(&target))
                .ok_or_else(|| {
                    Error::new(2, "Select the exact reset board profile with --board")
                })?;
            flash::reset::execute(board, &target).map_err(|e| Error::from_anyhow(3, e))?;
            Ok(Output::new(
                json!({"operation":"reset", "board":board.id, "device":target.id, "reset_requested":true}),
                format!("Reset requested: {}", board.name),
            ))
        }
        Command::Bootloader {
            selector,
            board,
            yes,
            allow_klipper_takeover,
        } => {
            let snapshot = devices::scan().map_err(|e| Error::from_anyhow(3, e))?;
            let target = operation_target(&selector, &snapshot, true)
                .map_err(|e| Error::from_anyhow(3, e))?;
            let board = board
                .as_deref()
                .map(boards::get)
                .transpose()
                .map_err(|e| Error::from_anyhow(2, e))?
                .or_else(|| crate::detection::board(&target))
                .ok_or_else(|| {
                    Error::new(2, "Select the exact bootloader board profile with --board")
                })?;
            let report = flash::enter_bootloader_for(
                board,
                target,
                yes,
                allow_klipper_takeover,
                &interruptible()?,
                |p| eprintln!("{}", p.message),
            )
            .map_err(|e| Error::from_anyhow(3, e))?;
            let text = format!(
                "Bootloader ready: {} ({})",
                report.board,
                report.protocol.name()
            );
            Ok(Output::new(report, text))
        }
        Command::Alias { command } => {
            alias_command(command).map_err(|error| Error::from_anyhow(2, error))
        }
        Command::Guide { topic } => Ok(Output::new(
            json!({"content": topic.content()}),
            topic.content(),
        )),
        Command::HelperSmokeTest => {
            flash::helper_smoke_test().map_err(|error| Error::from_anyhow(1, error))?;
            Ok(Output::new(
                json!({"helper": "avrdude"}),
                "Embedded AVRDUDE passed its smoke test.",
            ))
        }
    }
}

fn mcu_info_command(args: McuInfoArgs) -> Result<Output, Error> {
    if args.selector.device.is_none()
        && args.selector.port.is_none()
        && args.selector.alias.is_none()
        && args.probe.is_none()
    {
        return Err(Error::new(
            2,
            "MCU Info requires one target: --device, --port, --alias, or --probe",
        ));
    }
    let board = args
        .board
        .as_deref()
        .map(boards::get)
        .transpose()
        .map_err(|error| Error::from_anyhow(2, error))?;
    if let Some(protocol) = args.protocol {
        if args.programmer.is_some() != (protocol == Protocol::AvrProgrammer) {
            return Err(Error::new(
                2,
                "--programmer and --protocol avr-programmer must agree",
            ));
        }
        if args.probe.is_some() && !matches!(protocol, Protocol::Swd | Protocol::Jtag) {
            return Err(Error::new(2, "--probe requires swd or jtag"));
        }
    }
    let cancel = interruptible()?;
    let result = (|| {
        let target = if args.programmer.is_some() {
            Device::explicit_port(args.selector.port.as_deref().expect("clap requires port"))
        } else {
            let snapshot = devices::scan()?;
            if let Some(probe) = args.probe {
                devices::by_id(&snapshot, &format!("probe:{probe}"))?.clone()
            } else {
                manual_selection(&args.selector, &snapshot)?.expect("checked selector")
            }
        };
        flash::mcu_info::inspect(
            target,
            board,
            args.protocol,
            args.programmer.as_deref(),
            args.allow_reset,
            &cancel,
            |progress| eprintln!("{}", progress.message),
        )
    })()
    .map_err(|error| Error::from_anyhow(if cancel.requested() { 130 } else { 3 }, error))?;
    let text = result.text();
    Ok(Output::new(result, text))
}

pub(crate) fn relevant(device: &Device) -> bool {
    device.id.starts_with("probe:")
        || device.pico_reset_interface.is_some()
        || device.boot_protocol.is_some()
        || !device.ports.is_empty()
        || !device.board_candidates.is_empty()
}

fn device_json(device: &Device, aliases: &aliases::Aliases) -> Value {
    let mut device_json = json!(device);
    device_json["identification"] = json!({"profile_evidence":if device.board_candidates.len()==1 {"usb-profile-match"} else if device.board_candidates.is_empty() {"connection-only"} else {"ambiguous"},"chip_identity":"not_probed","hardware_validation":"unconfirmed"});
    device_json["capabilities"] = json!(crate::detection::capabilities(device));
    device_json["operations"] = json!(crate::detection::operations(device));
    device_json["port_owners"] = json!(crate::access::owners(device));
    device_json["aliases"] = json!(
        aliases
            .labels(device)
            .map(|(name, binding)| json!({"name": name, "binding": binding}))
            .collect::<Vec<_>>()
    );
    device_json
}

fn describe(device: &Device, aliases: &aliases::Aliases) -> String {
    let aliases = aliases
        .labels(device)
        .map(|(name, kind)| {
            if kind == "device" {
                name.to_owned()
            } else {
                format!("{name} ({kind})")
            }
        })
        .collect::<Vec<_>>()
        .join(", ");
    let ports = device
        .ports
        .iter()
        .chain(device.volume.iter())
        .map(|port| port.to_string_lossy())
        .collect::<Vec<_>>()
        .join(", ");
    let label = if aliases.is_empty() {
        device.name.clone()
    } else {
        format!("{aliases} · {}", device.name)
    };
    format!(
        "{}  {}{}{}",
        device.id,
        label,
        if ports.is_empty() { "" } else { "  " },
        ports
    )
}

fn identify(cancel: &Cancel) -> Result<Device, Error> {
    let scan = || devices::scan().map_err(|error| Error::from_anyhow(3, error));
    let mut watcher = devices::Hotplug::start();
    let mut round = Round::new(&scan()?, BTreeSet::new(), Instant::now());
    eprintln!("Unplug the board, then reconnect it to the same USB port.");
    loop {
        if cancel.requested() {
            return Err(Error::new(130, "Identification cancelled."));
        }
        thread::sleep(devices::POLL_INTERVAL);
        let snapshot = scan()?;
        let now = Instant::now();
        round.note_removals(&watcher.removals(), now);
        match round.observe(&snapshot, now) {
            Identification::Pending => {}
            Identification::Selected(device) => return Ok(device.clone()),
            Identification::Repeat(candidates) => {
                if candidates.is_empty() {
                    eprintln!(
                        "The rounds do not agree. Unplug and reconnect only the intended board, or pass --device to flash."
                    );
                } else {
                    eprintln!(
                        "Several devices changed. Candidates: {}. Unplug and reconnect only the intended board.",
                        candidates.iter().cloned().collect::<Vec<_>>().join(", ")
                    );
                }
                round = Round::new(&snapshot, candidates, Instant::now());
            }
            Identification::TimedOut => {
                return Err(Error::new(
                    3,
                    "Identification timed out. Run afk detect to choose a device explicitly.",
                ));
            }
        }
    }
}

fn list_boards(id: Option<&str>) -> Result<Output> {
    let Some(id) = id else {
        let text = boards::all()
            .iter()
            .map(|board| {
                format!(
                    "{:<28} {:<12} {}",
                    board.id,
                    board.protocol.name(),
                    board.name
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        let entries: Vec<_> = boards::all().iter().map(board_json).collect();
        return Ok(Output::new(json!({"boards": entries}), text));
    };
    let board = boards::get(id)?;
    let offset = board.offset.map_or_else(
        || "From image or explicit address".into(),
        |address| format!("0x{address:08x}"),
    );
    let text = format!(
        "{}\nMCU: {}\nProtocol: {}\nDefault address: {offset}\nWritable range: 0x{:08x}–0x{:08x} (exclusive)\nBootloader: {}\nReference: {}",
        board.name,
        board.mcu,
        board.protocol.name(),
        board.flash_start,
        board.flash_end,
        board.instructions,
        board.reference
    );
    Ok(Output::new(board_json(board), text))
}

fn board_json(board: &Board) -> Value {
    json!({
        "id": board.id, "name": board.name, "mcu": board.mcu, "protocol": board.protocol, "baud": board.baud,
        "offset": board.offset, "flash_start": board.flash_start, "flash_end": board.flash_end,
        "controller": board.controller(), "default_protocol": crate::detection::transport(board, None, None), "protocols": ([board.protocol].into_iter().chain(board.protocols.iter().copied()).collect::<Vec<_>>()), "hardware_validation": "unconfirmed", "chip_erase": board.chip_erase, "erase_application": crate::flash::erase_supported(board, crate::detection::transport(board, None, None), flash::EraseMode::Application).is_ok(), "instructions": board.instructions, "reference": board.reference
    })
}

fn manual_selection(selector: &Selector, devices: &[Device]) -> Result<Option<Device>> {
    if let Some(id) = &selector.device {
        return Ok(Some(devices::by_id(devices, id)?.clone()));
    }
    if let Some(alias) = &selector.alias {
        return Ok(Some(aliases::load()?.resolve_endpoint(alias, devices)?));
    }
    let Some(port) = &selector.port else {
        return Ok(None);
    };
    let matches: Vec<_> = devices
        .iter()
        .filter(|device| device.matches_port(port))
        .collect();
    match matches.as_slice() {
        [device] => {
            let mut selected = (*device).clone();
            selected.ports.retain(|candidate| {
                Device {
                    ports: vec![candidate.clone()],
                    ..Device::default()
                }
                .matches_port(port)
            });
            Ok(Some(selected))
        }
        [] => {
            if cfg!(unix) {
                ensure!(
                    port.exists(),
                    "Serial port {} is unavailable.",
                    port.display()
                );
            }
            Ok(Some(Device::explicit_port(port)))
        }
        _ => bail!("Port {} matches multiple devices.", port.display()),
    }
}

fn operation_target(
    selector: &Selector,
    devices: &[Device],
    require_board: bool,
) -> Result<Device> {
    if let Some(device) = manual_selection(selector, devices)? {
        return Ok(device);
    }
    let candidates: Vec<_> = devices
        .iter()
        .filter(|d| {
            relevant(d)
                && if require_board {
                    crate::detection::board(d).is_some()
                } else {
                    !d.ports.is_empty()
                }
        })
        .collect();
    match candidates.as_slice() {
        [device] if devices.iter().filter(|d| relevant(d)).count() == 1 => Ok((*device).clone()),
        _ => bail!("Several or no suitable devices detected. Select --device, --port, or --alias."),
    }
}

fn choose_target(
    args: &FlashArgs,
    devices: &[Device],
    board: Option<&'static Board>,
) -> Result<(&'static Board, Option<Device>)> {
    let selected = manual_selection(&args.selector, devices)?;
    if let Some(device) = selected {
        let board = match board {
            Some(board) => board,
            None => {
                let [id] = device.board_candidates.as_slice() else {
                    bail!(
                        "Select the exact board profile with --board. Run afk boards for profiles."
                    );
                };
                boards::get(id)?
            }
        };
        return Ok((board, Some(device)));
    }
    if let Some(board) = board {
        let protocol = crate::detection::transport(board, None, args.protocol);
        let boot = matches!(
            protocol,
            Protocol::Stm32Dfu | Protocol::Uf2 | Protocol::Picoboot
        );
        let matches: Vec<_> = devices
            .iter()
            .filter(|device| {
                let protocol = crate::detection::transport(board, Some(device), args.protocol);
                device.compatible_protocol(board, protocol)
                    && (!matches!(
                        protocol,
                        Protocol::Stm32Dfu | Protocol::Uf2 | Protocol::Picoboot
                    ) || device.boot_ready(protocol)
                        || device.can_restart_into_uf2(board))
            })
            .collect();
        return match matches.as_slice() {
            [device] => Ok((board, Some((*device).clone()))),
            [] if boot && args.wait_for_bootloader.is_some() => Ok((board, None)),
            [] => bail!("No matching target is available. {}", board.instructions),
            _ => bail!(
                "Several targets match {}. Pass --device, --port, or --alias.",
                board.name
            ),
        };
    }

    let matches: Vec<_> = devices
        .iter()
        .filter(|device| {
            device.board_candidates.len() == 1
                && boards::get(&device.board_candidates[0]).is_ok_and(|board| {
                    let protocol = crate::detection::transport(board, Some(device), args.protocol);
                    device.compatible_protocol(board, protocol)
                })
        })
        .collect();
    match matches.as_slice() {
        [device]
            if devices
                .iter()
                .filter(|candidate| relevant(candidate))
                .count()
                == 1 =>
        {
            Ok((
                boards::get(&device.board_candidates[0])?,
                Some((*device).clone()),
            ))
        }
        _ => bail!(
            "Select an unambiguous target and board with --device, --port, or --alias and --board. Run afk detect to list targets."
        ),
    }
}

fn erase_command(args: EraseArgs) -> Result<Output, Error> {
    let invalid = |e| Error::from_anyhow(2, e);
    if !args.dry_run && !args.yes {
        return Err(Error::new(2, "Erase requires explicit confirmation: --yes"));
    }
    let board = args
        .board
        .as_deref()
        .map(boards::get)
        .transpose()
        .map_err(invalid)?;
    let settings = Settings {
        protocol: args
            .protocol
            .or_else(|| args.probe.as_ref().map(|_| Protocol::Swd)),
        programmer: args.programmer.clone(),
        probe: args.probe.clone(),
        baud: args.baud,
        confirmed_erase: args.yes,
        allow_inactive_firmware: args.allow_inactive_firmware,
        allow_klipper_takeover: args.allow_klipper_takeover,
        wait: args.wait_for_bootloader.map(Duration::from_secs),
        ..Settings::default()
    };
    if let Some(board) = board
        && (settings.protocol.is_some() || args.dry_run)
    {
        flash::ErasePrepared::new(board, None, settings.clone(), args.mode).map_err(invalid)?;
    }
    if args.dry_run {
        let board = board
            .ok_or_else(|| Error::new(2, "--dry-run requires --board; no hardware is opened"))?;
        let check = flash::ErasePrepared::new(board, None, settings, args.mode)
            .and_then(|p| p.check())
            .map_err(invalid)?;
        let text =
            serde_json::to_string_pretty(&check).map_err(|e| Error::new(1, e.to_string()))?;
        return Ok(Output::new(check, text));
    }
    let protocol = args
        .protocol
        .or_else(|| args.probe.as_ref().map(|_| Protocol::Swd))
        .or_else(|| board.map(|b| crate::detection::transport(b, None, None)));
    let (board, target) = if matches!(protocol, Some(Protocol::Swd | Protocol::Jtag)) {
        let selected = if args.selector.device.is_some()
            || args.selector.port.is_some()
            || args.selector.alias.is_some()
        {
            manual_selection(
                &args.selector,
                &devices::scan().map_err(|e| Error::from_anyhow(3, e))?,
            )
            .map_err(invalid)?
        } else {
            None
        };
        (
            board.ok_or_else(|| Error::new(2, "Probe erase requires --board"))?,
            selected,
        )
    } else if protocol == Some(Protocol::AvrProgrammer) {
        (
            board.ok_or_else(|| Error::new(2, "Programmer erase requires --board"))?,
            Some(Device::explicit_port(
                args.selector
                    .port
                    .as_deref()
                    .ok_or_else(|| Error::new(2, "Programmer erase requires --port"))?,
            )),
        )
    } else {
        let adapter = FlashArgs {
            firmware: None,
            segment: Vec::new(),
            selector: args.selector,
            board: args.board,
            protocol: args.protocol,
            programmer: args.programmer,
            probe: args.probe,
            dry_run: false,
            report: None,
            baud: args.baud,
            offset: None,
            erase: Erase::Page,
            yes: args.yes,
            allow_unverified: false,
            allow_klipper_takeover: args.allow_klipper_takeover,
            wait_for_bootloader: args.wait_for_bootloader,
        };
        choose_target(
            &adapter,
            &devices::scan().map_err(|e| Error::from_anyhow(3, e))?,
            board,
        )
        .map_err(|e| Error::from_anyhow(3, e))?
    };
    let plan = flash::ErasePrepared::new(board, target, settings, args.mode).map_err(invalid)?;
    let check = plan.check().map_err(invalid)?;
    let report_file = args
        .report
        .as_ref()
        .map(|path| -> Result<_> {
            ensure!(!path.exists(), "Report path already exists");
            let parent = path
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or(std::path::Path::new("."));
            Ok(tempfile::NamedTempFile::new_in(parent)?)
        })
        .transpose()
        .map_err(invalid)?;
    let mut last = String::new();
    let outcome = flash::execute_erase(plan, &interruptible()?, |p| {
        if p.message != last {
            eprintln!("{}", p.message);
            last = p.message;
        }
    });
    let document = match &outcome {
        Ok(report) => json!({"schema_version": 2, "status": "ok", "result": report}),
        Err(error) => {
            json!({"schema_version": 2, "status": "error", "preflight": check, "error": error})
        }
    };
    if let (Some(mut file), Some(path)) = (report_file, args.report) {
        let export = (|| -> Result<()> {
            serde_json::to_writer_pretty(file.as_file_mut(), &document)?;
            file.as_file().sync_all()?;
            file.persist_noclobber(path)?;
            Ok(())
        })();
        if let Err(error) = export {
            return Err(Error {
                code: 1,
                message: format!(
                    "Erase outcome recorded in details; report export failed: {error:#}"
                ),
                details: Some(document),
            });
        }
    }
    let report = outcome.map_err(|error| Error {
        code: match error.kind {
            FailureKind::Cancelled => 130,
            FailureKind::Target => 3,
            FailureKind::Flash => 1,
        },
        message: error.message.clone(),
        details: Some(json!(error)),
    })?;
    let result_label = if report.inactive_image_sha256.is_some() {
        "Deactivation firmware installed and verified. Keep loads disconnected until tested:"
    } else {
        "Erased and verified:"
    };
    let text = format!(
        "{result_label} {} ({} bytes verified). {}.",
        board.name, report.evidence.bytes_verified, report.bootloader
    );
    Ok(Output::new(report, text))
}

fn flash_command(args: FlashArgs) -> Result<Output, Error> {
    let board = args
        .board
        .as_deref()
        .map(boards::get)
        .transpose()
        .map_err(|error| Error::from_anyhow(2, error))?;
    let settings = Settings {
        protocol: args
            .protocol
            .or_else(|| args.probe.as_ref().map(|_| Protocol::Swd)),
        programmer: args.programmer.clone(),
        probe: args.probe.clone(),
        baud: args.baud,
        erase: args.erase,
        confirmed_erase: args.yes,
        allow_unverified: args.allow_unverified,
        allow_inactive_firmware: false,
        allow_klipper_takeover: args.allow_klipper_takeover,
        wait: args.wait_for_bootloader.map(Duration::from_secs),
    };
    if let Some(board) = board {
        settings
            .validate(board)
            .map_err(|error| Error::from_anyhow(2, error))?;
    }
    let source = if let Some(path) = args.firmware.clone() {
        Source::File {
            path,
            offset: args.offset,
        }
    } else {
        Source::Segments(args.segment.clone())
    };
    if args.dry_run {
        let board = board.ok_or_else(|| {
            Error::new(
                2,
                "--dry-run requires --board so no hardware scan is needed",
            )
        })?;
        let plan =
            Prepared::new(board, None, settings, &source).map_err(|e| Error::from_anyhow(2, e))?;
        let check = flash::FlashCheck::new(&plan).map_err(|e| Error::from_anyhow(2, e))?;
        let text =
            serde_json::to_string_pretty(&check).map_err(|e| Error::new(1, e.to_string()))?;
        return Ok(Output::new(check, text));
    }
    let protocol = args
        .protocol
        .or_else(|| args.probe.as_ref().map(|_| Protocol::Swd))
        .or_else(|| board.map(|b| crate::detection::transport(b, None, None)));
    let (board, device) = if matches!(protocol, Some(Protocol::Swd | Protocol::Jtag)) {
        let selected = if args.selector.device.is_some()
            || args.selector.alias.is_some()
            || args.selector.port.is_some()
        {
            let snapshot = devices::scan().map_err(|e| Error::from_anyhow(3, e))?;
            manual_selection(&args.selector, &snapshot).map_err(|e| Error::from_anyhow(3, e))?
        } else {
            None
        };
        (
            board.ok_or_else(|| Error::new(2, "Probe flashing requires --board"))?,
            selected,
        )
    } else if protocol == Some(Protocol::AvrProgrammer) {
        let board = board.ok_or_else(|| Error::new(2, "External programming requires --board"))?;
        let port = args.selector.port.as_ref().ok_or_else(|| {
            Error::new(
                2,
                "External programming requires --port (serial port or usb[:serial])",
            )
        })?;
        (board, Some(Device::explicit_port(port)))
    } else {
        let devices = devices::scan().map_err(|e| Error::from_anyhow(3, e))?;
        choose_target(&args, &devices, board).map_err(|e| Error::from_anyhow(3, e))?
    };
    let plan =
        Prepared::new(board, device, settings, &source).map_err(|e| Error::from_anyhow(2, e))?;
    let report_file = args
        .report
        .as_ref()
        .map(|path| -> Result<_> {
            ensure!(!path.exists(), "Report path already exists");
            let parent = path
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or(std::path::Path::new("."));
            Ok(tempfile::NamedTempFile::new_in(parent)?)
        })
        .transpose()
        .map_err(|e| Error::from_anyhow(2, e))?;
    let cancel = interruptible()?;
    let mut last_message = String::new();
    let preflight = flash::FlashCheck::new(&plan).map_err(|e| Error::from_anyhow(2, e))?;
    let outcome = flash::execute(plan, &cancel, |progress| {
        if progress.message != last_message {
            eprintln!("{}", progress.message);
            last_message = progress.message;
        }
    });
    let document = match &outcome {
        Ok(report) => json!({"schema_version":2,"status":"ok","result":report}),
        Err(error) => {
            json!({"schema_version":2,"status":"error","preflight":preflight,"error":error})
        }
    };
    if let (Some(mut file), Some(path)) = (report_file, args.report) {
        let export = (|| -> Result<()> {
            serde_json::to_writer_pretty(file.as_file_mut(), &document)?;
            file.as_file().sync_all()?;
            file.persist_noclobber(path)?;
            Ok(())
        })();
        if let Err(error) = export {
            let (code, message) = match &outcome {
                Ok(report) => (
                    1,
                    format!(
                        "Upload completed ({:?}); report export failed: {error:#}",
                        report.verification
                    ),
                ),
                Err(failure) => (
                    match failure.kind {
                        FailureKind::Flash => 1,
                        FailureKind::Target => 3,
                        FailureKind::Cancelled => 130,
                    },
                    format!("{} Report export also failed: {error:#}", failure.message),
                ),
            };
            return Err(Error {
                code,
                message,
                details: Some(document),
            });
        }
    }
    let report = outcome.map_err(|error| {
        let code = match error.kind {
            FailureKind::Flash => 1,
            FailureKind::Target => 3,
            FailureKind::Cancelled => 130,
        };
        Error {
            code,
            message: error.message.clone(),
            details: Some(json!(error)),
        }
    })?;
    let status = match report.verification {
        Verification::Verified => "Uploaded and verified",
        Verification::Unverified => "Uploaded, unverified",
    };
    let text = format!(
        "{status}: {} → {} ({} bytes)",
        report.firmware, board.name, report.bytes_written
    );
    Ok(Output::new(report, text))
}

fn alias_command(command: AliasCommand) -> Result<Output> {
    match command {
        AliasCommand::List => {
            let aliases = aliases::load()?;
            let mut text = aliases
                .aliases
                .iter()
                .map(|(name, binding)| format!("{name}  ({})", binding.kind()))
                .collect::<Vec<_>>()
                .join("\n");
            if text.is_empty() {
                text = "No device aliases saved.".into();
            }
            Ok(Output::new(aliases, text))
        }
        AliasCommand::Set { name, device } => {
            let devices = devices::scan()?;
            let device = devices::by_id(&devices, &device)?;
            aliases::set(&name, device, &devices)?;
            let binding = aliases::load()?
                .aliases
                .remove(&name)
                .ok_or_else(|| anyhow!("Saved alias is unavailable."))?;
            Ok(Output::new(
                json!({"name": name, "binding": binding}),
                format!("Saved {name} ({}).", binding.kind()),
            ))
        }
        AliasCommand::Rename { old, new } => {
            aliases::rename(&old, &new)?;
            Ok(Output::new(
                json!({"name": new}),
                format!("Renamed {old} to {new}."),
            ))
        }
        AliasCommand::Remove { name } => {
            aliases::remove(&name)?;
            Ok(Output::new(
                json!({"name": name}),
                format!("Removed {name}."),
            ))
        }
        AliasCommand::ExportUdev { name } => {
            let rule = aliases::load()?.udev_rule(&name, &devices::scan()?)?;
            Ok(Output::new(json!({"rule": rule}), rule))
        }
    }
}

fn monitor_command(args: MonitorArgs) -> Result<()> {
    use crate::monitor::{Event, Monitor, Options};
    let devices = devices::scan()?;
    let target = match manual_selection(&args.selector, &devices)? {
        Some(target) => target,
        None => {
            let targets: Vec<_> = devices
                .iter()
                .filter(|d| d.ports.len() == 1 && d.boot_protocol.is_none())
                .collect();
            let [target] = targets.as_slice() else {
                bail!("Select a serial target using --device, --port, or --alias");
            };
            (*target).clone()
        }
    };
    let cancel = interruptible().map_err(|e| anyhow!(e.message))?;
    let monitor = Monitor::start(
        target,
        Options {
            baud: args.baud,
            data_bits: args.data_bits,
            stop_bits: args.stop_bits,
            parity: args.parity,
            line_ending: args.line_ending,
            hex: args.hex,
            timestamps: args.timestamps,
            dtr: args.dtr,
            rts: args.rts,
            allow_klipper_takeover: args.allow_klipper_takeover,
            log: args.log,
        },
    )?;
    let (tx, rx) = std::sync::mpsc::sync_channel(32);
    thread::spawn(move || {
        let stdin = io::stdin();
        loop {
            let mut line = String::new();
            if stdin.read_line(&mut line).unwrap_or(0) == 0 {
                break;
            }
            if tx
                .send(line.trim_end_matches(['\r', '\n']).to_owned())
                .is_err()
            {
                break;
            }
        }
    });
    while !cancel.requested() {
        while let Ok(line) = rx.try_recv() {
            monitor.send(&line)?;
        }
        match monitor.events.recv_timeout(Duration::from_millis(50)) {
            Ok(Event::Data(text)) => {
                print!("{text}");
                io::stdout().flush()?;
            }
            Ok(Event::Status(text)) => eprintln!("{text}"),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
        }
    }
    Ok(())
}
