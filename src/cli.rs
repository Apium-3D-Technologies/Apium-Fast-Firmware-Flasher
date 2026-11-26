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
        #[arg(long)]
        identify: bool,
    },
    /// List board profiles or show flash details for one profile.
    Boards { id: Option<String> },
    /// Upload local firmware to one target.
    #[command(
        after_long_help = "Examples\n  afk flash sketch.hex --board arduino-uno-r3 --port COM4\n  afk flash firmware.bin --board btt-octopus-v1.1-f446 --wait-for-bootloader 30\n  afk flash --board esp32 --alias controller --segment 0x1000=bootloader.bin --segment 0x10000=app.bin\n  afk flash blink.uf2 --allow-unverified\n\nSee afk guide offsets, afk guide architectures, and afk guide permissions."
    )]
    Flash(FlashArgs),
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
    /// Wait for bootloader mode, in seconds, after automatic or manual entry.
    #[arg(long, value_name = "SECONDS", value_parser = clap::value_parser!(u64).range(1..=600))]
    wait_for_bootloader: Option<u64>,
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
    Offsets,
    Architectures,
    Permissions,
}

impl Topic {
    fn content(self) -> &'static str {
        match self {
            Self::Offsets => include_str!("../doc/offsets.md"),
            Self::Architectures => include_str!("../doc/architectures.md"),
            Self::Permissions => include_str!("../doc/permissions.md"),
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
}

impl Error {
    fn new(code: u8, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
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
    match dispatch(command) {
        Ok(output) => {
            let result = if cli.json {
                write_json(&json!({"schema_version": 1, "status": "ok", "result": output.data}))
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

fn send_error(json: bool, error: Error) -> u8 {
    if json {
        let _ = write_json(&json!({
            "schema_version": 1,
            "status": "error",
            "error": { "exit_code": error.code, "message": error.message }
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
        Command::Detect { identify: false } => {
            let devices = devices::scan().map_err(|error| Error::from_anyhow(3, error))?;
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
            Ok(Output::new(
                json!({"devices": entries}),
                if text.is_empty() {
                    "No firmware targets detected.".into()
                } else {
                    text
                },
            ))
        }
        Command::Detect { identify: true } => {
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

pub(crate) fn relevant(device: &Device) -> bool {
    device.boot_protocol.is_some()
        || !device.ports.is_empty()
        || !device.board_candidates.is_empty()
}

fn device_json(device: &Device, aliases: &aliases::Aliases) -> Value {
    let mut device_json = json!(device);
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
        "chip_erase": board.chip_erase, "instructions": board.instructions, "reference": board.reference
    })
}

fn manual_selection(selector: &Selector, devices: &[Device]) -> Result<Option<Device>> {
    if let Some(id) = &selector.device {
        return Ok(Some(devices::by_id(devices, id)?.clone()));
    }
    if let Some(alias) = &selector.alias {
        return Ok(Some(aliases::load()?.resolve(alias, devices)?.clone()));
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
        let boot = matches!(board.protocol, Protocol::Stm32Dfu | Protocol::Uf2);
        let matches: Vec<_> = devices
            .iter()
            .filter(|device| {
                device.compatible(board)
                    && (!boot
                        || device.boot_ready(board.protocol)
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
                && (device.ports.len() == 1 || device.volume.is_some())
                && args.protocol.is_none_or(|protocol| {
                    boards::get(&device.board_candidates[0])
                        .is_ok_and(|board| board.protocol == protocol)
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

fn flash_command(args: FlashArgs) -> Result<Output, Error> {
    let board = args
        .board
        .as_deref()
        .map(boards::get)
        .transpose()
        .map_err(|error| Error::from_anyhow(2, error))?;
    let settings = Settings {
        protocol: args.protocol,
        baud: args.baud,
        erase: args.erase,
        confirmed_erase: args.yes,
        allow_unverified: args.allow_unverified,
        wait: args.wait_for_bootloader.map(Duration::from_secs),
    };
    if let Some(board) = board {
        settings
            .validate(board)
            .map_err(|error| Error::from_anyhow(2, error))?;
    }
    let devices = devices::scan().map_err(|error| Error::from_anyhow(3, error))?;
    let (board, device) =
        choose_target(&args, &devices, board).map_err(|error| Error::from_anyhow(3, error))?;
    let source = if let Some(path) = args.firmware {
        Source::File {
            path,
            offset: args.offset,
        }
    } else {
        Source::Segments(args.segment)
    };
    let plan = Prepared::new(board, device, settings, &source)
        .map_err(|error| Error::from_anyhow(2, error))?;
    let cancel = interruptible()?;
    let mut last_message = String::new();
    let report = flash::execute(plan, &cancel, |progress| {
        if progress.message != last_message {
            eprintln!("{}", progress.message);
            last_message = progress.message;
        }
    })
    .map_err(|error| {
        let code = match error.kind {
            FailureKind::Flash => 1,
            FailureKind::Target => 3,
            FailureKind::Cancelled => 130,
        };
        Error::new(code, error.message)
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
