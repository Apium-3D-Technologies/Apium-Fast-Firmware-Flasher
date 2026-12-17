use std::{
    ffi::OsString,
    io::{self, IsTerminal, Write},
    path::{Path, PathBuf},
    thread,
    time::Duration,
};

use anyhow::{Result, anyhow, bail, ensure};
use clap::{Args, Parser, Subcommand, error::ErrorKind};
use serde::Serialize;
use serde_json::{Value, json};

use crate::{
    DESCRIPTION, NAME, VERSION, aliases,
    boards::{self, Board, Protocol},
    detection::Operation,
    devices::{self, Device},
    firmware::Source,
    flash::{self, Cancel, Erase, FailureKind, Prepared, Settings, Verification},
};

mod detect;
mod device_path;
pub(crate) mod due;
mod info_target;
mod katapult;
pub(crate) mod progress;
pub(crate) mod prompt;
pub(crate) mod reports;
mod resolve;
mod terminal;
#[cfg(windows)]
mod wsl_bridge;

use terminal::JsonFormat;

const UNATTENDED_TIMEOUT: Duration = Duration::from_secs(30);

const INFO_BEHAVIOR: &str = "\
Use an exact board ID, device ID, saved alias, or native device path. \
Matching ignores case when the result is unique. A unique path suffix can omit leading \
directories. Supply --board or --protocol if a generic serial adapter does not identify \
the controller.\n\n\
By default, FFF may reset the device or leave it in its bootloader. \
Use --no-reset to require an already active bootloader such as SAM-BA or STM32 DFU \
connection.\n\n\
With --auto, FFF accepts a sufficiently close match with a clear lead. \
Omit the target with --auto to select the only readable device. \
If the choice is ambiguous, run fff list and use the exact device ID or port.";

const FLASH_USAGE: &str = "\
fff flash [OPTIONS] <TARGET> <FIRMWARE>\n       \
fff flash [OPTIONS] <FIRMWARE>\n       \
fff flash [OPTIONS] [TARGET] --segment <ADDRESS=FILE>...";

const CONCISE_ALIASES: [&str; 2] = ["c", "compact"];

#[derive(Parser)]
#[command(name = NAME, bin_name = NAME, version = VERSION, about = DESCRIPTION, max_term_width = 100)]
#[command(
    styles = terminal::HELP,
    long_about = terminal::intro(),
    before_help = terminal::overview(),
    help_template = terminal::root_help_template()
)]
pub struct Cli {
    /// Write compact JSON. Use --json=pretty (alias --json-pretty) for indentation.
    #[arg(long, global = true, value_enum, num_args = 0..=1, require_equals = true,
          default_missing_value = "compact", value_name = "STYLE", hide_possible_values = true)]
    json: Option<JsonFormat>,
    #[arg(long, global = true, hide = true)]
    json_pretty: bool,
    /// Print brief text without progress.
    #[arg(long, visible_aliases = CONCISE_ALIASES, global = true)]
    concise: bool,
    /// Accept confirmations without prompting.
    #[arg(long = "nqa", visible_aliases = ["no-questions-asked", "force"], global = true)]
    no_questions_asked: bool,
    /// Terminate processes holding the selected serial port without asking.
    #[arg(long, visible_alias = "kp", global = true)]
    kill_process: bool,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// List all currently connected firmware targets and exit.
    ///
    /// Show device IDs, native ports or mounted drives, and any access problems.
    /// Use fff detect to identify one board by plugging it in.
    #[command(
        display_order = 10,
        after_long_help = "Examples\n  fff list\n  fff list --verbose\n  fff list --json"
    )]
    List {
        /// Include owner processes, board profiles, and Linux TTY paths in the device table.
        #[arg(long, visible_alias = "v")]
        verbose: bool,
        #[command(flatten)]
        can: CanArgs,
    },
    #[cfg(windows)]
    #[command(flatten)]
    Windows(WindowsCommand),
    /// Read the progress or result of an existing remote Katapult job.
    #[command(display_order = 33)]
    CanStatus {
        /// Job ID printed when a remote connection is interrupted.
        id: String,
        /// OpenSSH host alias or user@hostname for the printer host.
        #[arg(long)]
        host: String,
    },
    /// Restore a saved boot region to the original board in STM32 ROM DFU.
    #[command(display_order = 34)]
    CanRestore {
        /// Boot-region backup BIN produced by FFF, with its adjacent JSON manifest.
        backup: PathBuf,
        /// Exact STM32 ROM DFU device ID when several are connected.
        #[arg(long)]
        device: Option<String>,
        /// Confirm overwriting the boot region and that Klipper is stopped.
        #[arg(long)]
        yes: bool,
    },
    /// Wait for the next board you plug in, print its device details, and exit.
    ///
    /// Start this command, then plug in a board. If it is already connected, unplug it
    /// and reconnect it. Other boards can stay connected. Press Ctrl+C to stop waiting.
    /// Use fff list for an immediate snapshot of connected boards.
    ///
    /// With --active, probe an explicitly selected target immediately. Opening its
    /// programming connection can interrupt the running application.
    #[command(
        display_order = 11,
        after_long_help = terminal::examples(&["fff detect", "fff detect --raw-output --timeout 10000", "fff detect --json", "fff detect --active COM4 --board arduino-uno-r3 --allow-reset"])
    )]
    Detect {
        /// Print only the unique serial port, drive path for a drive-only board, or FFF device ID.
        /// Wait silently; a failed detection returns an exit code with no output.
        #[arg(long, conflicts_with = "active")]
        raw_output: bool,
        /// Maximum time in milliseconds to confirm a new board, including enumeration.
        /// Exit 124 on timeout. Zero expires immediately. Defaults to 30000 with --nqa.
        #[arg(long, value_name = "MS", conflicts_with = "active")]
        timeout: Option<u64>,
        /// Explicitly request passive plug-in detection (the default).
        #[arg(long, hide = true, conflicts_with = "active")]
        identify: bool,
        /// Port, device ID or alias to probe with --active.
        #[arg(value_name = "TARGET", requires = "active", conflicts_with_all = ["device", "port", "alias"])]
        target: Option<String>,
        /// Identify the selected target through its programming connection.
        #[arg(long)]
        active: bool,
        #[command(flatten)]
        selector: Selector,
        /// Board profile to use for active identification.
        #[arg(long, requires = "active")]
        board: Option<String>,
        /// Programming transport to use for active identification.
        #[arg(hide_short_help = true, long, value_enum, requires = "active")]
        protocol: Option<Protocol>,
        /// Permit resets or interruptions caused by opening a serial port or probe.
        #[arg(long, requires = "active")]
        allow_reset: bool,
        /// AVRDUDE programmer ID for a read-only AVR signature probe.
        #[arg(hide_short_help = true, long, requires_all = ["active", "port"])]
        programmer: Option<String>,
    },
    /// Read MCU information by board profile, device ID, alias and native path.
    #[command(
        display_order = 12,
        long_about = INFO_BEHAVIOR,
        after_long_help = "Examples\n  fff info --mc Due\n  fff info --mc Due --isp-test --port COM39\n  fff info ARDUINO-UNO-R3\n  fff info com4 --board esp8266\n  fff info serial/by-id/usb-Arduino_Uno-if00\n  fff info usbmodem1101\n  fff info arudino-uno-r3 --auto\n  fff info --auto --no-reset\n  fff info pico --no-reset"
    )]
    Info(InfoArgs),
    /// Find a board by name or MCU, or show details for a profile.
    #[command(
        display_order = 21,
        after_long_help = "Examples\n  fff boards\n  fff boards --search rp2040\n  fff boards --search \"stm32 dfu\"\n  fff boards arduino-uno-r3"
    )]
    Boards {
        /// Profile ID from fff boards. Omit it to list all profiles.
        id: Option<String>,
        /// Match all words in the profile ID, name, MCU or supported protocols.
        #[arg(short, long, conflicts_with = "id", value_name = "WORDS")]
        search: Option<String>,
    },
    /// Flash a firmware file to a connected board.
    ///
    /// FFF uses local firmware and drivers. For missing drivers, see fff guide permissions.
    /// Use fff flash due <FIRMWARE> for either Arduino Due USB port.
    /// Start with fff flash <FIRMWARE> for a single detected board.
    /// Use --dry-run to preview writes and erases. For an offline preview,
    /// put a profile ID before the file. Find profiles with fff boards --search.
    /// With several boards, select a device ID, port or alias from fff list.
    ///
    /// ESP-IDF manifests and recognized ESP image headers can supply an
    /// offline profile. Use --segment for separate ESP files.
    /// Run fff guide offsets for help with flash addresses.
    /// Live identification may reset the board. Use --protocol to restrict it.
    ///
    /// Use --verify required to prevent fallback to a Pico BOOTSEL drive.
    /// A .fff backup supplies the board, protocol and flash offset. Use --manifest FILE
    /// to restore a raw backup with its separate JSON manifest.
    /// Pico uploads try to enter BOOTSEL over USB, then prompt for manual entry if needed.
    #[command(
        display_order = 14,
        override_usage = FLASH_USAGE,
        after_long_help = "Examples\n  fff flash COM4 sketch.hex\n  fff flash workbench firmware.bin\n  fff flash pico blink.uf2 --dry-run\n  fff flash pico blink.uf2 --verify required\n  fff flash pico blink.uf2 --protocol uf2 --verify optional\n  fff flash btt-octopus-v1.1-f446 firmware.bin --wait-for-bootloader 30\n  fff flash esp32 --segment 0x1000=boot.bin --segment 0x10000=app.bin"
    )]
    Flash(Box<FlashArgs>),
    /// Erase firmware from a controller.
    ///
    /// Defaults to application erase, or full erase for reviewed profiles with
    /// an independent programmer, such as Nano Every. Review the range with
    /// --dry-run. Use --yes to confirm an erase from a script or with --json.
    #[command(
        display_order = 15,
        after_long_help = "Examples\n  fff erase COM34 --dry-run\n  fff erase arduino-nano-every --dry-run\n  fff erase pico --dry-run\n  fff erase esp32 --mode full --yes"
    )]
    Erase(EraseArgs),
    /// Back up firmware from a controller to a file.
    ///
    /// Choose a connection that supports firmware readback. The output path
    /// must name a new file in an existing directory. On Arduino Due, use an
    /// already active SAM-BA connection or a supported debug probe. Entering
    /// SAM-BA over normal Due USB can erase the firmware you want to read.
    #[command(
        display_order = 16,
        after_long_help = "Examples\n  fff extract pico backup.fff\n  fff extract pico backup.bin --manifest backup.json\n  fff extract arduino-due-programming backup.bin --probe VID:PID:SERIAL"
    )]
    Extract(ExtractArgs),
    /// Inspect and edit persistent USB descriptors, or open the device menu.
    #[command(
        display_order = 31,
        after_long_help = "Examples\n  fff rename\n  fff rename workbench --show\n  fff rename workbench --product 'Fan Control' --yes\n  fff rename arduino-due-native printer-main"
    )]
    Rename {
        /// USB device ID, path, board profile or alias.
        #[arg(value_name = "USB_BOARD")]
        target: Option<String>,
        /// Product name (Klipper Due shorthand omits _sam3x8e).
        #[arg(value_name = "NEW_NAME", conflicts_with = "product")]
        name: Option<String>,
        /// Read current descriptors and field permissions.
        #[arg(long, requires = "target", conflicts_with_all = ["name","manufacturer","product","serial","yes"])]
        show: bool,
        /// Compare the specified fields with the current USB descriptors without writing.
        #[arg(long, requires = "target", conflicts_with_all = ["show", "yes", "name"])]
        verify: bool,
        /// Set the USB manufacturer string.
        #[arg(long, requires = "target")]
        manufacturer: Option<String>,
        /// Set the full USB product string.
        #[arg(long, requires = "target")]
        product: Option<String>,
        /// Set the USB serial number.
        #[arg(long, requires = "target")]
        serial: Option<String>,
        /// Confirm changes.
        #[arg(long, requires = "target")]
        yes: bool,
    },
    /// Configure host drivers and device permissions.
    ///
    /// Use --check to preview setup. Only --allow-download lets setup fetch
    /// missing drivers. Driver or permission changes may require administrator approval.
    #[command(
        display_order = 0,
        after_long_help = "Examples\n  fff setup --check\n  fff setup\n  fff setup --yes --allow-download"
    )]
    Setup(crate::setup::Options),
    /// Diagnose USB, serial ports, debug probes, and embedded programmer availability.
    #[command(
        hide = true,
        after_long_help = "Examples\n  fff doctor\n  fff doctor --active --device DEVICE_ID"
    )]
    Doctor {
        /// Explicitly open the selected serial port; driver defaults may reset a board.
        #[arg(long, requires = "device")]
        active: bool,
        /// Limit diagnostics to the given FFF device ID.
        #[arg(long)]
        device: Option<String>,
    },
    /// List the platform bundle's complete AVRDUDE programmer catalog.
    #[command(display_order = 22)]
    Programmers,
    /// Open a serial monitor.
    ///
    /// Select a port, alias or profile. Use --log to save the stream. JSON output is unavailable.
    #[command(
        display_order = 17,
        after_long_help = "Examples\n  fff monitor arduino-uno-r3 --restore\n  fff monitor COM33 --baud 115200 --format 8N1"
    )]
    Monitor(MonitorArgs),
    /// Reset a connected controller.
    ///
    /// Available reset methods depend on the board and connection. Use
    /// fff list to locate the target. For a running Arduino Due, use its
    /// Programming Port.
    #[command(
        display_order = 13,
        after_long_help = "Examples\n  fff reset esp8266 --port COM33\n  fff reset arduino-uno-r3\n  fff reset workbench"
    )]
    Reset {
        /// Board profile, port, device ID or alias.
        #[arg(value_name = "TARGET")]
        target: Option<String>,
        #[command(flatten)]
        selector: Selector,
        /// Preview the selected operation without opening the programming interface.
        #[arg(long)]
        dry_run: bool,
        /// ISP programmer to assert and release the target reset line.
        #[arg(long)]
        programmer: Option<String>,
        /// Exact board profile for shared BOOTSEL IDs or custom Pico SDK firmware.
        #[arg(long)]
        board: Option<String>,
    },
    /// Enter the detected bootloader or onboard programmer without a firmware file.
    ///
    /// On Nano Every, request UPDI mode on the SAMD11 bridge. The COM port stays the same.
    /// On Arduino Due, entering the bootloader can erase the installed firmware.
    /// Confirm with --yes.
    #[command(
        display_order = 32,
        about = "Enter the detected USB bootloader without a firmware file",
        after_long_help = "Examples\n  fff bootloader pico\n  fff bootloader COM25\n  fff bootloader arduino-due-programming --yes"
    )]
    Bootloader {
        /// Board profile, port, device ID or alias.
        #[arg(value_name = "TARGET")]
        target: Option<String>,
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
    #[command(display_order = 30)]
    Alias {
        #[command(subcommand)]
        command: AliasCommand,
    },
    /// Read an offline reference topic.
    #[command(display_order = 20)]
    Guide {
        /// Reference topic to display.
        #[arg(value_enum)]
        topic: Topic,
    },
    /// Print the installed FFF version (same as --version).
    #[command(display_order = 2)]
    Version,
    /// Check for a stable FFF release and ask before installing it.
    ///
    /// Select Yes or No with the arrow keys and press Enter. Without an interactive
    /// terminal, or with --json or --concise, only check unless --nqa is set.
    #[command(display_order = 3)]
    Update {
        /// Check for an update without changing the installation.
        #[arg(long)]
        check: bool,
    },
    #[command(name = "__helper-smoke-test", hide = true)]
    HelperSmokeTest,
}

#[cfg(any(windows, feature = "maintainer"))]
#[derive(Subcommand)]
pub(crate) enum WindowsCommand {
    /// Automatically forward connected USB microcontrollers to WSL 2 from Windows.
    ///
    /// With usbipd-win 5+ installed, choose a running WSL 2 distribution if several are available.
    /// Run as Administrator to include other signed-in Windows accounts.
    /// An administrator can share new devices with usbipd bind or allow them with an
    /// AutoBind policy. The live log continues until Ctrl+C.
    #[command(display_order = 12)]
    WslBridge {
        /// Select a running WSL 2 distribution by name for unattended use.
        #[arg(long, value_name = "NAME")]
        distribution: Option<String>,
        /// Select the distribution's Windows account, such as WORKSTATION\julian.
        #[arg(long, value_name = "ACCOUNT")]
        windows_user: Option<String>,
        /// Also forward this USB vendor and product ID, such as 1209:0001. Repeat as needed.
        #[arg(long, value_name = "VID:PID", value_parser = parse_usb_id)]
        vid_pid: Vec<(u16, u16)>,
    },
}

impl Command {
    fn progress_label(&self) -> &'static str {
        match self {
            Self::List { .. } => "Scanning for devices",
            #[cfg(windows)]
            Self::Windows(WindowsCommand::WslBridge { .. }) => "Bridging USB devices",
            Self::CanStatus { .. } => "Checking remote Katapult job",
            Self::CanRestore { .. } => "Restoring original bootloader",
            Self::Detect { active: true, .. } => "Identifying device",
            Self::Detect { .. } => "Scanning for devices",
            Self::Info(_) => "Reading MCU information",
            Self::Boards { .. } => "Reading board profiles",
            Self::Flash(_) => "Preparing flash operation",
            Self::Erase(_) => "Preparing erase operation",
            Self::Extract(_) => "Preparing firmware extraction",
            Self::Rename { .. } => "Preparing device rename",
            Self::Setup(_) => "Checking host setup",
            Self::Doctor { .. } => "Checking device access",
            Self::Programmers => "Reading programmer catalog",
            Self::Monitor(_) => "Connecting serial monitor",
            Self::Reset { .. } => "Resetting device",
            Self::Bootloader { .. } => "Entering bootloader",
            Self::Alias { .. } => "Managing device aliases",
            Self::Guide { .. } => "Reading guide",
            Self::Version => "Reading version",
            Self::Update { .. } => "Checking for an FFF update",
            Self::HelperSmokeTest => "Checking embedded AVRDUDE",
        }
    }
}

#[cfg(any(windows, feature = "maintainer"))]
fn parse_usb_id(value: &str) -> Result<(u16, u16), String> {
    let hex = |part: &str| {
        (part.len() == 4 && part.bytes().all(|byte| byte.is_ascii_hexdigit()))
            .then(|| u16::from_str_radix(part, 16).ok())
            .flatten()
    };
    value
        .split_once(':')
        .and_then(|(vid, pid)| Some((hex(vid)?, hex(pid)?)))
        .ok_or_else(|| "Expected two four-digit hexadecimal IDs, such as 1209:0001".into())
}

#[derive(Args, Default)]
struct Selector {
    #[arg(skip)]
    pinned: Option<Device>,
    #[arg(skip)]
    target: Option<String>,
    /// Device ID shown by fff list or fff detect.
    #[arg(hide_short_help = true, long, conflicts_with_all = ["port", "alias"])]
    device: Option<String>,
    /// Serial port or path, such as COM4 or /dev/ttyACM0.
    #[arg(hide_short_help = true, long, conflicts_with = "alias")]
    port: Option<PathBuf>,
    /// Persistent fff device alias.
    #[arg(hide_short_help = true, long)]
    alias: Option<String>,
}

impl Selector {
    fn is_explicit(&self) -> bool {
        self.pinned.is_some()
            || self.target.is_some()
            || self.device.is_some()
            || self.port.is_some()
            || self.alias.is_some()
    }
}

fn positional_target(
    target: Option<&str>,
    selector: &mut Selector,
    board: &mut Option<String>,
) -> Result<()> {
    let Some(target) = target else { return Ok(()) };
    if due::family(target) {
        ensure!(
            board.as_deref().is_none_or(due::family),
            "Conflicting board profiles"
        );
        *board = Some("due".into());
    } else if let Some(profile) = info_target::board_by_id(target) {
        ensure!(
            board
                .as_deref()
                .is_none_or(|id| id.eq_ignore_ascii_case(&profile.id)),
            "Conflicting board profiles"
        );
        *board = Some(profile.id.clone());
    } else {
        ensure!(
            !selector.is_explicit(),
            "Use a positional device or an explicit device selector"
        );
        selector.target = Some(target.to_owned());
    }
    Ok(())
}

#[derive(Args)]
struct InfoArgs {
    /// Board profile, FFF device ID, saved alias, or native device path.
    #[arg(value_name = "TARGET", conflicts_with = "probe")]
    target: Option<String>,
    /// Allow a clear close match, or pick the only readable device if no target is given.
    #[arg(long, conflicts_with_all = ["device", "port", "alias", "probe", "programmer"])]
    auto: bool,
    #[command(flatten)]
    selector: Selector,
    /// Preview the selected operation without opening the programming interface.
    #[arg(long)]
    dry_run: bool,
    /// Debug probe selector VID:PID:SERIAL (see fff list).
    #[arg(hide_short_help = true, long, conflicts_with_all = ["device", "port", "alias", "programmer"])]
    probe: Option<String>,
    /// Board profile used to configure the connection, when needed.
    #[arg(long)]
    board: Option<String>,
    /// Override automatic selection of the programming transport.
    #[arg(hide_short_help = true, long, value_enum)]
    protocol: Option<Protocol>,
    /// AVRDUDE programmer ID. Select its exact endpoint with --port.
    #[arg(hide_short_help = true, long, requires = "port")]
    programmer: Option<String>,
    /// Skip resets, temporary RAM probes, and sessions that may interrupt the device.
    #[arg(long)]
    no_reset: bool,
    #[arg(long = "allow-reset", hide = true, conflicts_with = "no_reset")]
    _allow_reset: bool,
    #[command(flatten, next_help_heading = "Arduino Due bridge operations")]
    bridge: due::BridgeArgs,
}

#[derive(Args)]
struct EraseArgs {
    /// Board profile, native device path, FFF device ID, or saved alias.
    #[arg(value_name = "TARGET", conflicts_with = "probe")]
    target: Option<String>,
    #[command(flatten)]
    selector: Selector,
    /// Board profile when the selected device does not identify it.
    #[arg(long)]
    board: Option<String>,
    /// Require a specific erase transport.
    #[arg(hide_short_help = true, long, value_enum)]
    protocol: Option<Protocol>,
    /// AVRDUDE programmer ID. FFF reads the chip signature when the board is omitted.
    #[arg(hide_short_help = true, long)]
    programmer: Option<String>,
    /// Debug probe selector VID:PID:SERIAL (see fff list).
    #[arg(hide_short_help = true, long, conflicts_with_all = ["device", "port", "alias", "programmer"])]
    probe: Option<String>,
    /// Override the board's erase default: application, or full for reviewed independent programmers.
    #[arg(long, value_enum)]
    mode: Option<flash::EraseMode>,
    /// Confirm this erase operation (also applies to application-only erase).
    #[arg(long)]
    yes: bool,
    /// Install verified deactivation firmware in the application area.
    #[arg(hide_short_help = true, long)]
    allow_inactive_firmware: bool,
    /// Allow a temporary disconnect of the selected Linux USB port held by Klipper.
    #[arg(hide_short_help = true, long)]
    allow_klipper_takeover: bool,
    /// Preview the erase without opening hardware. Use a board profile or a connected device.
    #[arg(long)]
    dry_run: bool,
    /// Save the final JSON report to a new file.
    #[arg(long)]
    report: Option<PathBuf>,
    /// Transfer speed: auto (default) or a fixed positive baud rate.
    #[arg(long, value_name = "AUTO|RATE")]
    baud: Option<flash::BaudMode>,
    /// Wait up to this many seconds for bootloader mode.
    #[arg(long, value_name = "SECONDS", value_parser = clap::value_parser!(u64).range(1..=600))]
    wait_for_bootloader: Option<u64>,
}

#[derive(Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
enum VerifyMode {
    /// Ask when needed. Previews and --nqa allow transfers without readback.
    Auto,
    /// Reject transports without readback, including UF2 drives.
    Required,
    /// Permit transfers without readback. Still verify where supported.
    Optional,
}

impl FlashArgs {
    fn verification(&self) -> VerifyMode {
        if self.require_verify {
            VerifyMode::Required
        } else if self.allow_unverified {
            VerifyMode::Optional
        } else {
            self.verify
        }
    }
}

#[derive(Args)]
struct FlashArgs {
    /// Board profile, port, device ID or alias. With one file, omit the target for auto-selection.
    #[arg(value_name = "TARGET_OR_FIRMWARE", required_unless_present = "segment")]
    firmware: Option<PathBuf>,
    /// Local BIN, HEX, ELF, UF2, FFF backup or ESP-IDF flasher_args.json.
    #[arg(value_name = "FIRMWARE", conflicts_with = "segment")]
    image: Option<PathBuf>,
    /// Check the image and preview writes and erases.
    #[arg(long)]
    dry_run: bool,
    /// Print the serial path last after upload (Linux by-id, macOS /dev/cu.*, Windows COM).
    #[arg(long, visible_alias = "sdp", conflicts_with_all = ["dry_run", "probe", "programmer"])]
    show_device_path: bool,
    /// Save the final JSON report to a new file.
    #[arg(long)]
    report: Option<PathBuf>,
    #[command(flatten, next_help_heading = "Target")]
    selector: Selector,
    /// Board profile ID shown by fff boards.
    #[arg(long)]
    board: Option<String>,
    /// Require a specific upload protocol.
    #[arg(hide_short_help = true, long, value_enum, help_heading = "Connection")]
    protocol: Option<Protocol>,
    /// AVRDUDE programmer ID. FFF reads the chip signature when the board is omitted.
    #[arg(hide_short_help = true, long, help_heading = "Connection")]
    programmer: Option<String>,
    /// Debug probe selector VID:PID:SERIAL (see fff list).
    #[arg(hide_short_help = true, long, help_heading = "Connection", conflicts_with_all=["device","port","alias","programmer"])]
    probe: Option<String>,
    /// Transfer speed: auto (default) or a fixed positive baud rate.
    #[arg(
        hide_short_help = true,
        long,
        value_name = "AUTO|RATE",
        help_heading = "Connection"
    )]
    baud: Option<flash::BaudMode>,
    /// Wait up to this many seconds for bootloader mode.
    #[arg(hide_short_help = true, long, help_heading = "Connection", value_name = "SECONDS", value_parser = clap::value_parser!(u64).range(1..=600))]
    wait_for_bootloader: Option<u64>,
    /// ESP image segment, repeatable. Use a hexadecimal or decimal address.
    #[arg(long, help_heading = "Image layout", value_name = "ADDRESS=FILE", value_parser = parse_segment, conflicts_with = "offset")]
    segment: Vec<(u32, PathBuf)>,
    /// Absolute flash address for a raw binary.
    #[arg(hide_short_help = true, long, help_heading = "Image layout", value_name = "ADDRESS", value_parser = parse_address)]
    offset: Option<u32>,
    /// Read board, MCU, address and checksum for a raw backup.
    #[arg(
        hide_short_help = true,
        long,
        help_heading = "Image layout",
        value_name = "FILE",
        conflicts_with = "segment"
    )]
    manifest: Option<PathBuf>,
    /// Erase touched pages or sectors, or explicitly erase the entire chip.
    #[arg(long, value_enum, help_heading = "Erase and verification")]
    erase: Option<Erase>,
    /// Confirm full-chip erase.
    #[arg(long, help_heading = "Erase and verification")]
    yes: bool,
    /// Choose readback policy. Aliases are --require-verify (required) and --allow-unverified (optional).
    #[arg(long, value_enum, default_value_t = VerifyMode::Auto,
          help_heading = "Erase and verification", conflicts_with_all = ["allow_unverified", "require_verify"])]
    verify: VerifyMode,
    #[arg(long, hide = true, conflicts_with = "require_verify")]
    allow_unverified: bool,
    #[arg(long, hide = true)]
    require_verify: bool,
    /// Allow a temporary disconnect of the selected Linux USB port held by Klipper.
    #[arg(hide_short_help = true, long, help_heading = "Connection")]
    allow_klipper_takeover: bool,
    #[command(flatten, next_help_heading = "Klipper CAN and Katapult")]
    can: CanArgs,
    /// Target exactly this twelve-digit Klipper CAN UUID.
    #[arg(hide_short_help = true, long, conflicts_with = "alias")]
    can_uuid: Option<crate::katapult::Uuid>,
    /// Allow stopping the owning Klipper service after FFF verifies the printer is idle.
    #[arg(hide_short_help = true, long)]
    allow_klipper_stop: bool,
    /// Install this Katapult image via STM32 ROM DFU before writing Klipper.
    #[arg(hide_short_help = true, long, value_name = "FILE")]
    install_katapult: Option<PathBuf>,
    /// Katapult build .config accompanying the bootloader image.
    #[arg(
        hide_short_help = true,
        long,
        requires = "install_katapult",
        value_name = "FILE"
    )]
    katapult_config: Option<PathBuf>,
    /// Confirm a Katapult bootloader image with no accompanying build configuration.
    #[arg(hide_short_help = true, long, requires_all = ["install_katapult", "yes"])]
    allow_unconfirmed_build: bool,
}

#[derive(Args, Default)]
struct CanArgs {
    /// Use Klipper CAN and Katapult targets.
    #[arg(long)]
    can: bool,
    /// OpenSSH host alias or user@hostname for the Linux printer host.
    #[arg(hide_short_help = true, long)]
    host: Option<String>,
    /// Exact SocketCAN interface or USB adapter ID from fff list --can.
    #[arg(hide_short_help = true, long)]
    can_interface: Option<String>,
    /// Actual bus bitrate for a directly attached USB-CAN adapter.
    #[arg(hide_short_help = true, long, value_parser = clap::value_parser!(u32).range(10_000..=1_000_000))]
    can_bitrate: Option<u32>,
    /// Confirm Klipper is stopped for direct desktop CAN maintenance.
    #[arg(hide_short_help = true, long)]
    maintenance: bool,
}

#[derive(Clone, Copy)]
struct SerialFormat {
    data_bits: u8,
    parity: crate::monitor::MonitorParity,
    stop_bits: u8,
}

impl std::str::FromStr for SerialFormat {
    type Err = &'static str;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        use crate::monitor::MonitorParity;
        let [data @ b'5'..=b'8', parity, stop @ b'1'..=b'2'] = *value.as_bytes() else {
            return Err(
                "Use a format such as 8N1 or 7E2 (5-8 data bits, N/E/O parity, 1-2 stop bits)",
            );
        };
        let parity = match parity.to_ascii_uppercase() {
            b'N' => MonitorParity::None,
            b'E' => MonitorParity::Even,
            b'O' => MonitorParity::Odd,
            _ => return Err("Use N (none), E (even) or O (odd) for parity"),
        };
        Ok(Self {
            data_bits: data - b'0',
            parity,
            stop_bits: stop - b'0',
        })
    }
}

impl MonitorArgs {
    fn serial_format(&self) -> SerialFormat {
        self.format.unwrap_or(SerialFormat {
            data_bits: self.data_bits,
            parity: self.parity,
            stop_bits: self.stop_bits,
        })
    }
}

#[derive(Args)]
struct MonitorArgs {
    /// Board profile, port, device ID or alias.
    #[arg(value_name = "TARGET")]
    target: Option<String>,
    /// Limit selection to a board profile.
    #[arg(long)]
    board: Option<String>,
    #[command(flatten)]
    selector: Selector,
    /// Set a fixed baud rate. By default, detect it from incoming text.
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..))]
    baud: Option<u32>,
    /// Keep the session open and reconnect after a reset or unplug.
    #[arg(long)]
    restore: bool,
    /// Data bits (5-8), parity (N/E/O) and stop bits (1-2). Defaults to 8N1.
    /// The separate --data-bits, --parity and --stop-bits options also work.
    #[arg(long, value_name = "FORMAT", conflicts_with_all = ["data_bits", "parity", "stop_bits"])]
    format: Option<SerialFormat>,
    #[arg(hide = true, long, default_value_t=8, value_parser=clap::value_parser!(u8).range(5..=8))]
    data_bits: u8,
    #[arg(hide = true, long, default_value_t=1, value_parser=clap::value_parser!(u8).range(1..=2))]
    stop_bits: u8,
    #[arg(hide = true, long, value_enum, default_value_t=crate::monitor::MonitorParity::None)]
    parity: crate::monitor::MonitorParity,
    #[arg(hide_short_help = true, long, value_enum, default_value_t=crate::monitor::LineEnding::CrLf)]
    line_ending: crate::monitor::LineEnding,
    /// Show received bytes in hexadecimal.
    #[arg(long)]
    hex: bool,
    /// Include timestamps in Unix epoch milliseconds.
    #[arg(long)]
    timestamps: bool,
    #[arg(hide = true, long, conflicts_with = "no_dtr")]
    dtr: bool,
    /// Skip the default DTR signal on open to avoid resetting the board.
    #[arg(long, conflicts_with = "dtr")]
    no_dtr: bool,
    /// Assert RTS on open.
    #[arg(hide_short_help = true, long)]
    rts: bool,
    /// Allow a temporary disconnect of the selected Linux USB port held by Klipper.
    #[arg(hide_short_help = true, long)]
    allow_klipper_takeover: bool,
    /// Append received data to a file.
    #[arg(long, value_name = "FILE")]
    log: Option<PathBuf>,
    /// End the session after this many milliseconds. Defaults to 30000 with --nqa.
    #[arg(long, value_name = "MS", value_parser = clap::value_parser!(u64).range(1..))]
    timeout: Option<u64>,
}

#[derive(Args)]
struct ExtractArgs {
    /// Board profile, port, device ID or alias.
    #[arg(value_name = "TARGET")]
    target: String,
    /// Path to a new raw binary or self-contained .fff backup.
    #[arg(value_name = "OUTPUT_PATH")]
    output: PathBuf,
    /// Also write the backup metadata to a new JSON file.
    #[arg(long, value_name = "FILE")]
    manifest: Option<PathBuf>,
    #[command(flatten)]
    selector: Selector,
    /// Preview the selected operation without opening the programming interface.
    #[arg(long)]
    dry_run: bool,
    /// Board profile if the selected device does not identify it.
    #[arg(long)]
    board: Option<String>,
    /// Require a specific readback transport.
    #[arg(hide_short_help = true, long, value_enum)]
    protocol: Option<Protocol>,
    /// Transfer speed: auto (default) or a fixed positive baud rate.
    #[arg(long, value_name = "AUTO|RATE")]
    baud: Option<flash::BaudMode>,
    /// AVRDUDE programmer ID. Select its exact endpoint with --port.
    #[arg(hide_short_help = true, long)]
    programmer: Option<String>,
    /// Debug probe selector VID:PID:SERIAL (see fff list).
    #[arg(hide_short_help = true, long, conflicts_with_all = ["device", "port", "alias", "programmer"])]
    probe: Option<String>,
}

#[derive(Subcommand)]
enum AliasCommand {
    /// List saved device names.
    List,
    /// Create a name for a selected device.
    #[command(after_long_help = "Examples\n  fff alias set workbench --device DEVICE_ID")]
    Set {
        /// Name to use as a device selector in later FFF commands.
        name: String,
        /// Exact device ID shown by fff list or fff detect.
        #[arg(long)]
        device: String,
        /// Saved CAN alias is scoped to this SSH host.
        #[arg(long)]
        host: Option<String>,
    },
    /// Change an existing device name.
    Rename { old: String, new: String },
    /// Remove a saved device name.
    Remove { name: String },
    /// Print a Linux udev rule for /dev/serial/by-fff/NAME.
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
    Katapult,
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
            Self::Katapult => include_str!("../resources/help/katapult.md"),
        }
    }

    fn summary(self) -> &'static str {
        match self {
            Self::Recovery => {
                "Run fff list to check the connection, then use the board's bootloader instructions from fff boards <PROFILE>."
            }
            Self::Monitor => {
                "Use fff monitor PORT to detect the baud rate. Add --restore to reconnect automatically. Enter sends a line and Ctrl+C closes the session."
            }
            Self::Programmers => {
                "Use fff programmers for AVRDUDE programmer IDs. FFF reads the chip signature on an identified programmer. Use --port to select an endpoint and --board for offline previews."
            }
            Self::Offsets => {
                "Use --offset for a raw BIN image or --segment ADDRESS=FILE for separate ESP images. Check the addresses with --dry-run."
            }
            Self::Architectures => {
                "Use fff boards to find the board profile and programming protocol."
            }
            Self::Permissions => {
                "Run fff setup --check to inspect device access, or fff list to inspect connections."
            }
            Self::Katapult => {
                "Use fff list --can and fff flash klipper.bin --can, or select Klipper CAN in the flash screen."
            }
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
    text: Option<String>,
}

#[derive(Clone, Copy, Default)]
struct RunOptions {
    json: Option<JsonFormat>,
    concise: bool,
    unattended: bool,
}

impl RunOptions {
    fn plain(self) -> bool {
        self.json.is_some() || self.concise
    }

    fn rich(self) -> bool {
        terminal::rich_output(self.plain())
    }

    fn can_prompt(self) -> bool {
        !self.plain()
            && !self.unattended
            && io::stdin().is_terminal()
            && io::stdout().is_terminal()
            && io::stderr().is_terminal()
    }
}

impl Output {
    fn new(data: impl Serialize, text: impl Into<String>) -> Self {
        Self {
            data: json!(data),
            text: Some(text.into()),
        }
    }

    fn printed() -> Self {
        Self {
            data: Value::Null,
            text: None,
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
        let details = if let Some(pending) =
            error.downcast_ref::<crate::usb_name::PendingVerification>()
        {
            Some(
                json!({"status":"verification_pending","changed":true,"verified":false,"verification":pending}),
            )
        } else if let Some(busy) = error.downcast_ref::<crate::access::PortBusy>() {
            Some(json!({"port_owners": busy.owners}))
        } else {
            crate::diagnostics::Remedy::for_error(&error).map(|r| json!({"remedy": r}))
        };
        Self {
            code,
            message: format!("{error:#}"),
            details,
        }
    }
}

pub fn run(args: impl IntoIterator<Item = OsString>) -> u8 {
    let mut args: Vec<_> = args.into_iter().collect();
    if args.get(1).is_some_and(|arg| arg == "--") {
        args.remove(1);
    }
    let has_flag = |flag: &str| {
        args.iter()
            .take_while(|arg| arg.as_os_str() != "--")
            .filter_map(|arg| arg.to_str()?.strip_prefix("--"))
            .any(|arg| arg == flag)
    };
    // Clap can return an error before we have a Cli to read the output style from.
    let json_requested = if has_flag("json=pretty") || has_flag("json-pretty") {
        Some(JsonFormat::Pretty)
    } else {
        (has_flag("json") || has_flag("json=compact")).then_some(JsonFormat::Compact)
    };
    let concise_requested = has_flag("concise") || CONCISE_ALIASES.into_iter().any(has_flag);
    let cli = match Cli::try_parse_from(&args) {
        Ok(cli) => cli,
        Err(error) if error.kind() == ErrorKind::DisplayVersion => Cli {
            json: json_requested,
            json_pretty: false,
            concise: concise_requested,
            no_questions_asked: false,
            kill_process: false,
            command: Some(Command::Version),
        },
        Err(error) if error.kind() == ErrorKind::DisplayHelp || json_requested.is_none() => {
            let code = error.exit_code() as u8;
            let _ = terminal::print_clap(&error, json_requested.is_some() || concise_requested);
            return code;
        }
        Err(error) => {
            return send_error(
                RunOptions {
                    json: json_requested,
                    ..RunOptions::default()
                },
                Error::new(2, error.to_string()),
            );
        }
    };
    let options = RunOptions {
        json: cli.json_pretty.then_some(JsonFormat::Pretty).or(cli.json),
        concise: cli.concise,
        unattended: cli.no_questions_asked,
    };
    let policy = if cli.kill_process {
        crate::access::PortPolicy::Terminate
    } else if options.can_prompt() {
        crate::access::PortPolicy::Ask(Box::new(|conflict| {
            progress::suspend_active(|| prompt::ask_port_release(conflict))
        }))
    } else {
        crate::access::PortPolicy::Keep
    };
    let _port_policy = policy.install();
    crate::setup::set_interactive_repair(options.can_prompt());
    let Some(command) = cli.command else {
        return if !options.plain()
            && !options.unattended
            && io::stdin().is_terminal()
            && io::stdout().is_terminal()
        {
            if let Err(error) = crate::setup::offer() {
                eprintln!("fff: {error:#}");
            }
            match crate::tui::run_with_port_policy(cli.kill_process) {
                Ok(()) => 0,
                Err(error) => send_error(options, Error::from_anyhow(1, error)),
            }
        } else {
            send_error(
                options,
                Error::new(
                    2,
                    "Use a terminal for the TUI, or run `fff --help` for CLI commands.",
                ),
            )
        };
    };
    if matches!(&command, Command::Rename { target: None, .. }) {
        if options.plain()
            || options.unattended
            || !io::stdin().is_terminal()
            || !io::stdout().is_terminal()
        {
            return send_error(
                options,
                Error::new(
                    2,
                    "Use a terminal for the rename menu, or specify a target and --show or a descriptor to edit.",
                ),
            );
        }
        return match crate::tui::run_rename(cli.kill_process) {
            Ok(()) => 0,
            Err(error) => send_error(options, Error::from_anyhow(1, error)),
        };
    }
    // Both version spellings retain the single-line output used by scripts.
    let json = options
        .json
        .filter(|_| !matches!(command, Command::Version));
    let raw = matches!(
        command,
        Command::Detect {
            raw_output: true,
            ..
        }
    );
    if raw && let Some(format) = json {
        return send_error(
            options,
            Error::new(
                2,
                format!("Choose either --raw-output or {}.", format.flag()),
            ),
        );
    }
    #[cfg(windows)]
    if let Command::Windows(WindowsCommand::WslBridge {
        distribution,
        windows_user,
        vid_pid,
    }) = &command
    {
        let result = if let Some(format) = options.json {
            Err(Error::new(
                2,
                format!(
                    "WSL bridge is a live terminal log. Remove {}.",
                    format.flag()
                ),
            ))
        } else {
            run_wsl_bridge(
                distribution.as_deref(),
                windows_user.as_deref(),
                vid_pid,
                options,
            )
        };
        return match result {
            Ok(()) => 0,
            Err(error) => send_error(options, error),
        };
    }
    let show_progress = !raw && !options.concise && !matches!(command, Command::Update { .. });
    let mut progress = progress::Bar::start(command.progress_label(), show_progress);
    if let Command::Monitor(args) = command {
        let result = if let Some(format) = options.json {
            Err(Error::new(
                2,
                format!(
                    "Monitor is a byte stream. Use --log instead of {}.",
                    format.flag()
                ),
            ))
        } else {
            monitor_command(args, options, &mut progress)
        };
        progress.finish();
        return match result {
            Ok(()) => 0,
            Err(error) => send_error(options, error),
        };
    }
    let outcome = dispatch(command, options, &progress);
    progress.finish();
    match outcome {
        Ok(output) => {
            let result = if let Some(format) = json {
                format.write(&json!({"schema_version": 2, "status": "ok", "result": output.data}))
            } else if let Some(text) = output.text {
                writeln!(io::stdout().lock(), "{}", text.trim_end())
            } else {
                Ok(())
            };
            if result.is_ok()
                || result.is_err_and(|error| error.kind() == io::ErrorKind::BrokenPipe)
            {
                0
            } else {
                1
            }
        }
        Err(error) if raw => error.code,
        Err(mut error) => {
            if let Some(remedy) = error
                .details
                .as_mut()
                .filter(|d| d["flash_may_have_changed"] != true)
                .and_then(|d| d.get_mut("remedy"))
                && remedy["reason"] == "bootloader_required"
                && args.iter().any(|a| a == "flash" || a == "erase")
                && !args.iter().any(|a| {
                    a == "--wait-for-bootloader"
                        || a.to_string_lossy().starts_with("--wait-for-bootloader=")
                })
            {
                let retry: Vec<_> = std::iter::once("fff".to_string())
                    .chain(
                        args.iter()
                            .skip(1)
                            .map(|a| a.to_string_lossy().into_owned()),
                    )
                    .chain(["--wait-for-bootloader".into(), "30".into()])
                    .collect();
                let command = retry
                    .iter()
                    .map(|arg| shell_argument(arg))
                    .collect::<Vec<_>>()
                    .join(" ");
                error.message.push_str(&format!("\nRun {command}"));
                remedy["command"] = json!(retry);
            }
            send_error(options, error)
        }
    }
}

#[cfg(windows)]
fn run_wsl_bridge(
    distribution: Option<&str>,
    windows_user: Option<&str>,
    vid_pid: &[(u16, u16)],
    options: RunOptions,
) -> Result<(), Error> {
    let cancel = interruptible()?;
    let result = wsl_bridge::run(
        distribution,
        windows_user,
        options.can_prompt(),
        vid_pid,
        &cancel,
    );
    if cancel.requested() {
        return Ok(());
    }
    result.map_err(|error| Error::from_anyhow(1, error))
}

fn shell_argument(value: &str) -> String {
    if !value.is_empty()
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.:/".contains(&b))
    {
        return value.into();
    }
    let escaped = if cfg!(windows) {
        value.replace('\'', "''")
    } else {
        value.replace('\'', "'\\''")
    };
    format!("'{escaped}'")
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

fn send_error(options: RunOptions, error: Error) -> u8 {
    if let Some(format) = options.json {
        let _ = format.write(&json!({
            "schema_version": 2,
            "status": "error",
            "error": { "exit_code": error.code, "message": error.message, "details":error.details }
        }));
    } else {
        let text = format!("fff: {}", error.message);
        if options.concise {
            eprintln!("{text}");
        } else {
            let marker = if error.code == 130 { "■" } else { "✕" };
            eprintln!("{}", terminal::notice(marker, &text, terminal::HEADING));
        }
    }
    error.code
}

fn interruptible() -> Result<Cancel, Error> {
    // Identification and the subsequent transfer share one cancellation signal.
    // ctrlc allows exactly one handler per process, including multi-stage commands.
    static CANCEL: std::sync::OnceLock<Result<Cancel, String>> = std::sync::OnceLock::new();
    CANCEL
        .get_or_init(|| {
            let cancel = Cancel::default();
            let handler = cancel.clone();
            ctrlc::set_handler(move || handler.request()).map_err(|error| error.to_string())?;
            Ok(cancel)
        })
        .as_ref()
        .cloned()
        .map_err(|message| Error::new(1, message.clone()))
}

fn confirm(
    options: RunOptions,
    progress: &progress::Bar,
    description: &str,
    action: &str,
) -> Result<bool, Error> {
    if options.unattended {
        return Ok(true);
    }
    if !options.can_prompt() {
        return Err(Error::new(
            2,
            format!("{action} requires explicit confirmation: --yes"),
        ));
    }
    if progress
        .suspend(|| crate::setup::ask(description, action))
        .map_err(|e| Error::from_anyhow(1, e))?
    {
        Ok(true)
    } else {
        Err(Error::new(130, "Cancelled before changing the device"))
    }
}

fn update_command(check: bool, options: RunOptions) -> Result<Output> {
    use crate::update::Outcome;

    let check_only = check || (!options.unattended && !options.can_prompt());
    let outcome = crate::update::run(check_only, |message| {
        if options.unattended {
            return Ok(true);
        }
        prompt::ask(message, "Install this update")
    })?;
    match outcome {
        Outcome::Declined => Ok(Output::printed()),
        Outcome::Installed(_, executable) if options.json.is_none() => {
            // Inherit the terminal so the newly installed FFF renders its own version table.
            let mut version = std::process::Command::new(executable);
            version.arg("version");
            if options.concise {
                version.arg("--concise");
            }
            let status = version
                .status()
                .map_err(|error| anyhow!("Could not run the updated FFF: {error}"))?;
            ensure!(
                status.success(),
                "The updated FFF could not print its version ({status})"
            );
            Ok(Output::printed())
        }
        Outcome::Report(report) | Outcome::Installed(report, _) => {
            Ok(Output::new(&report, &report.message))
        }
    }
}

fn dispatch(
    command: Command,
    options: RunOptions,
    progress: &progress::Bar,
) -> Result<Output, Error> {
    use terminal::KEY;
    let rich = options.rich();
    let concise = options.concise;
    match command {
        Command::Version => {
            let text = if !options.plain() && io::stdout().is_terminal() {
                reports::fields(
                    DESCRIPTION,
                    &[
                        ("Version", VERSION),
                        ("Publisher", "Apium 3D Technologies GmbH"),
                        ("License", "GPL v3"),
                    ],
                )
            } else {
                format!("{NAME} {VERSION}")
            };
            Ok(Output::new(Value::Null, text))
        }
        Command::Update { check } => {
            update_command(check, options).map_err(|error| Error::from_anyhow(1, error))
        }
        Command::Info(args) => info_command(args, options, progress),
        Command::Detect {
            active: true,
            target,
            mut selector,
            board,
            protocol,
            allow_reset,
            programmer,
            ..
        } => {
            selector.target = target;
            if !selector.is_explicit() {
                return Err(Error::new(
                    2,
                    "Active detection requires a port, device ID or alias. Try fff detect --active COM4.",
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
                manual_selection(&selector, &snapshot, board)
                    .map_err(|e| Error::from_anyhow(3, e))?
                    .expect("an explicit selector")
            };
            let cancel = interruptible()?;
            let report = flash::inspect(
                target.clone(),
                board,
                protocol,
                allow_reset || options.unattended,
                programmer.as_deref(),
                &cancel,
                |p| progress.update(p),
            )
            .map_err(|e| Error::from_anyhow(if cancel.requested() { 130 } else { 3 }, e))?;
            let text = reports::identity(&report, &target, board, concise);
            Ok(Output::new(report, text))
        }
        Command::Detect { selector, .. } if selector.is_explicit() => Err(Error::new(
            2,
            "Device selectors for detect require --active",
        )),
        Command::List { can, .. } if can.enabled() => katapult::list(&can),
        #[cfg(windows)]
        Command::Windows(WindowsCommand::WslBridge { .. }) => {
            unreachable!("WSL bridge streams its own output")
        }
        Command::List { verbose, .. } => {
            let (devices, warnings) =
                devices::scan_with_diagnostics().map_err(|error| Error::from_anyhow(3, error))?;
            let aliases = aliases::load().map_err(|error| Error::from_anyhow(2, error))?;
            let devices: Vec<_> = devices.iter().filter(|device| relevant(device)).collect();
            let layout = if verbose && options.json.is_none() {
                reports::DeviceTable::Verbose
            } else {
                reports::DeviceTable::List
            };
            let usage = listed_port_usage(
                &devices,
                options.json.is_some() || !concise && (verbose || rich),
            );
            let text = reports::devices(
                &devices,
                &aliases,
                concise,
                layout,
                rich,
                &usage,
                reports::stdout_columns(),
            );
            let entries: Vec<_> = if options.json.is_some() {
                devices
                    .iter()
                    .map(|device| device_json(device, &aliases, &usage))
                    .collect()
            } else {
                Vec::new()
            };
            let output = if warnings.is_empty() || concise {
                text
            } else {
                let warnings = warnings.join("\n");
                format!("{text}\n{}", terminal::highlight(&warnings, KEY, rich))
            };
            Ok(Output::new(
                json!({"devices": entries, "warnings": warnings}),
                output,
            ))
        }
        Command::CanStatus { id, host } => katapult::status(&host, &id),
        Command::CanRestore {
            backup,
            device,
            yes,
        } => katapult::restore(&backup, device.as_deref(), yes, options, progress),
        Command::Detect {
            raw_output,
            timeout,
            ..
        } => {
            let timeout = timeout
                .map(Duration::from_millis)
                .or(options.unattended.then_some(UNATTENDED_TIMEOUT));
            let device = detect::wait_for_board(
                &interruptible()?,
                progress,
                !raw_output && !options.plain(),
                timeout,
            )?;
            if raw_output {
                let selector = detect::raw_selector(&device)
                    .ok_or_else(|| Error::new(3, "The board has no single-line selector."))?;
                return Ok(Output::new(Value::Null, selector));
            }
            let aliases = aliases::load().map_err(|error| Error::from_anyhow(2, error))?;
            let usage = listed_port_usage(&[&device], options.json.is_some() || rich);
            let text = reports::devices(
                &[&device],
                &aliases,
                concise,
                reports::DeviceTable::Detect,
                rich,
                &usage,
                reports::stdout_columns(),
            );
            let data = if options.json.is_some() {
                device_json(&device, &aliases, &usage)
            } else {
                Value::Null
            };
            Ok(Output::new(data, text))
        }
        Command::Boards { id, search } => list_boards(id.as_deref(), search.as_deref(), options)
            .map_err(|error| Error::from_anyhow(2, error)),
        Command::Flash(args) => flash_command(*args, options, progress),
        Command::Erase(args) => erase_command(args, options, progress),
        Command::Extract(args) => extract_command(args, options, progress),
        Command::Rename {
            target,
            name,
            manufacturer,
            product,
            serial,
            yes,
            verify,
            ..
        } => rename_command(
            target
                .as_deref()
                .ok_or_else(|| Error::new(2, "Select a USB target"))?,
            name.as_deref(),
            crate::usb_name::Strings {
                manufacturer,
                product,
                serial,
            },
            yes,
            verify,
            options,
            progress,
        ),
        Command::Setup(mut setup_options) => {
            setup_options.unattended = !options.can_prompt();
            setup_options.yes |= options.unattended && !setup_options.check;
            let report = crate::setup::run(setup_options, options.can_prompt(), progress)
                .map_err(|e| Error::from_anyhow(1, e))?;
            let plain = report.text(concise);
            let text = if options.plain() {
                plain
            } else {
                reports::panel(&plain)
            };
            if report.failed() {
                return Err(Error {
                    code: 1,
                    message: text,
                    details: Some(json!(report)),
                });
            }
            Ok(Output::new(report, text))
        }
        Command::Doctor { active, device } => {
            let report = crate::diagnostics::doctor(active, device.as_deref())
                .map_err(|e| Error::from_anyhow(3, e))?;
            let text = if concise {
                crate::diagnostics::concise_summary(&report)
            } else {
                reports::panel(&crate::diagnostics::summary(&report))
            };
            Ok(Output::new(report, text))
        }
        Command::Programmers => {
            let entries = flash::avr::programmers().map_err(|e| Error::from_anyhow(2, e))?;
            let text = if concise {
                entries
                    .iter()
                    .map(|p| p.id.as_str())
                    .collect::<Vec<_>>()
                    .join("\n")
            } else {
                reports::table(
                    ["Programmer ID", "Name"],
                    entries
                        .iter()
                        .map(|p| [p.id.clone(), p.name.clone()])
                        .collect(),
                )
            };
            Ok(Output::new(entries, text))
        }
        Command::Monitor(_) => unreachable!("monitor handled before result serialization"),
        Command::Reset {
            programmer,
            dry_run,
            target,
            mut selector,
            mut board,
        } => {
            positional_target(target.as_deref(), &mut selector, &mut board)
                .and_then(|_| due::require_usb(board.as_deref(), programmer.is_some()))
                .and_then(|_| due::resolve(&mut selector, &mut board, options, false))
                .map_err(|e| Error::from_anyhow(2, e))?;
            let board = board
                .as_deref()
                .map(boards::get)
                .transpose()
                .map_err(|e| Error::from_anyhow(2, e))?;
            if dry_run
                && programmer.is_none()
                && !selector.is_explicit()
                && let Some(board) = board
            {
                return preview_operation(flash::planner::Action::Reset, board, None, None);
            }
            let (board, target) = if programmer.is_some() {
                let (board, target) =
                    external_target(&selector, board, programmer.as_deref(), dry_run)?;
                (board, target)
            } else {
                let snapshot = devices::scan().map_err(|e| Error::from_anyhow(3, e))?;
                let target =
                    operation_target(&selector, &snapshot, board, Operation::Reset, options)
                        .map_err(|e| Error::from_anyhow(3, e))?;
                let board = if let Some(programmer) = target.programmer() {
                    programmer_profile(board, &target, programmer, dry_run)?
                } else {
                    match board {
                        Some(board) => board,
                        None => resolve::operation_profile(
                            &target,
                            Operation::Reset,
                            None,
                            None,
                            &crate::firmware::ImageHint::Unknown,
                            options,
                            dry_run,
                        )
                        .map_err(|e| Error::from_anyhow(2, e))?,
                    }
                };
                (board, target)
            };
            if dry_run {
                return preview_operation(
                    flash::planner::Action::Reset,
                    board,
                    Some(&target),
                    None,
                );
            }
            let cancel = interruptible()?;
            flash::reset::execute(board, &target, &cancel, |p| progress.update(p))
                .map_err(|e| Error::from_anyhow(if cancel.requested() { 130 } else { 3 }, e))?;
            Ok(Output::new(
                json!({"operation":"reset", "board":board.id, "device":target.id, "reset_requested":true}),
                if concise {
                    format!("Reset requested: {}", board.name)
                } else {
                    reports::fields(
                        "Reset requested",
                        &[("Board profile", &board.id), ("Device ID", &target.id)],
                    )
                },
            ))
        }
        Command::Bootloader {
            target,
            mut selector,
            mut board,
            mut yes,
            allow_klipper_takeover,
        } => {
            yes |= options.unattended;
            positional_target(target.as_deref(), &mut selector, &mut board)
                .and_then(|_| due::resolve(&mut selector, &mut board, options, false))
                .map_err(|e| Error::from_anyhow(2, e))?;
            let board = board
                .as_deref()
                .map(boards::get)
                .transpose()
                .map_err(|e| Error::from_anyhow(2, e))?;
            let snapshot = devices::scan().map_err(|e| Error::from_anyhow(3, e))?;
            let target =
                operation_target(&selector, &snapshot, board, Operation::Bootloader, options)
                    .map_err(|e| Error::from_anyhow(3, e))?;
            let board = board
                .or_else(|| crate::detection::board(&target))
                .or_else(|| crate::detection::pico_rom_profile(&target))
                .ok_or_else(|| {
                    Error::new(2, "Select the exact bootloader board profile with --board")
                })?;
            if !yes
                && crate::detection::boot_entry(&target, board)
                    == crate::detection::BootEntry::DueErase
            {
                yes = confirm(
                    options,
                    progress,
                    &format!(
                        "Entering SAM-BA on {} ({}) can erase installed firmware.",
                        board.name, target.id
                    ),
                    "Enter the bootloader",
                )?;
            }
            let report = flash::enter_bootloader_for(
                board,
                target,
                yes,
                allow_klipper_takeover,
                &interruptible()?,
                |p| progress.update(p),
            )
            .map_err(|e| Error::from_anyhow(3, e))?;
            let text = if concise {
                format!(
                    "{}: {} ({})",
                    report.summary(),
                    report.board,
                    report.protocol.name()
                )
            } else {
                reports::fields(
                    report.summary(),
                    &[
                        ("Board profile", report.board.as_str()),
                        ("Device ID", &report.device),
                        ("Protocol", report.protocol.name()),
                    ],
                )
            };
            Ok(Output::new(report, text))
        }
        Command::Alias { command } => {
            alias_command(command, concise).map_err(|error| Error::from_anyhow(2, error))
        }
        Command::Guide { topic } => Ok(Output::new(
            json!({"content": topic.content()}),
            if concise {
                topic.summary().to_owned()
            } else {
                reports::panel(topic.content())
            },
        )),
        Command::HelperSmokeTest => {
            flash::helper_smoke_test().map_err(|error| Error::from_anyhow(1, error))?;
            Ok(Output::new(
                json!({"helper": "avrdude"}),
                if concise {
                    "Embedded AVRDUDE passed its smoke test.".into()
                } else {
                    reports::fields("Helper check", &[("AVRDUDE", "Passed")])
                },
            ))
        }
    }
}

fn info_command(
    mut args: InfoArgs,
    options: RunOptions,
    progress: &progress::Bar,
) -> Result<Output, Error> {
    let invalid = |e| Error::from_anyhow(2, e);
    if args.bridge.mc.is_some() {
        return due::run(args, options, progress);
    }
    positional_target(
        args.target.as_deref().map(str::trim),
        &mut args.selector,
        &mut args.board,
    )
    .map_err(invalid)?;
    due::require_usb(
        args.board.as_deref(),
        args.probe.is_some() || args.programmer.is_some(),
    )
    .map_err(invalid)?;
    due::resolve(&mut args.selector, &mut args.board, options, false).map_err(invalid)?;
    let board = args
        .board
        .as_deref()
        .map(boards::get)
        .transpose()
        .map_err(invalid)?;
    // Due resolution may already have pinned the exact physical connection.
    let query = args
        .selector
        .target
        .as_deref()
        .filter(|_| args.selector.pinned.is_none());
    if !args.auto && !args.selector.is_explicit() && args.probe.is_none() && board.is_none() {
        return Err(Error::new(
            2,
            "Select a board, device path, or alias, or pass --auto",
        ));
    }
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
    if args.dry_run {
        let requested = args
            .protocol
            .or_else(|| args.programmer.as_ref().map(|_| Protocol::AvrProgrammer))
            .or_else(|| args.probe.as_ref().map(|_| Protocol::Swd));
        if !args.selector.is_explicit()
            && args.probe.is_none()
            && let Some(board) = board
        {
            return preview_operation(flash::planner::Action::Info, board, None, requested);
        }
        let snapshot = devices::scan().map_err(|e| Error::from_anyhow(3, e))?;
        let target = (|| -> Result<Device> {
            if let Some(programmer) = &args.programmer {
                return Ok(Device::programmer_port(
                    programmer,
                    args.selector
                        .port
                        .as_deref()
                        .ok_or_else(|| anyhow!("Select a programmer endpoint"))?,
                ));
            }
            if let Some(probe) = &args.probe {
                return Ok(devices::by_id(&snapshot, &format!("probe:{probe}"))?.clone());
            }
            if let Some(query) = query {
                return info_target::select(
                    query,
                    &snapshot,
                    &aliases::load()?,
                    args.auto,
                    board,
                    requested,
                );
            }
            operation_target(
                &args.selector,
                &snapshot,
                board,
                Operation::McuInfo,
                options,
            )
        })()
        .map_err(|e| Error::from_anyhow(3, e))?;
        let board = board
            .or_else(|| crate::detection::board(&target))
            .ok_or_else(|| {
                Error::new(
                    2,
                    "Passive preview needs a uniquely identified board or --board",
                )
            })?;
        return preview_operation(
            flash::planner::Action::Info,
            board,
            Some(&target),
            requested,
        );
    }
    let cancel = interruptible()?;
    let result = (|| {
        let target = if args.programmer.is_some() {
            Device::explicit_port(args.selector.port.as_deref().expect("clap requires port"))
        } else {
            let snapshot = devices::scan()?;
            if let Some(probe) = args.probe {
                devices::by_id(&snapshot, &format!("probe:{probe}"))?.clone()
            } else if let Some(query) = query {
                info_target::select(
                    query,
                    &snapshot,
                    &aliases::load()?,
                    args.auto,
                    board,
                    args.protocol,
                )?
            } else if args.auto && board.is_none() {
                info_target::select_only(&snapshot, args.protocol, !args.no_reset)?
            } else {
                operation_target(
                    &args.selector,
                    &snapshot,
                    board,
                    Operation::McuInfo,
                    options,
                )?
            }
        };
        flash::mcu_info::inspect(
            target,
            board,
            args.protocol,
            args.programmer.as_deref(),
            !args.no_reset,
            &cancel,
            |p| progress.update(p),
        )
    })()
    .map_err(|error| Error::from_anyhow(if cancel.requested() { 130 } else { 3 }, error))?;
    let text = if options.concise {
        reports::info_concise(&result)
    } else {
        reports::info(&result, reports::stdout_columns())
    };
    Ok(Output::new(result, text))
}

pub(crate) fn relevant(device: &Device) -> bool {
    device.id.starts_with("probe:")
        || crate::usb_name::due_dfu(device)
        || crate::usb_name::candidate(device)
        || device.pico_reset_interface.is_some()
        || device.boot_protocol.is_some()
        || !device.ports.is_empty()
        || !device.board_candidates.is_empty()
        || !device.access.is_empty()
}

fn listed_port_usage<'a>(devices: &[&'a Device], inspect: bool) -> crate::access::PortUsageMap<'a> {
    if !inspect {
        return Default::default();
    }
    crate::access::port_usage(devices.iter().flat_map(|device| {
        device
            .ports
            .iter()
            .chain(&device.serial_by_id)
            .map(PathBuf::as_path)
    }))
}

fn device_json(
    device: &Device,
    aliases: &aliases::Aliases,
    usage: &crate::access::PortUsageMap<'_>,
) -> Value {
    let mut device_json = json!(device);
    device_json["identification"] = json!({"profile_evidence":if device.board_candidates.len()==1 {"usb-profile-match"} else if device.board_candidates.is_empty() {"connection-only"} else {"ambiguous"},"chip_identity":"not_probed","hardware_validation":"unconfirmed"});
    device_json["capabilities"] = json!(crate::detection::capabilities(device));
    device_json["operations"] = json!(crate::detection::operations(device));
    let mut owners: Vec<_> = device
        .ports
        .iter()
        .filter_map(|path| usage.get(path.as_path()))
        .flat_map(|port| &port.owners)
        .collect();
    owners.sort_by_key(|owner| owner.pid);
    owners.dedup_by_key(|owner| owner.pid);
    device_json["port_owners"] = json!(owners);
    device_json["port_usage"] = json!(
        device
            .ports
            .iter()
            .map(|path| {
                let port = usage.get(path.as_path());
                let status = match port.and_then(|port| port.in_use()) {
                    Some(true) => "in_use",
                    Some(false) => "free",
                    None => "unknown",
                };
                json!({
                    "port": path,
                    "status": status,
                    "complete": port.is_some_and(|port| port.complete),
                    "owners": port.map_or(&[][..], |port| port.owners.as_slice()),
                })
            })
            .collect::<Vec<_>>()
    );
    device_json["aliases"] = json!(
        aliases
            .labels(device)
            .map(|(name, binding)| json!({"name": name, "binding": binding}))
            .collect::<Vec<_>>()
    );
    device_json
}

#[cfg(test)]
#[test]
fn list_json_distinguishes_in_use_free_and_unknown_endpoints() {
    use crate::access::{Owner, PortUsage, PortUsageMap};

    let device = Device {
        ports: ["COM30", "COM31", "COM32", "COM33"]
            .map(PathBuf::from)
            .to_vec(),
        ..Device::default()
    };
    let owner = Owner {
        pid: 19,
        program: "monitor".into(),
        klipper: false,
    };
    let usage = PortUsageMap::from([
        (
            device.ports[0].as_path(),
            PortUsage {
                owners: vec![owner.clone()],
                complete: false,
            },
        ),
        (
            device.ports[1].as_path(),
            PortUsage {
                owners: Vec::new(),
                complete: true,
            },
        ),
        (
            device.ports[3].as_path(),
            PortUsage {
                owners: vec![owner],
                complete: true,
            },
        ),
    ]);
    let output = device_json(&device, &aliases::Aliases::default(), &usage);
    assert_eq!(output["port_usage"][0]["status"], "in_use");
    assert_eq!(output["port_usage"][0]["complete"], false);
    assert_eq!(output["port_usage"][1]["status"], "free");
    assert_eq!(output["port_usage"][2]["status"], "unknown");
    assert_eq!(output["port_owners"].as_array().unwrap().len(), 1);
    assert_eq!(output["port_owners"][0]["pid"], 19);
}

fn list_boards(id: Option<&str>, search: Option<&str>, options: RunOptions) -> Result<Output> {
    let Some(id) = id else {
        let query = search.unwrap_or_default().to_lowercase();
        let terms: Vec<_> = query.split_whitespace().collect();
        ensure!(
            search.is_none() || !terms.is_empty(),
            "Enter a board name, MCU or protocol after --search."
        );
        let profiles: Vec<_> = boards::all()
            .iter()
            .filter(|board| {
                if terms.is_empty() {
                    return true;
                }
                let fields = board.search_fields().join(" ").to_lowercase();
                terms.iter().all(|term| fields.contains(term))
            })
            .collect();
        let text = if profiles.is_empty() && !options.concise {
            "No matching profiles. Try fewer words or run fff boards to see all profiles.".into()
        } else if options.concise {
            profiles
                .iter()
                .map(|board| board.id.as_str())
                .collect::<Vec<_>>()
                .join("\n")
        } else {
            reports::table(
                ["Board profile", "MCU", "Default", "Name"],
                profiles
                    .iter()
                    .map(|board| {
                        [
                            board.id.clone(),
                            board.mcu.clone(),
                            crate::detection::transport(board, None, None).name().into(),
                            board.name.clone(),
                        ]
                    })
                    .collect(),
            )
        };
        let entries: Vec<_> = profiles.into_iter().map(board_json).collect();
        return Ok(Output::new(json!({"boards": entries}), text));
    };
    let board = boards::get(id)?;
    let offset = board.offset.map_or_else(
        || "From image or explicit address".into(),
        |address| format!("0x{address:08x}"),
    );
    let text = if options.concise {
        format!(
            "{}  {}  {}",
            board.id,
            board.mcu,
            crate::detection::transport(board, None, None).name()
        )
    } else {
        reports::board(board, &offset)
    };
    Ok(Output::new(board_json(board), text))
}

fn board_json(board: &Board) -> Value {
    json!({
        "id": board.id, "name": board.name, "mcu": board.mcu, "protocol": board.protocol, "baud": board.baud,
        "offset": board.offset, "flash_start": board.flash_start, "flash_end": board.flash_end, "erase_default": board.erase_default,
        "controller": board.controller(), "default_protocol": crate::detection::transport(board, None, None), "protocols": board.available_protocols(), "hardware_validation": "unconfirmed", "chip_erase": board.chip_erase, "erase_application": crate::flash::erase_supported(board, crate::detection::transport(board, None, None), flash::EraseMode::Application).is_ok(), "instructions": board.instructions, "reference": board.reference
    })
}

fn manual_selection(
    selector: &Selector,
    devices: &[Device],
    board: Option<&Board>,
) -> Result<Option<Device>> {
    if let Some(target) = &selector.pinned {
        return target.revalidate(devices).map(Some);
    }
    if let Some(id) = std::env::var_os("_FFF_RESUME_DEVICE") {
        let current = devices::by_id(
            devices,
            id.to_str()
                .ok_or_else(|| anyhow!("Invalid resumed device"))?,
        )?;
        ensure!(
            std::env::var_os("_FFF_RESUME_ATTACHMENT").as_deref()
                == Some(std::ffi::OsStr::new(&current.attachment)),
            "Selected attachment changed before continuation"
        );
        let mut current = current.clone();
        if let Some(port) = std::env::var_os("_FFF_RESUME_PORT").filter(|port| !port.is_empty()) {
            ensure!(
                current.ports.contains(&PathBuf::from(&port)),
                "Selected serial interface changed"
            );
            current.ports = vec![port.into()];
        }
        return Ok(Some(current));
    }
    if let Some(query) = &selector.target {
        return info_target::select_for_operation(query, devices, &aliases::load()?, board)
            .map(Some);
    }
    if let Some(id) = &selector.device {
        return Ok(Some(devices::by_id(devices, id)?.clone()));
    }
    if let Some(alias) = &selector.alias {
        return Ok(Some(aliases::load()?.resolve_endpoint(alias, devices)?));
    }
    let Some(port) = &selector.port else {
        return Ok(None);
    };
    select_serial_port(devices, port, false).map(Some)
}

fn select_serial_port(devices: &[Device], port: &Path, allow_missing: bool) -> Result<Device> {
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
            Ok(selected)
        }
        [] => {
            if cfg!(unix) && !allow_missing {
                ensure!(
                    port.exists(),
                    "Serial port {} is unavailable.",
                    port.display()
                );
            }
            Ok(Device::explicit_port(port))
        }
        _ => bail!("Port {} matches multiple devices.", port.display()),
    }
}

fn operation_target(
    selector: &Selector,
    devices: &[Device],
    board: Option<&Board>,
    operation: Operation,
    options: RunOptions,
) -> Result<Device> {
    let start = std::time::Instant::now();
    operation_target_with_refresh(selector, devices, board, operation, options, || {
        if start.elapsed() >= Duration::from_secs(3) {
            return Ok(None);
        }
        thread::sleep(devices::POLL_INTERVAL);
        devices::scan().map(Some)
    })
}

fn operation_target_with_refresh(
    selector: &Selector,
    devices: &[Device],
    board: Option<&Board>,
    operation: Operation,
    options: RunOptions,
    mut refresh: impl FnMut() -> Result<Option<Vec<Device>>>,
) -> Result<Device> {
    if let Some(device) = manual_selection(selector, devices, board)? {
        return Ok(device);
    }
    let mut snapshot = std::borrow::Cow::Borrowed(devices);
    loop {
        let candidates: Vec<_> = snapshot
            .iter()
            .filter(|d| {
                if let Some(board) = board {
                    d.compatible(board)
                        && match operation {
                            Operation::Reset => flash::reset::available(board, d),
                            Operation::Rename => true,
                            Operation::Monitor => {
                                crate::detection::availability(d, operation).is_ok()
                            }
                            _ => true,
                        }
                } else {
                    relevant(d) && crate::detection::availability(d, operation).is_ok()
                }
            })
            .collect();
        // Native USB disappears briefly after a successful flash/reset. Allow the
        // requested board to enumerate before failing the next active command.
        if candidates.is_empty()
            && board.is_some()
            && matches!(
                operation,
                Operation::Reset | Operation::Monitor | Operation::Bootloader
            )
            && let Some(next) = refresh()?
        {
            snapshot = std::borrow::Cow::Owned(next);
            continue;
        }
        return unique_target(&candidates, board, &snapshot, options.can_prompt());
    }
}

#[cfg(test)]
mod operation_arrival_tests {
    use super::*;

    #[test]
    fn busy_mcu_info_exposes_owner_names_and_pids_in_json_details() {
        let error = crate::access::PortBusy {
            owners: vec![
                crate::access::Owner {
                    pid: 31,
                    program: "python".into(),
                    klipper: true,
                },
                crate::access::Owner {
                    pid: 42,
                    program: "terminal".into(),
                    klipper: false,
                },
            ],
        };
        let error = Error::from_anyhow(3, error.into());
        assert!(error.message.contains("python (PID 31)"));
        assert!(error.message.contains("terminal (PID 42)"));
        let details = error.details.unwrap();
        assert_eq!(details["port_owners"][0]["program"], "python");
        assert_eq!(details["port_owners"][1]["pid"], 42);
    }

    #[test]
    fn active_selection_waits_for_usb_arrival_and_does_not_pick_ambiguous_boards() -> Result<()> {
        let board = boards::get("arduino-uno-r3")?;
        let options = RunOptions {
            json: Some(JsonFormat::Compact),
            ..RunOptions::default()
        };
        let target = Device {
            id: "usb:expected".into(),
            board_candidates: vec![board.id.clone()],
            ports: vec!["test-port".into()],
            ..Device::default()
        };
        let mut snapshots = vec![vec![], vec![target.clone()]].into_iter();
        let selected = operation_target_with_refresh(
            &Selector::default(),
            &[],
            Some(board),
            Operation::Reset,
            options,
            || Ok(snapshots.next()),
        )?;
        assert_eq!(selected.id, target.id);
        let other = Device {
            id: "usb:other".into(),
            ..target.clone()
        };
        let error = operation_target_with_refresh(
            &Selector::default(),
            &[],
            Some(board),
            Operation::Reset,
            options,
            || Ok(Some(vec![target.clone(), other.clone()])),
        )
        .unwrap_err();
        assert!(error.to_string().contains("Several targets match"));
        assert!(error.to_string().contains("usb:expected"));
        assert!(error.to_string().contains("usb:other"));
        Ok(())
    }
}

fn unique_target(
    candidates: &[&Device],
    board: Option<&Board>,
    devices: &[Device],
    interactive: bool,
) -> Result<Device> {
    let profiles: Vec<_> = candidates
        .iter()
        .copied()
        .filter(|device| board.is_some_and(|board| device.board_candidates.contains(&board.id)))
        .collect();
    let known_attached = board.is_some_and(|board| {
        devices
            .iter()
            .any(|d| d.board_candidates.contains(&board.id))
    });
    let candidates = if profiles.is_empty() && !known_attached {
        candidates
    } else {
        &profiles
    };
    match candidates {
        [device] => Ok((*device).clone()),
        [] => {
            let problems: Vec<_> = devices
                .iter()
                .filter(|device| {
                    board.is_none_or(|board| {
                        device.board_candidates.is_empty()
                            || device.board_candidates.contains(&board.id)
                    })
                })
                .flat_map(|device| device.access.iter().map(move |issue| (device, issue)))
                .collect();
            let instruction = board
                .map(|board| format!(" {}", board.instructions))
                .unwrap_or_default();
            if let [(device, issue)] = problems.as_slice() {
                return Err(anyhow::Error::new((*issue).clone())
                    .context(format!("No matching target is available. {}", device.name)));
            }
            let problems = if problems.is_empty() {
                String::new()
            } else {
                format!(
                    " {}",
                    problems
                        .iter()
                        .map(|(d, i)| format!("{}: {}", d.name, i.message))
                        .collect::<Vec<_>>()
                        .join("; ")
                )
            };
            bail!("No matching target is available.{instruction}{problems}")
        }
        _ => {
            if interactive {
                let labels = candidates
                    .iter()
                    .map(|device| format!("{} · {}", device.name, device.id))
                    .collect::<Vec<_>>();
                return Ok(candidates[prompt::select("Choose the controller", &labels)?].clone());
            }
            let list = candidates
                .iter()
                .map(|device| format!("{} ({})", device.name, device.id))
                .collect::<Vec<_>>()
                .join(", ");
            bail!("Several targets match: {list}. Pass --device, --port, or --alias.")
        }
    }
}

fn erase_command(
    mut args: EraseArgs,
    options: RunOptions,
    progress: &progress::Bar,
) -> Result<Output, Error> {
    let invalid = |e| Error::from_anyhow(2, e);
    args.yes |= options.unattended;
    if !args.dry_run && !args.yes && !options.can_prompt() {
        return Err(Error::new(2, "Erase requires explicit confirmation: --yes"));
    }
    positional_target(args.target.as_deref(), &mut args.selector, &mut args.board)
        .and_then(|_| {
            due::require_usb(
                args.board.as_deref(),
                args.probe.is_some() || args.programmer.is_some(),
            )
        })
        .and_then(|_| due::resolve(&mut args.selector, &mut args.board, options, false))
        .map_err(invalid)?;

    let board = args
        .board
        .as_deref()
        .map(boards::get)
        .transpose()
        .map_err(invalid)?;
    let settings = Settings {
        protocol: args
            .protocol
            .or_else(|| args.probe.as_ref().map(|_| Protocol::Swd))
            .or_else(|| args.programmer.as_ref().map(|_| Protocol::AvrProgrammer)),
        programmer: args.programmer.clone(),
        probe: args.probe.clone(),
        baud: args.baud.and_then(flash::BaudMode::fixed),
        confirmed_erase: args.yes || !args.dry_run,
        allow_inactive_firmware: args.allow_inactive_firmware,
        allow_klipper_takeover: args.allow_klipper_takeover,
        wait: args.wait_for_bootloader.map(Duration::from_secs),
        ..Settings::default()
    };
    if let Some(board) = board
        && settings.protocol.is_some()
        && !args.dry_run
    {
        flash::ErasePrepared::new(
            board,
            None,
            settings.clone(),
            args.mode.unwrap_or(board.erase_default),
        )
        .map_err(invalid)?;
    }
    let (board, target) = resolve::WriteRequest::erase(&args).resolve(board, &settings, options)?;
    let mode = args.mode.unwrap_or(board.erase_default);
    let plan = flash::ErasePrepared::new(board, target, settings, mode).map_err(invalid)?;
    let check = plan.check().map_err(invalid)?;
    if args.dry_run {
        let text = reports::erase_preview(&check, options.concise);
        return Ok(Output::new(check, text));
    }
    if !args.yes {
        let details = reports::erase_preview(&check, options.concise);
        confirm(
            options,
            progress,
            &details,
            "Erase the selected firmware range",
        )?;
    }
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
    let outcome = flash::execute_erase(plan, &interruptible()?, |p| progress.update(p));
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
    let inactive = report.inactive_image_sha256.is_some();
    let status = if inactive {
        "Deactivation firmware installed and verified"
    } else {
        "Erased and verified"
    };
    let reset_requested = report.boot_state == "reset_requested";
    let text = if options.concise {
        let warning = if inactive {
            ". Keep loads disconnected until tested"
        } else {
            ""
        };
        let reset = if reset_requested {
            " Board reset requested."
        } else {
            ""
        };
        format!(
            "{status}{warning}: {} ({} bytes verified).{reset}",
            board.name, report.evidence.bytes_verified
        )
    } else {
        let bytes = report.evidence.bytes_verified.to_string();
        let mut rows = vec![
            ("Board profile", board.id.as_str()),
            ("Bytes verified", &bytes),
            ("Bootloader", &report.bootloader),
        ];
        if inactive {
            rows.push(("Warning", "Keep loads disconnected until tested"));
        }
        if reset_requested {
            rows.push(("Reset", "Board reset requested"));
        }
        reports::fields(status, &rows)
    };
    Ok(Output::new(report, text))
}

fn flash_command(
    mut args: FlashArgs,
    options: RunOptions,
    progress: &progress::Bar,
) -> Result<Output, Error> {
    let explicitly_confirmed = args.yes;
    args.yes |= options.unattended;
    if (args.image.is_some() || !args.segment.is_empty())
        && let Some(target) = args.firmware.take()
    {
        args.firmware = args.image.take();
        let target = target
            .to_str()
            .ok_or_else(|| Error::new(2, "Invalid target selector"))?;
        positional_target(Some(target), &mut args.selector, &mut args.board)
            .map_err(|e| Error::from_anyhow(2, e))?;
        if args.probe.is_some() && args.selector.target.is_some() {
            return Err(Error::new(
                2,
                "Use --probe with a board profile, or select a device without --probe.",
            ));
        }
    }
    due::require_usb(
        args.board.as_deref(),
        args.probe.is_some() || args.programmer.is_some(),
    )
    .map_err(|e| Error::from_anyhow(2, e))?;
    if katapult::route(&mut args)? {
        if args.show_device_path {
            return Err(Error::new(2, "CAN targets have no local USB serial path."));
        }
        return katapult::flash(args, explicitly_confirmed, options, progress);
    }
    if let Some(path) = &args.firmware
        && !path.exists()
        && let Some(profile) = path.to_str().and_then(|id| {
            if due::family(id) {
                Some("due")
            } else {
                info_target::board_by_id(id).map(|p| p.id.as_str())
            }
        })
    {
        return Err(Error::new(
            2,
            format!(
                "Missing firmware file. Use fff flash {} <FIRMWARE>.",
                profile
            ),
        ));
    }
    due::resolve(
        &mut args.selector,
        &mut args.board,
        options,
        args.wait_for_bootloader.is_some(),
    )
    .map_err(|e| Error::from_anyhow(3, e))?;
    let backup = args
        .firmware
        .as_ref()
        .filter(|path| args.manifest.is_some() || crate::firmware::backup::is_container(path))
        .map(|path| crate::firmware::backup::load(path, args.manifest.as_deref()))
        .transpose()
        .map_err(|error| Error::from_anyhow(2, error))?;
    if let Some(backup) = &backup {
        let manifest = &backup.manifest;
        if args.offset.is_some_and(|offset| offset != manifest.offset) {
            return Err(Error::new(
                2,
                "--offset conflicts with the FFF backup manifest",
            ));
        }
        if let Some(id) = &args.board {
            boards::get(id)
                .and_then(|board| manifest.validate_board(board))
                .map_err(|error| Error::from_anyhow(2, error))?;
        } else {
            args.board = Some(manifest.board.clone());
        }
        if args.protocol.is_none() && args.probe.is_none() {
            args.protocol = Some(manifest.protocol);
        }
    }
    let board = args
        .board
        .as_deref()
        .map(boards::get)
        .transpose()
        .map_err(|error| Error::from_anyhow(2, error))?;
    let can_confirm = args.dry_run || options.can_prompt();
    let verify = args.verification();
    let mut settings = Settings {
        protocol: args
            .protocol
            .or_else(|| args.probe.as_ref().map(|_| Protocol::Swd))
            .or_else(|| args.programmer.as_ref().map(|_| Protocol::AvrProgrammer)),
        programmer: args.programmer.clone(),
        probe: args.probe.clone(),
        baud: args.baud.and_then(flash::BaudMode::fixed),
        erase: args.erase.unwrap_or_default(),
        confirmed_erase: args.yes || can_confirm,
        allow_unverified: match verify {
            VerifyMode::Auto => options.unattended || can_confirm,
            VerifyMode::Required => false,
            VerifyMode::Optional => true,
        },
        require_verify: verify == VerifyMode::Required,
        allow_inactive_firmware: false,
        allow_klipper_takeover: args.allow_klipper_takeover,
        wait: args.wait_for_bootloader.map(Duration::from_secs),
    };
    if let Some(board) = board
        && (board.protocol != Protocol::AvrProgrammer || settings.programmer.is_some())
        && (settings.protocol.is_some() || !args.selector.is_explicit())
    {
        let mut preview = settings.clone();
        preview.upload_defaults(board, None, args.erase);
        preview
            .validate(board)
            .map_err(|error| Error::from_anyhow(2, error))?;
    }
    let source = if let Some(backup) = backup {
        Source::Backup(backup)
    } else if let Some(path) = args.firmware.clone() {
        Source::File {
            path,
            offset: args.offset,
        }
    } else {
        Source::Segments(args.segment.clone())
    };
    crate::firmware::check_inputs(&source).map_err(|e| Error::from_anyhow(2, e))?;
    let request = resolve::WriteRequest::flash(&args, &source, board)
        .map_err(|e| Error::from_anyhow(2, e))?;
    let from_image = args.dry_run
        && board.is_none()
        && !args.selector.is_explicit()
        && settings.probe.is_none()
        && settings.programmer.is_none();
    let inferred = if from_image {
        request.hint.offline_profile()
    } else {
        None
    };
    let (board, device) = request.resolve(board.or(inferred), &settings, options)?;
    settings.upload_defaults(board, device.as_ref(), args.erase);
    let full_erase = settings.erase == Erase::Chip;
    let target_name = device.as_ref().map(|device| device.id.clone());
    let plan =
        Prepared::new(board, device, settings, &source).map_err(|e| Error::from_anyhow(2, e))?;
    if args.dry_run {
        let mut check = flash::FlashCheck::new(&plan).map_err(|e| Error::from_anyhow(2, e))?;
        if inferred.is_some() {
            check.plan.identity_source = "firmware";
        }
        let text = reports::flash_preview(&check, options.concise);
        return Ok(Output::new(check, text));
    }
    let selected = if args.show_device_path {
        if matches!(
            plan.protocol,
            Protocol::Swd | Protocol::Jtag | Protocol::AvrProgrammer
        ) || plan.device.as_ref().is_some_and(|d| d.location.is_none())
        {
            return Err(Error::new(
                2,
                "--show-device-path requires a direct USB connection with a known physical port.",
            ));
        }
        plan.device.clone()
    } else {
        None
    };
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
    let preflight = flash::FlashCheck::new(&plan).map_err(|e| Error::from_anyhow(2, e))?;
    if !plan.protocol.verifies_upload() && verify == VerifyMode::Auto && options.can_prompt() {
        confirm(
            options,
            progress,
            &format!(
                "{} uses {}. {}",
                board.name,
                plan.protocol.name(),
                preflight.warnings.join(" ")
            ),
            "Flash without readback",
        )?;
    }
    if full_erase && !args.yes && plan.protocol != Protocol::SamBa {
        let target = target_name.as_deref().unwrap_or(&board.id);
        confirm(
            options,
            progress,
            &format!(
                "Flashing {} ({target}) will erase the entire chip.",
                board.name
            ),
            "Erase and flash",
        )?;
    }
    let outcome = flash::execute(plan, &cancel, |p| progress.update(p));
    let mut document = match &outcome {
        Ok(report) => json!({"schema_version":2,"status":"ok","result":report}),
        Err(error) => {
            json!({"schema_version":2,"status":"error","preflight":preflight,"error":error})
        }
    };
    let mut device_path = None;
    if args.show_device_path
        && let Ok(report) = &outcome
    {
        progress.update(flash::Progress {
            stage: flash::Stage::WaitingForReconnect,
            message: "Waiting for the USB serial path".into(),
            fraction: None,
        });
        device_path = device_path::wait(&report.device, selected.as_ref(), &cancel);
        document["result"]["device_path"] = json!(device_path);
    }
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
        Verification::Unverified => "Transferred without flash readback",
    };
    if args.show_device_path && device_path.is_none() {
        let reason = if cancel.requested() {
            "device path lookup cancelled"
        } else {
            "no unique serial path appeared at the selected USB port"
        };
        return Err(Error {
            code: if cancel.requested() { 130 } else { 3 },
            message: format!("{status}, but {reason}. Check fff list before retrying."),
            details: Some(document),
        });
    }
    let text = flash_summary(&report, board, status, options.concise, device_path);
    Ok(Output {
        data: document["result"].take(),
        text: Some(text),
    })
}

fn flash_summary(
    report: &flash::Report,
    board: &Board,
    status: &str,
    concise: bool,
    device_path: Option<String>,
) -> String {
    if concise {
        return device_path.unwrap_or_else(|| {
            format!(
                "{status}: {} -> {} ({} bytes)",
                report.firmware, board.name, report.bytes_written
            )
        });
    }
    let mut text = reports::fields(
        status,
        &[
            ("Firmware", report.firmware.as_str()),
            ("Board profile", &board.id),
            ("Device ID", &report.device),
            ("Protocol", report.protocol.name()),
            ("Bytes written", &report.bytes_written.to_string()),
        ],
    );
    if let Some(path) = device_path {
        text.push('\n');
        text.push_str(&path);
    }
    text
}

fn preview_operation(
    action: flash::planner::Action,
    board: &Board,
    device: Option<&Device>,
    requested: Option<Protocol>,
) -> Result<Output, Error> {
    let plan = flash::planner::OperationPlan::resolve(
        action,
        board,
        device,
        requested,
        flash::EraseMode::Application,
    )
    .map_err(|e| Error::from_anyhow(2, e))?;
    let text = reports::fields(
        "Operation preview",
        &[
            ("Board", board.name.as_str()),
            ("Controller", board.mcu.as_str()),
            ("Protocol", plan.protocol.name()),
            ("Backend", plan.backend),
            (
                "Profile range [start, end)",
                &format!("0x{:08x}..0x{:08x}", board.flash_start, board.flash_end),
            ),
        ],
    );
    Ok(Output::new(plan, text))
}

fn external_target(
    selector: &Selector,
    board: Option<&'static Board>,
    programmer: Option<&str>,
    dry_run: bool,
) -> Result<(&'static Board, Device), Error> {
    let target = if let (Some(programmer), Some(port)) = (programmer, selector.port.as_deref()) {
        if !dry_run && port.to_str().is_some_and(|s| s.eq_ignore_ascii_case("usb")) {
            let snapshot = devices::scan().map_err(|e| Error::from_anyhow(3, e))?;
            let mut candidates = snapshot
                .into_iter()
                .filter(|d| d.programmer() == Some(programmer));
            let exact = candidates.next().ok_or_else(|| Error::new(2,"Select a qualified USB programmer port, for example usb:<bus>:<device> or usb:<serial>"))?;
            if candidates.next().is_some() {
                return Err(Error::new(
                    2,
                    "Several USB programmers match; select an exact port",
                ));
            }
            exact
        } else {
            Device::programmer_port(programmer, port)
        }
    } else {
        let snapshot = devices::scan().map_err(|e| Error::from_anyhow(3, e))?;
        let candidates = if let Some(target) =
            manual_selection(selector, &snapshot, board).map_err(|e| Error::from_anyhow(3, e))?
        {
            vec![target]
        } else {
            snapshot
        };
        let mut matches = candidates.into_iter().filter(|d| {
            d.programmer()
                .is_some_and(|p| programmer.is_none_or(|requested| requested == p))
        });
        let target = matches.next().ok_or_else(|| {
            Error::new(
                3,
                "No addressable AVR programmer found. Select --programmer and its exact --port",
            )
        })?;
        if matches.next().is_some() {
            return Err(Error::new(
                3,
                "Several AVR programmers match. Select the exact endpoint",
            ));
        }
        target
    };
    let board = programmer_profile(
        board,
        &target,
        target.programmer().expect("programmer endpoint"),
        dry_run,
    )?;
    Ok((board, target))
}

fn programmer_profile(
    board: Option<&'static Board>,
    target: &Device,
    programmer: &str,
    dry_run: bool,
) -> Result<&'static Board, Error> {
    if let Some(board) = board {
        return Ok(board);
    }
    if dry_run {
        return Err(Error::new(
            2,
            "Offline programmer previews require --board; a chip signature needs an active read",
        ));
    }
    flash::programmer_board(target, programmer, &interruptible()?)
        .map_err(|e| Error::from_anyhow(3, e))
}

fn extract_command(
    mut args: ExtractArgs,
    options: RunOptions,
    progress: &progress::Bar,
) -> Result<Output, Error> {
    let invalid = |e| Error::from_anyhow(2, e);
    if args.programmer.is_some()
        && args.selector.port.is_none()
        && !due::family(&args.target)
        && boards::get(&args.target).is_err()
    {
        args.selector.port = Some(PathBuf::from(&args.target));
    } else {
        positional_target(Some(&args.target), &mut args.selector, &mut args.board)
            .map_err(invalid)?;
    }
    due::require_usb(
        args.board.as_deref(),
        args.probe.is_some() || args.programmer.is_some(),
    )
    .map_err(invalid)?;
    due::resolve(&mut args.selector, &mut args.board, options, false).map_err(invalid)?;
    flash::extract::check_destinations(&args.output, args.manifest.as_deref()).map_err(invalid)?;
    let board = args
        .board
        .as_deref()
        .map(boards::get)
        .transpose()
        .map_err(invalid)?;
    if args.dry_run
        && !args.selector.is_explicit()
        && args.probe.is_none()
        && let Some(board) = board
    {
        return preview_operation(flash::planner::Action::Extract, board, None, args.protocol);
    }
    let snapshot = if args.programmer.is_some() {
        Vec::new()
    } else {
        devices::scan().map_err(|e| Error::from_anyhow(3, e))?
    };
    let target = if let Some(probe) = &args.probe {
        if args.selector.is_explicit()
            || args
                .protocol
                .is_some_and(|p| !matches!(p, Protocol::Swd | Protocol::Jtag))
        {
            return Err(Error::new(
                2,
                "--probe requires a board profile and SWD or JTAG",
            ));
        }
        devices::by_id(&snapshot, &format!("probe:{probe}"))
            .map_err(|e| Error::from_anyhow(3, e))?
            .clone()
    } else if args.programmer.is_some() {
        if args.protocol.is_some_and(|p| p != Protocol::AvrProgrammer) {
            return Err(Error::new(2, "--programmer requires avr-programmer"));
        }
        Device::programmer_port(
            args.programmer.as_deref().unwrap(),
            args.selector
                .port
                .as_deref()
                .ok_or_else(|| Error::new(2, "Select the AVR programmer port"))?,
        )
    } else {
        operation_target(
            &args.selector,
            &snapshot,
            board,
            Operation::Extract,
            options,
        )
        .map_err(|e| Error::from_anyhow(3, e))?
    };
    args.programmer = args
        .programmer
        .or_else(|| target.programmer().map(str::to_owned));
    let board = if let Some(programmer) = args.programmer.as_deref() {
        programmer_profile(board, &target, programmer, args.dry_run)?
    } else if let Some(board) = board {
        board
    } else {
        resolve::operation_profile(
            &target,
            Operation::Extract,
            args.protocol,
            args.baud.and_then(flash::BaudMode::fixed),
            &crate::firmware::ImageHint::Unknown,
            options,
            args.dry_run,
        )
        .map_err(invalid)?
    };
    let requested = args
        .protocol
        .or_else(|| args.probe.as_ref().map(|_| Protocol::Swd))
        .or_else(|| args.programmer.as_ref().map(|_| Protocol::AvrProgrammer));
    if args.dry_run {
        return preview_operation(
            flash::planner::Action::Extract,
            board,
            Some(&target),
            requested,
        );
    }
    let protocol = flash::extract::transport(board, &target, requested).ok_or_else(|| {
        Error::new(
            3,
            "The selected connection cannot read firmware for this board",
        )
    })?;
    let cancel = interruptible()?;
    let report = flash::extract::execute(
        flash::extract::Plan {
            board,
            target,
            protocol,
            programmer: args.programmer,
            baud: args.baud.and_then(flash::BaudMode::fixed),
            output: args.output,
            manifest: args.manifest,
        },
        &cancel,
        |p| progress.update(p),
    )
    .map_err(|e| Error::from_anyhow(if cancel.requested() { 130 } else { 3 }, e))?;
    let text = if options.concise {
        format!(
            "Extracted {} bytes from 0x{:x} to {}",
            report.bytes,
            report.address,
            report.output.display()
        )
    } else {
        reports::fields(
            "Firmware extracted",
            &[
                ("Board profile", board.id.as_str()),
                ("Output", &report.output.display().to_string()),
                ("Start address", &format!("0x{:x}", report.address)),
                ("Bytes read", &report.bytes.to_string()),
                ("SHA-256", &report.sha256),
            ],
        )
    };
    let text = if let Some(manifest) = &report.manifest {
        format!("{text}\nManifest: {}", manifest.display())
    } else {
        text
    };
    Ok(Output::new(report, text))
}

fn rename_command(
    target: &str,
    shorthand: Option<&str>,
    mut edits: crate::usb_name::Strings,
    yes: bool,
    verify: bool,
    options: RunOptions,
    progress: &progress::Bar,
) -> Result<Output, Error> {
    let mut selector = Selector::default();
    let mut board = None;
    positional_target(Some(target), &mut selector, &mut board)
        .and_then(|_| due::resolve(&mut selector, &mut board, options, false))
        .map_err(|e| Error::from_anyhow(2, e))?;
    let board = board
        .as_deref()
        .map(boards::get)
        .transpose()
        .map_err(|e| Error::from_anyhow(2, e))?;
    if board.is_some_and(|b| b.id == "arduino-due-native")
        && let Some(name) = shorthand
    {
        flash::klipper_product_name(name).map_err(|e| Error::from_anyhow(2, e))?;
    }
    let snapshot = devices::scan().map_err(|e| Error::from_anyhow(3, e))?;
    let target = operation_target(&selector, &snapshot, board, Operation::Rename, options)
        .map_err(|e| Error::from_anyhow(3, e))?;
    if verify {
        if edits == crate::usb_name::Strings::default() {
            return Err(Error::new(
                2,
                "Use --verify with --manufacturer, --product or --serial",
            ));
        }
        let live = crate::usb_name::read_current(&target).map_err(|e| Error::from_anyhow(3, e))?;
        live.check_expected(&edits).map_err(|e| Error {
            code: 3, message: e.to_string(),
            details: Some(json!({"verified": false, "changed": false, "device": target.id, "actual": live, "expected": edits})),
        })?;
        return Ok(Output::new(
            json!({"verified":true,"changed":false,"device":target.id,"actual":live}),
            format!("Verified USB descriptors for {}", target.id),
        ));
    }
    let identity = crate::usb_name::Identity::inspect(&target);
    if let Some(name) = shorthand {
        edits.product = Some(
            if identity.backend == crate::usb_name::Backend::KlipperDue {
                flash::klipper_product_name(name).map_err(|e| Error::from_anyhow(2, e))?
            } else if identity.backend == crate::usb_name::Backend::KlipperArm {
                let full = identity
                    .values
                    .product
                    .as_deref()
                    .ok_or_else(|| Error::new(2, "Missing Klipper product"))?;
                let suffix = full.rsplit(['_', '-', ' ']).next().unwrap();
                format!("{name}_{suffix}")
            } else {
                name.to_owned()
            },
        );
    }
    let next = identity
        .validate(&edits)
        .map_err(|e| Error::from_anyhow(2, e))?;
    if next == identity.values {
        let mut rows = vec![
            ("Device", target.id.clone()),
            ("Storage / access", identity.reason.clone()),
        ];
        if let (Some(vid), Some(pid)) = (target.vid, target.pid) {
            rows.push(("USB VID:PID", format!("{vid:04x}:{pid:04x}")));
        }
        for field in crate::usb_name::FIELDS {
            rows.push((
                field.label(),
                format!(
                    "{} ({})",
                    identity.values.field(field).unwrap_or("(unavailable)"),
                    if identity.writable.contains(&field) {
                        "editable"
                    } else {
                        "read-only"
                    }
                ),
            ));
        }
        let text = reports::fields(
            "USB descriptors",
            &rows
                .iter()
                .map(|(key, value)| (*key, value.as_str()))
                .collect::<Vec<_>>(),
        );
        return Ok(Output::new(
            json!({"device":target.id,"vid":target.vid,"pid":target.pid,"identity":identity,"changed":false}),
            text,
        ));
    }
    if !yes {
        let details = identity
            .review(&next)
            .into_iter()
            .map(|(field, value)| format!("{field}: {value}"))
            .collect::<Vec<_>>()
            .join("\n");
        confirm(
            options,
            progress,
            &format!("{} ({})\n{details}", target.name, target.id),
            "Update USB descriptors",
        )?;
    }
    let cancel = interruptible()?;
    let renamed = identity
        .apply(&target, &edits, &cancel, Some(UNATTENDED_TIMEOUT), |p| {
            progress.update(p)
        })
        .map_err(|e| Error::from_anyhow(if cancel.requested() { 130 } else { 3 }, e))?;
    Ok(Output::new(
        json!({"device":renamed.id,"old_name":target.name,"name":renamed.name,"serial":renamed.serial,"before":identity.values,"after":next,"verified":true,"changed":true}),
        format!(
            "Verified USB descriptors for {} ({})",
            renamed.name, renamed.id
        ),
    ))
}

fn alias_command(command: AliasCommand, concise: bool) -> Result<Output> {
    match command {
        AliasCommand::List => {
            let aliases = aliases::load()?;
            let text = if aliases.aliases.is_empty() {
                if concise {
                    "No device aliases saved.".into()
                } else {
                    reports::panel("Device aliases\nNo device aliases saved.")
                }
            } else if concise {
                aliases
                    .aliases
                    .keys()
                    .cloned()
                    .collect::<Vec<_>>()
                    .join("\n")
            } else {
                reports::table(
                    ["Alias", "Binding"],
                    aliases
                        .aliases
                        .iter()
                        .map(|(name, binding)| [name.clone(), binding.kind().to_owned()])
                        .collect(),
                )
            };
            Ok(Output::new(aliases, text))
        }
        AliasCommand::Set { name, device, host } if device.starts_with("can:") => {
            katapult::save_alias(&name, &device, host)
        }
        AliasCommand::Set { name, device, host } => {
            ensure!(host.is_none(), "--host requires a CAN device ID");
            let devices = devices::scan()?;
            let device = devices::by_id(&devices, &device)?;
            aliases::set(&name, device, &devices)?;
            let binding = aliases::load()?
                .aliases
                .remove(&name)
                .ok_or_else(|| anyhow!("Saved alias is unavailable."))?;
            Ok(Output::new(
                json!({"name": name, "binding": binding}),
                if concise {
                    format!("Saved {name} ({}).", binding.kind())
                } else {
                    reports::fields(
                        "Alias saved",
                        &[
                            ("Alias", name.as_str()),
                            ("Binding", binding.kind()),
                            ("Device ID", &device.id),
                        ],
                    )
                },
            ))
        }
        AliasCommand::Rename { old, new } => {
            aliases::rename(&old, &new)?;
            Ok(Output::new(
                json!({"name": new}),
                if concise {
                    format!("Renamed {old} to {new}.")
                } else {
                    reports::fields(
                        "Alias renamed",
                        &[("Previous alias", &old), ("New alias", &new)],
                    )
                },
            ))
        }
        AliasCommand::Remove { name } => {
            aliases::remove(&name)?;
            Ok(Output::new(
                json!({"name": name}),
                if concise {
                    format!("Removed {name}.")
                } else {
                    reports::fields("Alias removed", &[("Alias", &name)])
                },
            ))
        }
        AliasCommand::ExportUdev { name } => {
            let rule = aliases::load()?.udev_rule(&name, &devices::scan()?)?;
            Ok(Output::new(json!({"rule": rule}), rule))
        }
    }
}

fn monitor_command(
    args: MonitorArgs,
    options: RunOptions,
    progress: &mut progress::Bar,
) -> Result<(), Error> {
    monitor_stream(args, options, progress).map_err(|error| {
        error.downcast::<MonitorTimeout>().map_or_else(
            |error| Error::from_anyhow(1, error),
            |error| Error::new(124, error.to_string()),
        )
    })
}

#[derive(Debug, thiserror::Error)]
#[error("The serial monitor could not connect within {0} ms.")]
struct MonitorTimeout(u128);

fn monitor_stream(
    mut args: MonitorArgs,
    options: RunOptions,
    progress: &mut progress::Bar,
) -> Result<()> {
    use crate::monitor::{Event, Monitor, Options, Reconnect};
    let start = std::time::Instant::now();
    let timeout = args
        .timeout
        .map(Duration::from_millis)
        .or(options.unattended.then_some(UNATTENDED_TIMEOUT));
    positional_target(args.target.as_deref(), &mut args.selector, &mut args.board)?;
    // An unplugged serial port has no discovery record while --restore waits for it.
    if args.restore
        && let Some(port) = args
            .selector
            .target
            .as_deref()
            .and_then(info_target::serial_port)
    {
        args.selector.port = Some(port);
        args.selector.target = None;
    }
    due::resolve(&mut args.selector, &mut args.board, options, false)?;
    let board = args.board.as_deref().map(boards::get).transpose()?;
    let devices = devices::scan()?;
    let target = match args.selector.port.as_deref() {
        Some(port) if args.restore && args.selector.pinned.is_none() => {
            select_serial_port(&devices, port, true)?
        }
        _ => operation_target(&args.selector, &devices, board, Operation::Monitor, options)?,
    };
    let cancel = interruptible().map_err(|e| anyhow!(e.message))?;
    let defaults = Options::default();
    let format = args.serial_format();
    let monitor = Monitor::start(
        target,
        Options {
            baud: args.baud.unwrap_or(defaults.baud),
            detect_baud: args.baud.is_none(),
            reconnect: if args.restore {
                Reconnect::Device
            } else {
                Reconnect::Off
            },
            data_bits: format.data_bits,
            stop_bits: format.stop_bits,
            parity: format.parity,
            line_ending: args.line_ending,
            hex: args.hex,
            timestamps: args.timestamps,
            dtr: !args.no_dtr,
            rts: args.rts,
            allow_klipper_takeover: args.allow_klipper_takeover,
            log: args.log,
        },
    )?;
    let (tx, rx) = std::sync::mpsc::sync_channel(32);
    if !options.unattended {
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
    }
    let mut connected = false;
    let mut reconnecting = false;
    let terminal_stream =
        !options.concise && io::stdout().is_terminal() && io::stderr().is_terminal();
    let mut at_line_start = true;
    while !cancel.requested() {
        let tick = Duration::from_millis(50);
        let wait = if let Some(timeout) = timeout {
            let remaining = timeout.saturating_sub(start.elapsed());
            if remaining.is_zero() {
                if !connected {
                    return Err(MonitorTimeout(timeout.as_millis()).into());
                }
                break;
            }
            tick.min(remaining)
        } else {
            tick
        };
        while let Ok(line) = rx.try_recv() {
            monitor.send(&line)?;
        }
        match monitor.events.recv_timeout(wait) {
            Ok(Event::Data(text)) => {
                print!("{text}");
                io::stdout().flush()?;
                if !text.is_empty() {
                    at_line_start = text.ends_with('\n');
                }
            }
            Ok(Event::Connected(text)) => {
                connected = true;
                reconnecting = false;
                progress.finish();
                if !options.concise {
                    eprintln!("{}", terminal::notice("●", &text, terminal::SUCCESS));
                }
            }
            Ok(Event::Reconnecting(text)) => {
                if connected && !reconnecting {
                    if terminal_stream && !at_line_start {
                        eprintln!();
                        at_line_start = true;
                    }
                    *progress =
                        progress::Bar::start("Reconnecting serial monitor", !options.concise);
                }
                reconnecting = true;
                progress.update(flash::Progress {
                    stage: flash::Stage::Connecting,
                    message: text,
                    fraction: None,
                });
            }
            Ok(Event::Status(text)) if !options.concise => {
                progress.suspend(|| eprintln!("{}", terminal::notice("•", &text, terminal::KEY)))
            }
            Ok(Event::Status(_)) => {}
            Ok(Event::TestingBaud(_, text)) if !options.concise => {
                progress.update(flash::Progress {
                    stage: flash::Stage::Connecting,
                    message: text,
                    fraction: None,
                })
            }
            Ok(Event::TestingBaud(_, _)) => {}
            Ok(Event::Failed(text)) => bail!("{text}"),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                bail!("The serial monitor stopped unexpectedly")
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
        }
    }
    if connected && reconnecting {
        *progress = progress::Bar::default();
    }
    Ok(())
}

#[cfg(test)]
mod argument_tests {
    use super::*;
    use crate::monitor::MonitorParity;

    fn monitor(args: &[&str]) -> Result<MonitorArgs, clap::Error> {
        let cli = Cli::try_parse_from(
            ["fff", "monitor", "COM4"]
                .into_iter()
                .chain(args.iter().copied()),
        )?;
        let Some(Command::Monitor(args)) = cli.command else {
            unreachable!()
        };
        Ok(args)
    }

    #[test]
    fn monitor_format_preserves_legacy_framing_and_defaults() {
        for args in [&[][..], &["--format", "8N1"], &["--dtr"]] {
            let monitor = monitor(args).unwrap();
            assert!(!monitor.no_dtr);
            let format = monitor.serial_format();
            assert!(matches!(format.parity, MonitorParity::None));
            assert_eq!((format.data_bits, format.stop_bits), (8, 1));
        }
        for args in [
            &["--format", "7e2"][..],
            &["--data-bits", "7", "--parity", "even", "--stop-bits", "2"],
        ] {
            let format = monitor(args).unwrap().serial_format();
            assert!(matches!(format.parity, MonitorParity::Even));
            assert_eq!((format.data_bits, format.stop_bits), (7, 2));
        }
        let odd = monitor(&["--format=5O1", "--no-dtr"]).unwrap();
        assert!(odd.no_dtr && matches!(odd.serial_format().parity, MonitorParity::Odd));
        for format in ["9N1", "8X1", "8N3", "7N", "8N11", ""] {
            assert!(monitor(&["--format", format]).is_err());
        }
        for (flag, value) in [
            ("--data-bits", "7"),
            ("--parity", "none"),
            ("--stop-bits", "1"),
        ] {
            assert!(monitor(&["--format", "8N1", flag, value]).is_err());
        }
    }

    #[test]
    fn active_detection_accepts_an_explicit_positional_endpoint() {
        let cli = Cli::try_parse_from(["fff", "detect", "--active", "COM4"]).unwrap();
        assert!(
            matches!(cli.command, Some(Command::Detect {active: true, target: Some(ref t), ..}) if t == "COM4")
        );
    }
}

#[cfg(test)]
mod cancellation_tests {
    #[test]
    fn identification_and_transfer_can_share_the_signal_handler() {
        assert!(super::interruptible().is_ok());
        assert!(super::interruptible().is_ok());
    }
}
