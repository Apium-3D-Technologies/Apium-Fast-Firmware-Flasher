use std::{
    collections::BTreeSet,
    fs,
    io::{self, Stdout},
    path::{MAIN_SEPARATOR, Path, PathBuf, is_separator},
    sync::mpsc::{self, Receiver, Sender},
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, anyhow};
use crossterm::{
    cursor::{Hide, MoveTo, Show},
    event::{
        self, DisableBracketedPaste, EnableBracketedPaste, Event, KeyCode, KeyEvent, KeyEventKind,
        KeyModifiers,
    },
    execute,
    terminal::{self, ClearType, EnterAlternateScreen, LeaveAlternateScreen},
};
use ratatui::{
    Frame, Terminal,
    backend::CrosstermBackend,
    layout::{Alignment, Constraint, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span, Text},
    widgets::{
        Block, BorderType, Borders, Clear, List, ListItem, ListState, Padding, Paragraph, Wrap,
    },
};

use crate::{
    DISPLAY_NAME, VERSION,
    access::PortConflict,
    aliases,
    boards::{self, Board, Protocol},
    cli,
    devices::{self, Device, Identification, Round},
    firmware::Source,
    flash::{self, Cancel, Erase, Prepared, Progress, Settings},
};

mod bridge;
mod dashboard;
mod details;
mod extract;
mod home;
mod katapult;
mod list_search;
mod logo;
mod mcu_info;
mod navigation;
mod path_input;
mod plotter;
mod port_consent;
mod profiles;
#[cfg(feature = "showcase")]
mod showcase;
#[cfg(feature = "showcase")]
#[doc(hidden)]
pub use showcase::record_showcase;

use details::{DetailPanel, DetailRow};
use list_search::ListSearch;
use path_input::{PathInput, clean_path_label, resolve_path, visible_path};
use port_consent::PortConsent;

const ACCENT: Color = Color::Rgb(0xBA, 0x07, 0x13);
const ON_ACCENT: Color = Color::White;
const BAR_BACKGROUND: Color = ACCENT;
const BAR_SIDE_PADDING: u16 = 1;
const ACTION_KEY: Color = Color::Rgb(255, 209, 102);
const ENTER_CONFIRM: &str = "Press [ENTER] to confirm";
const ENTER_CONTINUE: &str = "Press [ENTER] to continue";
const MUTED: Color = Color::DarkGray;
const TICK: Duration = Duration::from_millis(70);
const QUIT_SHORTCUT: &str = "[Q] Quit";
const HELP_SHORTCUT: &str = "[?] Help";
const PATH_HINT: &str = "Enter a firmware path or directory.";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Screen {
    Home,
    Settings,
    Devices,
    Monitor,
    Plotter,
    Programmers,
    Diagnostics,
    McuInfo,
    Identify,
    Ports,
    Profiles,
    Files,
    Review,
    EraseReview,
    Advanced,
    Input,
    Upload,
    Result,
    Help,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Purpose {
    Erase,
    Extract,
    Flash,
    Bootloader,
    Reset,
    Monitor,
    Rename,
    McuInfo,
}

#[derive(Clone)]
enum Edit {
    Offset,
    ProgrammerPort(String),
    MonitorBaud,
    MonitorLog,
    PlotPattern,
    Baud,
    UsbName,
    Segment(PathBuf),
    ExtractFilename(PathBuf),
    SaveReport,
}

struct Entry {
    path: PathBuf,
    directory: bool,
    size: Option<u64>,
}

enum Message {
    Snapshot(Result<Vec<Device>>, Vec<String>),
    ProgrammerIdentified(u64, Result<&'static Board>),
    ProfileIdentified(u64, Result<flash::IdentityReport>),
    Prepared(u64, Result<Box<Prepared>>),
    Progress(u64, Progress),
    PortConsent(u64, PortConflict, Sender<bool>),
    MonitorStarted(u64, Result<crate::monitor::Monitor>),
    OperationFailed(u64),
    Finished(u64, Result<flash::Report, flash::Failure>),
    EraseFinished(u64, Result<flash::EraseReport, flash::Failure>),
    ExtractFinished(u64, Result<flash::extract::Report>),
    ResetFinished(u64, Result<String>),
    RenameFinished(u64, Result<Device>),
    BridgePrepared(u64, Result<Device>),
    BootFinished(u64, Result<crate::usb_name::due::Receipt>),
    Inspected(u64, Result<flash::mcu_info::Report>),
    CanInventory(u64, Result<crate::katapult::Inventory>),
    CanPreview(u64, Result<(crate::katapult::Preview, Vec<String>)>),
    CanFinished(u64, Result<crate::katapult::Report>),
}

#[derive(Default)]
struct Viewport {
    first: std::cell::Cell<usize>,
}

impl Viewport {
    fn start(&self, selected: usize, count: usize, height: usize) -> usize {
        let height = height.max(1);
        let selected = selected.min(count.saturating_sub(1));
        let first = self.first.get().clamp(
            selected.saturating_sub(height - 1),
            selected.min(count.saturating_sub(height)),
        );
        self.first.set(first);
        first
    }

    fn render_list(
        &self,
        frame: &mut Frame<'_>,
        area: Rect,
        list: List<'_>,
        selected: Option<usize>,
    ) {
        let height = panel("").inner(area).height;
        let first = self.start(selected.unwrap_or(0), list.len(), usize::from(height));
        let mut state = ListState::default()
            .with_offset(first)
            .with_selected(selected);
        frame.render_stateful_widget(list, area, &mut state);
    }
}

struct App {
    #[cfg(feature = "showcase")]
    showcase: bool,
    screen: Screen,
    purpose: Purpose,
    erase_mode: flash::EraseMode,
    erase_report: Option<flash::EraseReport>,
    extract_output: Option<PathBuf>,
    extract_report: Option<flash::extract::Report>,
    resetting: bool,
    operation: Option<u64>,
    quit_confirmation: bool,
    kill_process: bool,
    port_consent: Option<PortConsent>,
    operation_succeeded: Option<bool>,
    return_to: Screen,
    help_scroll: u16,
    profile_back: Screen,
    index: usize,
    home_index: usize,
    viewport: Viewport,
    logo_corners: logo::Corners,
    devices: Vec<Device>,
    scan_ready: bool,
    aliases: aliases::Aliases,
    round: Option<Round>,
    device: Option<Device>,
    board: Option<&'static Board>,
    // Keep firmware settings when another device uses the same profile.
    settings_board: Option<&'static Board>,
    profiles: Vec<&'static Board>,
    list_search: ListSearch,
    launch_directory: Option<PathBuf>,
    directory: Option<PathBuf>,
    files: Vec<Entry>,
    path_input: Option<PathInput>,
    segments: Vec<(u32, PathBuf)>,
    source: Option<Source>,
    offset: Option<u32>,
    settings: Settings,
    explicit_transport: bool,
    pending: u64,
    prepared: Option<Prepared>,
    edit: Option<Edit>,
    rename_identity: Option<crate::usb_name::Identity>,
    rename_edits: crate::usb_name::Strings,
    rename_field: crate::usb_name::Field,
    rename_pending: bool,
    input: PathInput,
    status: String,
    progress: Option<Progress>,
    report: Option<flash::Report>,
    last_failure: Option<flash::Failure>,
    mcu_info_result: Option<Result<DetailPanel, String>>,
    detail_max_scroll: std::cell::Cell<u16>,
    inspected_processor: Option<(Device, String)>,
    repeat_firmware: bool,
    upload_started: Option<Instant>,
    upload_elapsed: Option<Duration>,
    upload_firmware: String,
    upload_bytes: u64,
    cancel: Cancel,
    quit_after_upload: bool,
    monitor: Option<crate::monitor::Monitor>,
    monitor_resume: Option<(Device, crate::monitor::Options)>,
    monitor_buffer: crate::monitor::Buffer,
    plotter: plotter::Plotter,
    monitor_input: String,
    monitor_options: crate::monitor::Options,
    monitor_actions: bool,
    monitor_baud_menu: Option<usize>,
    klipper_owns_target: bool,
    programmers: Vec<flash::avr::Programmer>,
    diagnostics: String,
    waiting_for_access: Option<(Device, devices::AccessTransport, bool)>,
    can_wizard: Option<katapult::Wizard>,
    sender: Sender<Message>,
}

impl App {
    fn new(sender: Sender<Message>) -> Self {
        let (aliases, status) = match aliases::load() {
            Ok(aliases) => (aliases, String::new()),
            Err(error) => (
                aliases::Aliases::default(),
                format!("Could not load device names: {error:#}"),
            ),
        };
        let launch_directory = std::env::current_dir()
            .ok()
            .or_else(|| cfg!(unix).then(|| PathBuf::from("/")));
        Self::with_context(sender, aliases, status, launch_directory)
    }

    fn with_context(
        sender: Sender<Message>,
        aliases: aliases::Aliases,
        status: String,
        launch_directory: Option<PathBuf>,
    ) -> Self {
        Self {
            #[cfg(feature = "showcase")]
            showcase: false,
            screen: Screen::Home,
            purpose: Purpose::Flash,
            erase_mode: flash::EraseMode::Application,
            erase_report: None,
            extract_output: None,
            extract_report: None,
            resetting: false,
            operation: None,
            quit_confirmation: false,
            kill_process: false,
            port_consent: None,
            operation_succeeded: None,
            return_to: Screen::Home,
            help_scroll: 0,
            profile_back: Screen::Devices,
            index: 0,
            home_index: 0,
            viewport: Viewport::default(),
            logo_corners: logo::Corners::Rounded,
            devices: Vec::new(),
            scan_ready: false,
            aliases,
            round: None,
            device: None,
            board: None,
            settings_board: None,
            profiles: Vec::new(),
            list_search: ListSearch::default(),
            directory: launch_directory.clone(),
            launch_directory,
            files: Vec::new(),
            path_input: None,
            segments: Vec::new(),
            source: None,
            offset: None,
            settings: Settings {
                wait: Some(Duration::from_secs(30)),
                ..Settings::default()
            },
            monitor: None,
            monitor_resume: None,
            monitor_buffer: crate::monitor::Buffer::default(),
            plotter: plotter::Plotter::default(),
            monitor_input: String::new(),
            monitor_options: crate::monitor::Options::default(),
            monitor_actions: false,
            monitor_baud_menu: None,
            klipper_owns_target: false,
            programmers: Vec::new(),
            diagnostics: String::new(),
            waiting_for_access: None,
            can_wizard: None,
            explicit_transport: false,
            pending: 0,
            prepared: None,
            edit: None,
            rename_identity: None,
            rename_edits: Default::default(),
            rename_pending: false,
            rename_field: crate::usb_name::Field::Product,
            input: PathInput::default(),
            status,
            progress: None,
            report: None,
            last_failure: None,
            mcu_info_result: None,
            detail_max_scroll: std::cell::Cell::new(0),
            inspected_processor: None,
            repeat_firmware: false,
            upload_started: None,
            upload_elapsed: None,
            upload_firmware: String::new(),
            upload_bytes: 0,
            cancel: Cancel::default(),
            quit_after_upload: false,
            sender,
        }
    }

    fn set_screen(&mut self, screen: Screen) {
        if self.screen == Screen::Diagnostics && screen != Screen::Diagnostics {
            self.waiting_for_access = None;
        }
        self.monitor_actions = false;
        if screen != Screen::Monitor {
            self.monitor_baud_menu = None;
        }
        self.screen = screen;
        self.list_search = ListSearch::default();
        self.viewport.first.set(0);
        self.index = if screen == Screen::Home {
            self.home_index
        } else {
            0
        };
        self.path_input = None;
        self.detail_max_scroll.set(0);
        self.status.clear();
    }

    fn visible_devices(&self) -> Vec<&Device> {
        let devices = self.unfiltered_devices();
        if self.context_screen() == Screen::Devices && self.list_search.has_filter() {
            self.list_search.items(&devices).copied().collect()
        } else {
            devices
        }
    }

    fn unfiltered_devices(&self) -> Vec<&Device> {
        self.devices
            .iter()
            .filter(|device| cli::relevant(device))
            .collect()
    }

    fn list_search_visible(&self) -> bool {
        matches!(
            self.screen,
            Screen::Devices
                | Screen::Profiles
                | Screen::Programmers
                | Screen::Ports
                | Screen::Files
        ) && (self.can_wizard.is_none() || self.screen == Screen::Files)
            && !self.quit_confirmation
    }

    fn list_search_available(&self) -> bool {
        self.list_search_visible() && self.path_input.is_none() && !self.operation_active()
    }

    fn refresh_list_search(&mut self) {
        let search = &self.list_search;
        let matches = match self.context_screen() {
            Screen::Devices => search.rank(self.unfiltered_devices().into_iter().map(|device| {
                let mut fields = vec![
                    self.device_name(device),
                    device.name.clone(),
                    device.id.clone(),
                ];
                fields.extend(self.device_processor(device).map(|(mcu, _)| mcu.to_owned()));
                fields.extend(device.serial.iter().cloned());
                fields.extend(
                    device
                        .ports
                        .iter()
                        .chain(&device.serial_by_id)
                        .map(|path| path.display().to_string()),
                );
                for id in &device.board_candidates {
                    if let Ok(board) = boards::get(id) {
                        fields.extend([board.id.clone(), board.name.clone(), board.mcu.clone()]);
                    }
                }
                fields
            })),
            Screen::Profiles => {
                search.rank(self.profiles.iter().map(|board| board.search_fields()))
            }
            Screen::Programmers => search.rank(
                self.programmers
                    .iter()
                    .map(|programmer| vec![programmer.id.clone(), programmer.name.clone()]),
            ),
            Screen::Ports => search.rank(
                self.device
                    .iter()
                    .flat_map(|device| &device.ports)
                    .map(|port| vec![port.display().to_string()]),
            ),
            Screen::Files => search.rank(self.files.iter().map(|entry| {
                let name = if self.purpose == Purpose::Extract
                    && self.directory.as_ref() == Some(&entry.path)
                {
                    ".".into()
                } else {
                    file_label(&entry.path)
                };
                vec![name]
            })),
            _ => None,
        };
        self.list_search.update(matches);
    }

    fn list_search_changed(&mut self) {
        self.refresh_list_search();
        self.index = 0;
        self.viewport.first.set(0);
    }

    fn selected_file(&self) -> Option<&Entry> {
        self.files.get(self.list_search.index(self.index)?)
    }

    fn device_name(&self, device: &Device) -> String {
        let detected = self.detected_board(device);
        let name = detected.map_or(device.name.as_str(), |board| {
            if board.mcu == "sam3x8e" {
                &board.name
            } else {
                board_family_name(board)
            }
        });
        match self.aliases.labels(device).next() {
            Some((alias, "device")) => format!("{alias} · {name}"),
            Some((alias, kind)) => format!("{alias} ({kind}) · {name}"),
            None => name.into(),
        }
    }

    fn detected_board(&self, device: &Device) -> Option<&'static Board> {
        crate::detection::board(device).or_else(|| {
            if matches!(
                self.purpose,
                Purpose::Bootloader | Purpose::Reset | Purpose::McuInfo
            ) {
                crate::detection::pico_rom_profile(device)
            } else {
                None
            }
        })
    }

    fn device_processor(&self, device: &Device) -> Option<(&str, &'static str)> {
        if let Some((target, processor)) = &self.inspected_processor
            && (target.same_attachment(device)
                || (target.location.is_some()
                    && target.location == device.location
                    && target.serial.is_some()
                    && target.serial == device.serial
                    && (target.vid, target.pid) == (device.vid, device.pid)))
        {
            return Some((processor, "Chip readback"));
        }
        crate::detection::processor(device)
    }

    fn message(&mut self, message: Message) {
        match message {
            Message::PortConsent(id, conflict, reply)
                if self.operation == Some(id) && !self.cancel.requested() =>
            {
                self.index = 0;
                self.detail_max_scroll.set(0);
                self.port_consent = Some(PortConsent::new(conflict, reply));
            }
            Message::MonitorStarted(id, result) if self.operation == Some(id) => {
                self.finish_operation();
                match result {
                    Ok(monitor) if !self.cancel.requested() => {
                        self.monitor = Some(monitor);
                        self.plotter = plotter::Plotter::default();
                        self.set_screen(Screen::Monitor);
                    }
                    Ok(_) => self.set_screen(Screen::Devices),
                    Err(error) => {
                        self.set_screen(Screen::Devices);
                        self.status = format!("{error:#}");
                    }
                }
            }
            Message::ProfileIdentified(id, result) if self.operation == Some(id) => {
                self.finish_identification(result);
            }
            Message::ProgrammerIdentified(id, result) if self.operation == Some(id) => {
                self.finish_operation();
                if self.cancel.requested() {
                    self.set_screen(Screen::Devices);
                } else {
                    match result {
                        Ok(board) => self.select_board(board),
                        Err(error) => {
                            self.choose_profile(false);
                            self.status = format!(
                                "Automatic AVR identification: {error:#}. Select the exact profile."
                            );
                        }
                    }
                }
            }
            Message::CanInventory(id, result) if self.pending == id => self.can_inventory(result),
            Message::CanPreview(id, result) if self.pending == id => self.can_preview(result),
            Message::CanFinished(id, result) if self.operation == Some(id) => {
                self.can_finished(result)
            }
            Message::Inspected(id, result) if self.operation == Some(id) => {
                self.finish_mcu_info(result);
            }
            Message::ExtractFinished(id, result) if self.operation == Some(id) => {
                self.finish_operation();
                self.operation_succeeded = Some(result.is_ok());
                match result {
                    Ok(report) => {
                        self.status = "Firmware saved.".into();
                        self.extract_report = Some(report);
                    }
                    Err(_) if self.cancel.requested() => {
                        self.status = "Firmware extraction cancelled.".into();
                    }
                    Err(error) => self.status = format!("{error:#}"),
                }
            }
            Message::RenameFinished(id, result) if self.operation == Some(id) => {
                self.rename_pending = result
                    .as_ref()
                    .is_err_and(|e| e.is::<crate::usb_name::PendingVerification>());
                self.finish_operation();
                self.operation_succeeded = (!self.rename_pending).then_some(result.is_ok());
                self.status = match result {
                    Ok(device) => {
                        let name = device.name.clone();
                        self.device = Some(device);
                        format!("Verified USB descriptors for {name}")
                    }
                    Err(error) => format!("{error:#}"),
                };
            }
            Message::EraseFinished(id, result) if self.operation == Some(id) => {
                self.finish_operation();
                self.operation_succeeded = Some(result.is_ok());
                self.progress = None;
                self.upload_elapsed = self.upload_started.map(|started| started.elapsed());
                match result {
                    Ok(report) => {
                        self.status = if report.inactive_image_sha256.is_some() {
                            "Deactivation firmware installed and verified. Keep loads disconnected until tested."
                        } else { "Erase complete · verified. Reflash to use the controller." }.into();
                        self.erase_report = Some(report);
                    }
                    Err(error) => {
                        self.status.clone_from(&error.message);
                        self.last_failure = Some(error);
                    }
                }
            }
            Message::BridgePrepared(id, result) if self.operation == Some(id) => {
                self.finish_bridge_setup(result)
            }
            Message::BootFinished(id, result) if self.operation == Some(id) => {
                self.finish_operation();
                self.operation_succeeded = Some(result.is_ok());
                self.progress = None;
                self.status = match result {
                    Ok(report) => format!(
                        "Verified by readback. Backup saved to {}",
                        report.backup.display()
                    ),
                    Err(error) => format!("Bootloader failed: {error:#}"),
                };
            }
            Message::ResetFinished(id, result) if self.operation == Some(id) => {
                self.finish_operation();
                self.operation_succeeded = Some(result.is_ok());
                self.resetting = false;
                self.status = match result {
                    Ok(name) => format!("✓ Reset requested · {name}"),
                    Err(error) => format!("Reset failed: {error:#}"),
                };
            }
            Message::OperationFailed(id) if self.operation == Some(id) => {
                if self.purpose == Purpose::McuInfo {
                    self.finish_mcu_info(Err(anyhow!("MCU information read stopped unexpectedly. Reconnect the target before retrying.")));
                    return;
                }
                self.finish_operation();
                self.operation_succeeded = Some(false);
                self.monitor_resume = None;
                self.status = "Operation stopped unexpectedly. Device state is unknown; reconnect and verify it before retrying.".into();
                if self.can_wizard.is_some() {
                    self.can_finished(Err(anyhow!(self.status.clone())));
                }
            }
            Message::Snapshot(Ok(devices), detached) => {
                self.scan_ready = true;
                let previous = (self.context_screen() == Screen::Devices)
                    .then(|| {
                        self.visible_devices()
                            .get(self.index)
                            .map(|device| device.id.clone())
                    })
                    .flatten();
                self.devices = devices;
                self.resume_after_setup();
                if self.context_screen() == Screen::Devices && self.list_search.has_filter() {
                    self.refresh_list_search();
                }
                if self.context_screen() == Screen::Devices
                    && let Some(id) = previous
                    && let Some(index) = self
                        .visible_devices()
                        .iter()
                        .position(|device| device.id == id)
                {
                    self.index = index;
                }
                if self.context_screen() == Screen::Devices {
                    self.index = self
                        .index
                        .min(self.visible_devices().len().saturating_sub(1));
                }
                self.observe_verification(&detached, Instant::now());
            }
            Message::Snapshot(Err(error), _)
                if matches!(self.screen, Screen::Devices | Screen::Identify) =>
            {
                self.status = format!("Discovery failed: {error:#}");
            }
            Message::Prepared(id, result)
                if id == self.pending && self.context_screen() == Screen::Review =>
            {
                match result {
                    Ok(plan) => {
                        self.status.clear();
                        self.prepared = Some(*plan);
                    }
                    Err(error) => {
                        if let Some(issue) = error.downcast_ref::<devices::AccessIssue>()
                            && let Some(device) = self.device.clone()
                        {
                            self.wait_for_access(device, issue, true);
                        } else if error.is::<crate::firmware::MissingOffset>()
                            && self.can_edit_offset()
                        {
                            self.status = "This BIN needs a flash address. Press [O] to enter it or [ESC] to choose a file with addresses.".into();
                        } else {
                            self.status = format!("{error:#}");
                        }
                    }
                }
            }
            Message::Progress(id, progress) if self.operation == Some(id) => {
                self.status.clone_from(&progress.message);
                self.progress = Some(progress);
            }
            Message::Finished(id, result) if self.operation == Some(id) => {
                self.finish_operation();
                self.operation_succeeded = Some(result.is_ok());
                self.progress = None;
                self.upload_elapsed = self.upload_started.map(|started| started.elapsed());
                if let Some((target, mut options)) = self.monitor_resume.take()
                    && result.is_ok()
                    && !self.quit_after_upload
                {
                    options.allow_klipper_takeover = false;
                    self.monitor = crate::monitor::Monitor::start_plotting(target, options).ok();
                }
                self.status = match result {
                    Ok(report) => {
                        self.report = Some(report);
                        String::new()
                    }
                    Err(error) => {
                        let message = error.message.clone();
                        self.last_failure = Some(error);
                        message
                    }
                };
            }
            _ => {}
        }
    }

    fn wait_for_access(&mut self, device: Device, issue: &devices::AccessIssue, review: bool) {
        self.diagnostics = format!(
            "{}\n\n{}\n\nLeave this screen open. FFF will recheck the selected connection and continue when access is available.",
            device.name, issue.message
        );
        self.set_screen(Screen::Diagnostics);
        self.waiting_for_access = Some((device, issue.transport, review));
    }

    fn resume_after_setup(&mut self) {
        if self.screen != Screen::Diagnostics {
            return;
        }
        let Some((original, transport, review)) = &self.waiting_for_access else {
            return;
        };
        let mut matches = self.devices.iter().filter(|d| {
            original.same_attachment(d)
                || (original.location.is_some()
                    && d.location == original.location
                    && d.vid == original.vid
                    && d.pid == original.pid
                    && original.serial.is_some()
                    && d.serial == original.serial)
        });
        let Some(device) = matches.next() else { return };
        if matches.next().is_some()
            || device.access_issue(*transport).is_some()
            || self.device_availability(device).is_err()
        {
            return;
        }
        let review = *review;
        let device = device.clone();
        self.waiting_for_access = None;
        if review {
            self.device = Some(device);
            self.show_review();
        } else {
            self.select_device(Some(device));
        }
    }

    fn open_monitor(&mut self) {
        if self.monitor.is_some() {
            self.set_screen(Screen::Monitor);
            return;
        }
        let selected = self
            .visible_devices()
            .get(self.index)
            .map(|d| (*d).clone())
            .or_else(|| self.device.clone());
        if let Some(target) = selected {
            self.purpose = Purpose::Monitor;
            self.select_device(Some(target));
        }
    }

    fn bridge_wired(&self) -> bool {
        self.device
            .as_ref()
            .is_some_and(crate::usb_name::fff::wired)
    }

    fn start_bootloader(&mut self) {
        if self.operation_active()
            || !matches!(
                self.bridge_route(),
                Some(bridge::Route::Wired | bridge::Route::Dfu | bridge::Route::Running)
            )
        {
            return;
        }
        let Some(target) = self.device.clone() else {
            return;
        };
        let Some(board) = self.board else {
            return;
        };
        let operation = self.begin_operation();
        let cancel = self.cancel.clone();
        let wired = crate::usb_name::fff::wired(&target);
        self.upload_firmware = if wired {
            "FFF Bridge + FFF Loader"
        } else {
            "FFF Bridge"
        }
        .into();
        self.upload_bytes = if wired { 16384 } else { 12288 };
        self.spawn_operation(
            operation,
            move || {
                let boot = if crate::usb_name::fff::detected(&target).is_some() {
                    let _guard = flash::lock_connection(&target, None)?;
                    let current = target.revalidate(&devices::scan()?)?;
                    cli::due::enter_dfu(&current)?
                } else {
                    target
                };
                crate::usb_name::due::service(
                    &boot,
                    wired,
                    crate::usb_name::due::Change::Install(&board.id),
                    &cancel,
                )
            },
            Message::BootFinished,
        );
    }

    fn start_monitor(&mut self, target: Device) {
        if self.klipper_owns_target && self.screen != Screen::Review && !self.kill_process {
            self.device = Some(target);
            self.set_screen(Screen::Review);
            self.status = "Klipper owns this port. Continue to review its process or approve a temporary USB disconnect.".into();
            return;
        }
        let options = self.monitor_start_options();
        #[cfg(feature = "showcase")]
        if self.showcase {
            showcase::start_monitor(self, &target, &options);
            return;
        }
        let id = self.begin_operation();
        self.spawn_operation(
            id,
            move || crate::monitor::Monitor::start_plotting(target, options),
            Message::MonitorStarted,
        );
    }

    fn monitor_start_options(&mut self) -> crate::monitor::Options {
        let mut options = self.monitor_options.clone();
        options.reconnect = crate::monitor::Reconnect::Device;
        options.allow_klipper_takeover = std::mem::take(&mut self.settings.allow_klipper_takeover);
        options
    }

    fn poll_monitor(&mut self) {
        if let Some(monitor) = &mut self.monitor {
            for event in monitor.events.try_iter().take(128) {
                match event {
                    crate::monitor::Event::Data(text) => self.monitor_buffer.push(&text),
                    crate::monitor::Event::TestingBaud(baud, text) => {
                        self.monitor_options.baud = baud;
                        monitor.options.baud = baud;
                        self.status = text;
                    }
                    crate::monitor::Event::Status(text)
                    | crate::monitor::Event::Connected(text)
                    | crate::monitor::Event::Reconnecting(text)
                    | crate::monitor::Event::Failed(text) => self.status = text,
                }
            }
            if let Some(events) = &monitor.plot_events {
                for chunk in events.try_iter().take(128) {
                    self.plotter.data.push(chunk);
                }
            }
        }
    }

    fn open_monitor_baud_menu(&mut self) {
        self.viewport.first.set(0);
        self.monitor_baud_menu = Some(if self.monitor_options.detect_baud {
            0
        } else {
            crate::monitor::BAUD_RATES
                .iter()
                .position(|rate| *rate == self.monitor_options.baud)
                .map_or(crate::monitor::BAUD_RATES.len() + 1, |index| index + 1)
        });
    }

    fn select_monitor_baud(&mut self, index: usize) -> Result<()> {
        if index == 0 {
            let monitor = self.monitor.as_mut().context("Monitor is not running")?;
            monitor.set_auto_baud()?;
            self.monitor_options.detect_baud = true;
            self.status = "Searching for the serial baud rate".into();
        } else if let Some(&baud) = crate::monitor::BAUD_RATES.get(index - 1) {
            let monitor = self.monitor.as_mut().context("Monitor is not running")?;
            monitor.set_baud(baud)?;
            self.monitor_options.baud = baud;
            self.monitor_options.detect_baud = false;
            self.status = format!("Using {baud} baud");
        } else {
            self.monitor_baud_menu = None;
            self.start_input(Edit::MonitorBaud, self.monitor_options.baud.to_string());
            return Ok(());
        }
        self.monitor_baud_menu = None;
        Ok(())
    }

    fn detection_operation(&self) -> crate::detection::Operation {
        use crate::detection::Operation;
        match self.purpose {
            Purpose::Flash => Operation::Flash,
            Purpose::Erase => Operation::Erase,
            Purpose::Extract => Operation::Extract,
            Purpose::Reset => Operation::Reset,
            Purpose::Monitor => Operation::Monitor,
            Purpose::Bootloader => Operation::Bootloader,
            Purpose::Rename => Operation::Rename,
            Purpose::McuInfo => Operation::McuInfo,
        }
    }

    fn device_availability(&self, device: &Device) -> Result<(), String> {
        if self.purpose == Purpose::Bootloader {
            return bridge::Route::for_device(device)
                .map(|_| ())
                .ok_or_else(|| {
                    "Requires an ATmega16U2 bridge or a Due Native ISP connection.".into()
                });
        }
        if self.purpose == Purpose::McuInfo && cli::due::guidance(device).is_some() {
            return Ok(());
        }
        if self.purpose == Purpose::Rename {
            return Ok(());
        }
        crate::detection::availability(device, self.detection_operation())
    }

    fn erase_plan(&self, confirmed: bool) -> Result<flash::ErasePrepared> {
        let board = self
            .board
            .ok_or_else(|| anyhow!("Select a board profile"))?;
        let mut settings = self.settings.clone();
        settings.confirmed_erase = confirmed;
        flash::ErasePrepared::new(board, self.device.clone(), settings, self.erase_mode)
    }

    fn start_erase(&mut self) {
        if self.operation_active() {
            return;
        }
        let plan = match self.erase_plan(true) {
            Ok(plan) => plan,
            Err(error) => {
                self.status = format!("{error:#}");
                return;
            }
        };
        self.settings.allow_klipper_takeover = false;
        self.settings.allow_inactive_firmware = false;
        let operation = self.begin_operation();
        self.status = "Starting erase…".into();
        let sender = self.sender.clone();
        let cancel = self.cancel.clone();
        self.spawn_operation(
            operation,
            move || {
                flash::execute_erase(plan, &cancel, |p| {
                    let _ = sender.send(Message::Progress(operation, p));
                })
            },
            Message::EraseFinished,
        );
    }

    fn can_select_device(&self) -> bool {
        self.scan_ready
            && self
                .visible_devices()
                .get(self.index)
                .is_some_and(|d| self.device_availability(d).is_ok())
    }

    fn can_wait_for_board(&self) -> bool {
        self.purpose == Purpose::Flash
            || (self.purpose == Purpose::Erase
                && self
                    .unfiltered_devices()
                    .iter()
                    .all(|d| self.device_availability(d).is_err()))
    }

    fn can_confirm_device(&self) -> bool {
        self.device.as_ref().is_some_and(|target| {
            self.devices
                .iter()
                .any(|device| target.same_attachment(device))
        })
    }

    fn can_flash_monitor(&self) -> bool {
        self.monitor.as_ref().is_some_and(|monitor| {
            crate::monitor::restore_target(&monitor.target, &self.devices).is_some()
        })
    }

    fn can_edit_offset(&self) -> bool {
        matches!(&self.source, Some(Source::File { path, .. }) if is_raw_binary(path))
    }

    fn can_edit_baud(&self) -> bool {
        self.board.is_some_and(|board| {
            self.settings
                .protocol
                .unwrap_or(board.protocol)
                .accepts_baud()
        })
    }

    fn can_toggle_erase(&self) -> bool {
        self.board.is_some_and(|board| {
            board.chip_erase
                && !matches!(
                    self.settings.protocol.unwrap_or(board.protocol),
                    Protocol::SamBa | Protocol::AvrProgrammer | Protocol::Swd | Protocol::Jtag
                )
        })
    }

    fn begin_verification(&mut self) {
        if !self.can_select_device() {
            return;
        }
        let Some(device) = self
            .visible_devices()
            .get(self.index)
            .map(|device| (*device).clone())
        else {
            self.status = "Connect a device before selecting it.".into();
            return;
        };
        self.device = Some(device);
        self.board = None;
        self.set_screen(Screen::Identify);
        self.restart_verification(Instant::now());
    }

    fn restart_verification(&mut self, now: Instant) {
        let mut baseline = self.devices.clone();
        if let Some(target) = self.device.as_ref()
            && !baseline.iter().any(|device| device.id == target.id)
        {
            baseline.push(target.clone());
        }
        self.round = Some(Round::new(&baseline, BTreeSet::new(), now));
    }

    fn observe_verification(&mut self, detached: &[String], now: Instant) {
        let Some(round) = self.round.as_mut() else {
            return;
        };
        let Some(target) = self.device.as_ref() else {
            return;
        };
        round.note_removals(detached, now);
        match round.observe(&self.devices, now) {
            Identification::Pending => {}
            Identification::Selected(device) if device.id == target.id => {
                let same_usb_identity = target.vid == device.vid
                    && target.pid == device.pid
                    && (target.serial.is_none() || target.serial == device.serial);
                if same_usb_identity {
                    let device = device.clone();
                    self.round = None;
                    self.select_device(Some(device));
                } else {
                    self.round = None;
                    self.set_screen(Screen::Devices);
                    self.status = "The selected USB port now has a different device. Select the target again.".into();
                }
            }
            Identification::Selected(_) | Identification::Repeat(_) => {
                self.status = "Several devices changed. Reconnect this board only.".into();
                self.restart_verification(now);
            }
            Identification::TimedOut => {
                self.round = None;
                self.status = "Timed out waiting for the board to reconnect.".into();
            }
        }
    }

    fn confirm_selected_device(&mut self) {
        let Some(target) = self.device.as_ref() else {
            return;
        };
        if let Some(device) = self
            .devices
            .iter()
            .find(|device| target.same_attachment(device))
        {
            let device = device.clone();
            self.round = None;
            self.select_device(Some(device));
        } else {
            self.status = "The connection changed. Reconnect the same board to verify it.".into();
        }
    }

    fn select_device(&mut self, device: Option<Device>) {
        self.explicit_transport = false;
        self.settings.protocol = None;
        self.settings.allow_klipper_takeover = false;
        self.settings.allow_inactive_firmware = false;
        self.klipper_owns_target = self.check_klipper_owner(device.as_ref());
        self.device = device;
        self.board = None;
        if self.purpose == Purpose::Bootloader {
            self.select_bridge();
            return;
        }
        if let Some(target) = self.device.as_ref()
            && let Some(programmer) = target.programmer().map(str::to_owned)
        {
            let target = target.clone();
            self.settings.programmer = Some(programmer.clone());
            self.settings.protocol = Some(Protocol::AvrProgrammer);
            let id = self.begin_operation();
            let cancel = self.cancel.clone();
            self.status = "Reading AVR signature".into();
            self.spawn_operation(
                id,
                move || flash::programmer_board(&target, &programmer, &cancel),
                Message::ProgrammerIdentified,
            );
            return;
        }
        self.settings.programmer = None;
        if self
            .device
            .as_ref()
            .is_some_and(|device| device.ports.len() > 1)
        {
            self.set_screen(Screen::Ports);
        } else if self.purpose == Purpose::Monitor {
            if let Some(target) = self.device.clone() {
                self.start_monitor(target);
            }
        } else if self.purpose == Purpose::McuInfo {
            self.select_mcu_info_target();
        } else {
            self.choose_profile(true);
        }
    }

    fn check_klipper_owner(&self, device: Option<&Device>) -> bool {
        !self.is_showcase() && device.is_some_and(crate::access::is_klipper_owned)
    }

    fn is_showcase(&self) -> bool {
        #[cfg(feature = "showcase")]
        {
            self.showcase
        }
        #[cfg(not(feature = "showcase"))]
        {
            false
        }
    }

    fn choose_profile(&mut self, use_detection: bool) {
        self.profile_back = match self.screen {
            Screen::Advanced | Screen::McuInfo => self.screen,
            _ => Screen::Devices,
        };
        let known = self
            .device
            .as_ref()
            .map(|device| device.board_candidates.as_slice())
            .unwrap_or_default();
        let operation = self.detection_operation();
        let profiles: Vec<_> = if let Some(device) = &self.device {
            let candidates = flash::planner::Profiles::connected(device, operation, None);
            if use_detection && let Some(board) = candidates.automatic {
                self.select_board(board);
                return;
            }
            candidates.choices
        } else {
            boards::all()
                .iter()
                .filter(|b| {
                    b.supports(Protocol::Stm32Dfu)
                        || b.supports(Protocol::Picoboot)
                        || (self.purpose == Purpose::Flash
                            && (b.reset == crate::boards::Reset::DueNative
                                || matches!(b.protocol, Protocol::Uf2 | Protocol::ArduinoDfu)))
                })
                .collect()
        };
        self.profiles = profiles;
        if self.profiles.is_empty() {
            self.set_screen(self.profile_back);
            self.status = "No profile matches this connection. Use a supported serial or USB bootloader endpoint.".into();
        } else {
            let shared_bootsel = known.len() > 1
                && self
                    .device
                    .as_ref()
                    .is_some_and(|device| device.boot_protocol == Some(Protocol::Uf2));
            self.set_screen(Screen::Profiles);
            if shared_bootsel {
                self.status = "Shared BOOTSEL ID. Choose your board.".into();
            } else if self.device.is_none() {
                self.status =
                    "Select the exact board. Connect it in bootloader mode when prompted.".into();
            }
        }
    }

    fn profile_protocol(&self, board: &Board) -> Protocol {
        if self.purpose == Purpose::Extract
            && let Some(device) = &self.device
            && let Some(protocol) = self.extract_protocol(board, device)
        {
            return protocol;
        }
        let manual_dfu = self.device.is_none() && board.supports(Protocol::Stm32Dfu);
        crate::detection::transport(
            board,
            self.device.as_ref(),
            manual_dfu.then_some(Protocol::Stm32Dfu),
        )
    }

    fn select_board(&mut self, board: &'static Board) {
        if self.operation_active() {
            return;
        }
        if self.purpose == Purpose::McuInfo {
            if self.profile_back == Screen::McuInfo && self.can_choose_mcu_serial() {
                self.settings.protocol = None;
            }
            self.board = Some(board);
            self.start_mcu_info();
            return;
        }
        if self.purpose == Purpose::Bootloader {
            self.board = Some(board);
            self.prepared = None;
            self.report = None;
            self.set_screen(Screen::Review);
            return;
        }
        if self.purpose == Purpose::Reset {
            self.board = Some(board);
            self.set_screen(Screen::Review);
            return;
        }
        if self.purpose == Purpose::Extract {
            let Some(protocol) = self
                .device
                .as_ref()
                .and_then(|d| self.extract_protocol(board, d))
            else {
                self.status = "Select a readable connection for this controller.".into();
                return;
            };
            self.board = Some(board);
            self.settings.protocol = Some(protocol);
            self.open_firmware_explorer();
            return;
        }
        let protocol = self.profile_protocol(board);
        if self.settings_board.map(|previous| &previous.id) != Some(&board.id) {
            self.source = None;
            self.segments.clear();
            self.settings.baud = None;
            self.offset = None;
        }
        self.settings_board = Some(board);
        self.explicit_transport = false;
        self.settings.protocol = Some(protocol);
        self.settings.require_verify = false;
        self.settings.allow_unverified = false;
        if protocol != Protocol::AvrProgrammer {
            self.settings.programmer = None;
        }
        self.board = Some(board);
        if !self.can_edit_baud() {
            self.settings.baud = None;
        }
        self.settings
            .upload_defaults(board, self.device.as_ref(), None);
        self.settings.confirmed_erase = self.settings.erase == Erase::Chip;
        if self.purpose == Purpose::Erase {
            self.erase_mode = board.erase_default;
            self.erase_report = None;
            self.settings.confirmed_erase = false;
            self.set_screen(Screen::EraseReview);
            return;
        }
        if std::mem::take(&mut self.repeat_firmware) && self.source.is_some() {
            self.show_review();
            return;
        }
        self.open_firmware_explorer();
    }

    fn open_firmware_explorer(&mut self) {
        self.set_screen(Screen::Files);
        self.files.clear();
        #[cfg(feature = "showcase")]
        if self.showcase {
            showcase::list_firmware(self);
            return;
        }
        self.directory.clone_from(&self.launch_directory);
        if let Some(directory) = self.directory.clone() {
            self.load_directory(directory);
        } else {
            #[cfg(windows)]
            self.show_drives();
        }
    }

    fn start_reset(&mut self) {
        let (Some(board), Some(target)) = (self.board, self.device.clone()) else {
            return;
        };
        let operation = self.begin_operation();
        self.resetting = true;
        self.status = format!("Resetting {}…", board.name);
        let cancel = self.cancel.clone();
        let sender = self.sender.clone();
        self.spawn_operation(
            operation,
            move || {
                flash::reset::execute(board, &target, &cancel, |progress| {
                    let _ = sender.send(Message::Progress(operation, progress));
                })
                .map(|()| board.name.clone())
            },
            Message::ResetFinished,
        );
    }

    fn load_directory(&mut self, directory: PathBuf) -> bool {
        let result = fs::read_dir(&directory);
        match result {
            Ok(entries) => {
                let protocol = self
                    .board
                    .map(|board| self.settings.protocol.unwrap_or(board.protocol));
                let extracting = self.purpose == Purpose::Extract;
                self.files = entries
                    .flatten()
                    .filter_map(|entry| {
                        let path = entry.path();
                        let metadata = fs::metadata(&path).ok()?;
                        if metadata.is_dir() {
                            return Some(Entry {
                                path,
                                directory: true,
                                size: None,
                            });
                        }
                        (!extracting && eligible_firmware(&path, protocol) && metadata.is_file())
                            .then_some(Entry {
                                path,
                                directory: false,
                                size: Some(metadata.len()),
                            })
                    })
                    .collect();
                self.files.sort_by(|left, right| {
                    right
                        .directory
                        .cmp(&left.directory)
                        .then_with(|| left.path.cmp(&right.path))
                });
                if extracting {
                    self.files.insert(
                        0,
                        Entry {
                            path: directory.clone(),
                            directory: true,
                            size: None,
                        },
                    );
                }
                self.directory = Some(directory);
                self.set_screen(Screen::Files);
                self.status = self.file_hint().into();
                true
            }
            Err(error) => {
                self.status = format!("Could not open {}: {error}", directory.display());
                false
            }
        }
    }

    #[cfg(windows)]
    fn show_drives(&mut self) {
        use windows_sys::Win32::Storage::FileSystem::GetLogicalDrives;

        let drives = unsafe { GetLogicalDrives() };
        self.files = (0..26)
            .filter(|index| drives & (1 << index) != 0)
            .map(|index| Entry {
                path: PathBuf::from(format!("{}:\\", char::from(b'A' + index))),
                directory: true,
                size: None,
            })
            .collect();
        self.directory = None;
        self.set_screen(Screen::Files);
        self.status = "Select a drive or enter an absolute path.".into();
    }

    fn open_parent(&mut self) {
        let Some(previous) = self.directory.clone() else {
            return;
        };
        if let Some(parent) = previous.parent() {
            if !self.load_directory(parent.to_owned()) {
                return;
            }
        } else {
            #[cfg(windows)]
            self.show_drives();
            #[cfg(not(windows))]
            return;
        }
        if let Some(index) = self.files.iter().position(|entry| entry.path == previous) {
            self.index = index;
        }
    }

    fn open_selected(&mut self, include_files: bool) {
        if let Some(entry) = self.selected_file() {
            if entry.directory {
                if include_files && self.purpose == Purpose::Extract {
                    self.prompt_extract_name(entry.path.clone());
                } else if self.directory.as_ref() != Some(&entry.path) {
                    self.load_directory(entry.path.clone());
                }
            } else if include_files {
                self.select_file(entry.path.clone());
            }
        }
    }

    fn select_file(&mut self, path: PathBuf) {
        if self.can_wizard.is_some() {
            self.can_select_file(path);
            return;
        }
        if !matches!(&self.source, Some(Source::File { path: previous, .. }) if *previous == path) {
            self.offset = None;
        }
        self.source = Some(Source::File {
            path,
            offset: self.offset,
        });
        self.show_review();
    }

    fn file_hint(&self) -> &'static str {
        if let Some(wizard) = &self.can_wizard {
            wizard.file_hint()
        } else if self.purpose == Purpose::Extract {
            "Choose a destination folder or enter a new file path."
        } else {
            match self.settings.protocol {
                Some(Protocol::Esp) => {
                    "Choose a BIN, flasher_args.json or FFF backup. Use [+] for separate BIN files."
                }
                Some(Protocol::Uf2) => "Choose a UF2 image for this board.",
                Some(Protocol::Picoboot) => "Choose a UF2, BIN, HEX, ELF or FFF backup.",
                _ => "Choose a BIN, HEX, ELF or FFF backup.",
            }
        }
    }

    fn path_hint(&self) -> &'static str {
        if self.purpose == Purpose::Extract {
            "Enter a destination folder or a new file path."
        } else {
            PATH_HINT
        }
    }

    fn focus_path(&mut self) {
        self.list_search.focused = false;
        let mut value = self.directory.as_deref().map_or_else(String::new, |path| {
            clean_path_label(&path.to_string_lossy())
        });
        if !value.is_empty() && !value.ends_with(is_separator) {
            value.push(MAIN_SEPARATOR);
        }
        self.path_input = Some(PathInput::new(value));
        self.status = self.path_hint().into();
    }

    fn path_key(&mut self, key: KeyEvent) {
        let path_hint = self.path_hint();
        let extracting = self.purpose == Purpose::Extract;
        let Some(input) = self.path_input.as_mut() else {
            return;
        };
        let protocol = self
            .board
            .map(|board| self.settings.protocol.unwrap_or(board.protocol));
        let code = if key.code == KeyCode::Tab && key.modifiers.contains(KeyModifiers::SHIFT) {
            KeyCode::BackTab
        } else {
            key.code
        };
        match code {
            KeyCode::BackTab => {
                self.path_input = None;
                self.status = self.file_hint().into();
            }
            KeyCode::Tab => {
                self.status = match input.complete(self.directory.as_deref(), |path| {
                    !extracting && eligible_firmware(path, protocol)
                }) {
                    Ok(status) if status.is_empty() => path_hint.into(),
                    Ok(status) => status,
                    Err(error) => format!("{error:#}"),
                };
            }
            KeyCode::Enter if key.kind == KeyEventKind::Press => {
                let directory_only = input.value.ends_with(is_separator);
                if extracting && input.value.is_empty() {
                    self.status = path_hint.into();
                    return;
                }
                let path = match resolve_path(self.directory.as_deref(), &input.value) {
                    Ok(path) => path,
                    Err(error) => {
                        self.status = format!("{error:#}");
                        return;
                    }
                };
                if extracting {
                    if path.is_dir() {
                        self.prompt_extract_name(path);
                    } else if directory_only {
                        self.status = format!("Folder {} does not exist.", path.display());
                    } else if let Err(error) = self.choose_extract_output(path) {
                        self.status = format!("{error:#}");
                    }
                    return;
                }
                match fs::metadata(&path) {
                    Ok(metadata) if metadata.is_dir() => {
                        self.load_directory(path);
                    }
                    Ok(metadata) if metadata.is_file() && eligible_firmware(&path, protocol) => {
                        self.select_file(path);
                    }
                    Ok(_) => {
                        self.status =
                            "Select a directory or a firmware image supported by this board.".into()
                    }
                    Err(error) => {
                        self.status = format!("Could not open {}: {error}", path.display())
                    }
                }
            }
            _ => {
                input.edit(key);
                self.status = path_hint.into();
            }
        }
    }

    fn show_review(&mut self) {
        let Some(board) = self.board else { return };
        let Some(source) = self.source.as_mut() else {
            return;
        };
        if let Source::File { path, offset } = source {
            *offset = self.offset.filter(|_| is_raw_binary(path));
        }
        let source = source.clone();
        let device = self.device.clone();
        let mut settings = self.settings.clone();
        // Preparation is read-only. Enter on the review screen confirms the upload.
        if settings.protocol == Some(Protocol::Picoboot) && !self.explicit_transport {
            settings.protocol = None;
        }
        // The review explicitly asks for confirmation without readback on these transports.
        settings.allow_unverified = settings.protocol.is_some_and(|p| !p.verifies_upload());
        settings.confirmed_erase = settings.erase == Erase::Chip;
        let sender = self.sender.clone();
        self.pending = self.pending.wrapping_add(1);
        let id = self.pending;
        self.prepared = None;
        self.set_screen(Screen::Review);
        self.status = "Validating firmware…".into();
        #[cfg(feature = "showcase")]
        if self.showcase {
            let plan = showcase::prepare_firmware(board, device, settings, &source);
            self.message(Message::Prepared(id, plan.map(Box::new)));
            return;
        }
        thread::spawn(move || {
            let _ = sender.send(Message::Prepared(
                id,
                Prepared::new(board, device, settings, &source).map(Box::new),
            ));
        });
    }

    fn start_upload(&mut self) {
        if self.operation_active() {
            return;
        }
        let Some(prepared) = self.prepared.take() else {
            return;
        };
        self.settings.allow_klipper_takeover = false;
        self.settings.protocol = Some(prepared.protocol);
        self.upload_firmware = prepared.firmware.name.clone();
        self.upload_bytes = prepared
            .firmware
            .segments
            .iter()
            .map(|segment| segment.data.len() as u64)
            .sum();
        let operation = self.begin_operation();
        self.status = "Starting upload…".into();
        let cancel = self.cancel.clone();
        let sender = self.sender.clone();
        self.spawn_operation(
            operation,
            move || {
                flash::execute(prepared, &cancel, |progress| {
                    let _ = sender.send(Message::Progress(operation, progress));
                })
            },
            Message::Finished,
        );
    }

    fn start_input(&mut self, edit: Edit, value: String) {
        self.return_to = self.screen;
        self.set_screen(Screen::Input);
        self.edit = Some(edit);
        self.input = PathInput::at_end(value);
    }

    fn apply_input(&mut self) -> Result<()> {
        let input = self.input.value.trim();
        let edit = self
            .edit
            .clone()
            .ok_or_else(|| anyhow!("No field selected."))?;
        match edit {
            Edit::Offset => {
                self.offset = if input.is_empty() {
                    None
                } else {
                    Some(cli::parse_address(input).map_err(anyhow::Error::msg)?)
                };
                if self.return_to == Screen::Review {
                    self.show_review();
                } else {
                    self.set_screen(Screen::Advanced);
                }
            }
            Edit::Baud => {
                self.settings.baud = if input.is_empty() {
                    None
                } else {
                    let number: u32 = input
                        .parse()
                        .map_err(|_| anyhow!("Enter a positive baud rate."))?;
                    if number == 0 {
                        return Err(anyhow!("Enter a positive baud rate."));
                    }
                    Some(number)
                };
                self.set_screen(Screen::Advanced);
            }
            Edit::UsbName => {
                self.save_usb_input();
                let identity = self
                    .rename_identity
                    .as_ref()
                    .context("Select a USB device")?;
                let next = identity.validate(&self.rename_edits)?;
                anyhow::ensure!(next != identity.values, "No USB descriptors have changed.");
                self.set_screen(Screen::Review);
            }
            Edit::ProgrammerPort(programmer) => {
                anyhow::ensure!(!input.is_empty(), "Enter a programmer port");
                let device = Device::programmer_port(&programmer, Path::new(input));
                self.settings.programmer = Some(programmer.clone());
                self.settings.protocol = Some(Protocol::AvrProgrammer);
                self.select_device(Some(device));
            }
            Edit::MonitorBaud => {
                let baud = input.parse::<u32>()?;
                anyhow::ensure!(baud > 0, "Baud must be positive");
                self.monitor_options.baud = baud;
                self.monitor_options.detect_baud = false;
                if let Some(monitor) = self.monitor.as_mut() {
                    monitor.set_baud(baud)?;
                }
                self.set_screen(Screen::Monitor);
            }
            Edit::MonitorLog => {
                self.monitor_options.log = if input.is_empty() {
                    None
                } else {
                    Some(PathBuf::from(input))
                };
                if let Some(monitor) = self.monitor.as_mut() {
                    monitor.set_log(self.monitor_options.log.clone())?;
                }
                self.set_screen(Screen::Monitor);
            }
            Edit::PlotPattern => {
                self.plotter.set_pattern(input)?;
                self.set_screen(Screen::Plotter);
            }
            Edit::Segment(path) => {
                let address = cli::parse_address(input).map_err(anyhow::Error::msg)?;
                anyhow::ensure!(
                    address.is_multiple_of(4096),
                    "ESP addresses must be aligned to 4 KiB."
                );
                if let Some((_, existing)) = self
                    .segments
                    .iter()
                    .find(|(existing, _)| *existing == address)
                {
                    return Err(anyhow!(
                        "0x{address:08x} is already assigned to {}. Choose another address or clear the list with [ESC], then [X].",
                        file_label(existing)
                    ));
                }
                self.segments.push((address, path));
                self.set_screen(Screen::Files);
                self.status = format!(
                    "Added 0x{address:08x}. {} selected. Press [+] to add another or [F] to review.",
                    self.segments.len()
                );
            }
            Edit::ExtractFilename(directory) => {
                let name = input.to_owned();
                self.confirm_extract_name(&directory, &name)?;
            }
            Edit::SaveReport => {
                let report = self
                    .operation_report()
                    .ok_or_else(|| anyhow!("There is no operation result to save"))?;
                anyhow::ensure!(!input.is_empty(), "Enter a report file path");
                let path = resolve_path(self.directory.as_deref(), input)?;
                cli::save_report(&path, &report)?;
                self.set_screen(Screen::Result);
                self.status = format!("Saved report to {}", path.display());
            }
        }
        self.edit = None;
        Ok(())
    }

    fn key(&mut self, key: KeyEvent) -> bool {
        if !matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat) {
            return false;
        }
        if key.kind == KeyEventKind::Repeat
            && !(matches!(
                key.code,
                KeyCode::Up
                    | KeyCode::Down
                    | KeyCode::PageUp
                    | KeyCode::PageDown
                    | KeyCode::Left
                    | KeyCode::Right
                    | KeyCode::Home
                    | KeyCode::End
                    | KeyCode::Backspace
                    | KeyCode::Delete
            ) || (self.text_entry_active() && matches!(key.code, KeyCode::Char(_))))
        {
            return false;
        }
        let modifiers = key.modifiers - KeyModifiers::SHIFT;
        let plain = modifiers.is_empty();
        let control = modifiers == KeyModifiers::CONTROL;
        if let Some(consent) = &mut self.port_consent {
            if let Some(answer) = consent.selection.handle(key)
                && let Some(consent) = self.port_consent.take()
            {
                let _ = consent.reply.send(answer);
                self.index = 0;
            } else if plain && matches!(key.code, KeyCode::PageUp | KeyCode::PageDown) {
                self.scroll_details(key.code);
            }
            return false;
        }
        if self.quit_confirmation {
            if plain && key.kind == KeyEventKind::Press {
                match key.code {
                    KeyCode::Enter => {
                        self.quit_confirmation = false;
                        self.quit_after_upload = true;
                        self.cancel.request();
                    }
                    KeyCode::Esc => self.quit_confirmation = false,
                    _ => {}
                }
            }
            return false;
        }
        if self.list_search_available() {
            let before = self.list_search.query().to_owned();
            if self.list_search.key(key) {
                if self.list_search.query() != before {
                    self.list_search_changed();
                }
                return false;
            }
        }
        if !matches!(self.screen, Screen::Files | Screen::Help)
            && let Some(wizard) = &mut self.can_wizard
            && wizard.search_key(key)
        {
            return false;
        }
        let quit = (control && matches!(key.code, KeyCode::Char('q' | 'Q' | 'c' | 'C')))
            || (plain && !self.text_entry_active() && matches!(key.code, KeyCode::Char('q' | 'Q')));
        if quit && key.kind == KeyEventKind::Press {
            if self.operation_active() {
                if !self.quit_after_upload {
                    self.quit_confirmation = true;
                }
                return false;
            }
            return true;
        }
        if !plain
            && (matches!(
                key.code,
                KeyCode::Enter | KeyCode::Esc | KeyCode::Tab | KeyCode::BackTab
            ) || (!self.text_entry_active() && self.screen != Screen::Monitor))
        {
            return false;
        }
        if self.screen == Screen::Help {
            let limit = self.detail_max_scroll.get();
            self.help_scroll = self.help_scroll.min(limit);
            match key.code {
                KeyCode::Esc | KeyCode::Char('?') => self.go_back(),
                KeyCode::Up => self.help_scroll = self.help_scroll.saturating_sub(1),
                KeyCode::Down => self.help_scroll = self.help_scroll.saturating_add(1).min(limit),
                KeyCode::PageUp => self.help_scroll = self.help_scroll.saturating_sub(8),
                KeyCode::PageDown => {
                    self.help_scroll = self.help_scroll.saturating_add(8).min(limit)
                }
                KeyCode::Home => self.help_scroll = 0,
                KeyCode::End => self.help_scroll = limit,
                _ => {}
            }
            return false;
        }
        if plain && key.code == KeyCode::Char('?') && self.help_available() {
            self.help_scroll = 0;
            self.detail_max_scroll.set(0);
            self.return_to = self.screen;
            self.screen = Screen::Help;
            return false;
        }
        if self.screen == Screen::Monitor
            && let Some(index) = self.monitor_baud_menu
            && key.code != KeyCode::Tab
        {
            let last = crate::monitor::BAUD_RATES.len() + 1;
            match key.code {
                KeyCode::Up => self.monitor_baud_menu = Some(index.saturating_sub(1)),
                KeyCode::Down => self.monitor_baud_menu = Some((index + 1).min(last)),
                KeyCode::PageUp => self.monitor_baud_menu = Some(index.saturating_sub(8)),
                KeyCode::PageDown => self.monitor_baud_menu = Some((index + 8).min(last)),
                KeyCode::Home => self.monitor_baud_menu = Some(0),
                KeyCode::End => self.monitor_baud_menu = Some(last),
                KeyCode::Enter => {
                    if let Err(error) = self.select_monitor_baud(index) {
                        self.status = format!("{error:#}");
                    }
                }
                KeyCode::Esc | KeyCode::F(2) => self.monitor_baud_menu = None,
                KeyCode::Char('b' | 'B') if control => self.monitor_baud_menu = None,
                _ => {}
            }
            return false;
        }
        if self.can_wizard.is_some() && self.screen != Screen::Files {
            self.can_key(key);
            return false;
        }
        if self.can_wizard.is_some()
            && self.screen == Screen::Files
            && key.code == KeyCode::Esc
            && self.path_input.is_none()
        {
            self.can_back_from_files();
            return false;
        }
        if self.screen == Screen::Devices
            && self.purpose == Purpose::Flash
            && matches!(key.code, KeyCode::Char('c' | 'C'))
        {
            self.open_can();
            return false;
        }
        if key.code == KeyCode::Esc {
            if self.screen == Screen::Monitor && std::mem::take(&mut self.monitor_actions) {
                return false;
            }
            if self.operation_active() {
                if matches!(self.purpose, Purpose::McuInfo | Purpose::Extract)
                    || self.waiting_for_reconnect()
                    || self
                        .progress
                        .as_ref()
                        .is_some_and(|p| p.stage == flash::Stage::WaitingForBootloader)
                {
                    self.cancel.request();
                }
            } else {
                self.go_back();
            }
            return false;
        }
        if self.operation_active() {
            return false;
        }
        if self.screen == Screen::Monitor {
            let shortcut =
                key.kind == KeyEventKind::Press && ((self.monitor_actions && plain) || control);
            match (key.code, shortcut) {
                (KeyCode::Tab | KeyCode::F(6), _) => self.switch_serial_view(Screen::Plotter),
                (KeyCode::Down, _) if plain => self.monitor_actions = true,
                (KeyCode::F(2), _) | (KeyCode::Char('b' | 'B'), true) => {
                    self.monitor_actions = false;
                    self.open_monitor_baud_menu();
                }
                (KeyCode::F(3), _) | (KeyCode::Char('x' | 'X'), true) => {
                    self.monitor_actions = false;
                    self.monitor_options.hex = !self.monitor_options.hex;
                    if let Some(monitor) = self.monitor.as_mut()
                        && let Err(error) = monitor.set_hex(self.monitor_options.hex)
                    {
                        self.status = error.to_string();
                    }
                }
                (KeyCode::F(4), _) | (KeyCode::Char('l' | 'L'), true) => {
                    self.start_input(Edit::MonitorLog, String::new());
                }
                (KeyCode::F(5), _) | (KeyCode::Char('f' | 'F'), true)
                    if self.can_flash_monitor() =>
                {
                    if let Some(mut monitor) = self.monitor.take() {
                        let target = monitor.target.clone();
                        let options = monitor.options.clone();
                        monitor.stop();
                        let current = crate::monitor::restore_target(&target, &self.devices);
                        if let Some(current) = current {
                            self.purpose = Purpose::Flash;
                            self.monitor_resume = Some((current.clone(), options));
                            self.select_device(Some(current));
                        } else {
                            self.set_screen(Screen::Devices);
                            self.status =
                                "The monitored board is missing. Reconnect it before uploading."
                                    .into();
                        }
                    }
                }
                (KeyCode::Enter, _) if !self.monitor_actions => {
                    if let Some(monitor) = &self.monitor {
                        if let Err(e) = monitor.send(&self.monitor_input) {
                            self.status = e.to_string();
                        } else {
                            self.monitor_input.clear();
                        }
                    }
                }
                (KeyCode::Backspace, _) if !self.monitor_actions => {
                    self.monitor_input.pop();
                }
                (KeyCode::Char(c), false)
                    if !self.monitor_actions
                        && (plain || modifiers == (KeyModifiers::CONTROL | KeyModifiers::ALT))
                        && !c.is_control()
                        && self.monitor_input.len() < 8192 =>
                {
                    self.monitor_input.push(c);
                }
                _ => {}
            }
            return false;
        }
        if self.path_input.is_some() {
            self.path_key(key);
            return false;
        }
        if self.screen == Screen::Input {
            if key.code == KeyCode::Enter {
                if let Err(error) = self.apply_input() {
                    self.status = format!("{error:#}");
                }
            } else if matches!(self.edit, Some(Edit::UsbName)) && key.code == KeyCode::Tab {
                self.next_usb_field();
            } else if !matches!(self.edit, Some(Edit::UsbName)) || self.editable_usb_field() {
                self.input.edit(key);
            }
            return false;
        }
        if self.screen == Screen::Plotter {
            self.plotter_key(key.code);
            return false;
        }
        if self.screen == Screen::EraseReview && matches!(key.code, KeyCode::Up | KeyCode::Down) {
            self.select_erase_mode(if key.code == KeyCode::Up {
                flash::EraseMode::Application
            } else {
                flash::EraseMode::Full
            });
            return false;
        }
        if self.screen == Screen::Home && self.navigate_home(key.code) {
            return false;
        }
        if self.can_scroll_details() && self.scroll_details(key.code) {
            return false;
        }
        match key.code {
            KeyCode::Up => {
                self.index = self.index.saturating_sub(1);
                return false;
            }
            KeyCode::Down => {
                self.index = (self.index + 1).min(self.item_count().saturating_sub(1));
                return false;
            }
            KeyCode::Home => {
                self.index = 0;
                return false;
            }
            KeyCode::End => {
                self.index = self.item_count().saturating_sub(1);
                return false;
            }
            KeyCode::PageUp if self.list_search_available() => {
                self.index = self.index.saturating_sub(8);
                return false;
            }
            KeyCode::PageDown if self.list_search_available() => {
                self.index = (self.index + 8).min(self.item_count().saturating_sub(1));
                return false;
            }
            _ => {}
        }

        let action = if self.screen == Screen::Advanced && key.code == KeyCode::Enter {
            self.advanced_options()
                .get(self.index)
                .map_or(KeyCode::Enter, |(key, _, _)| *key)
        } else {
            key.code
        };
        match (self.screen, action) {
            (Screen::Home, KeyCode::Char('e' | 'E')) => self.open_home_item(home::ERASE),
            (Screen::EraseReview, KeyCode::Char('a' | 'A')) => {
                self.select_erase_mode(flash::EraseMode::Application);
            }
            (Screen::EraseReview, KeyCode::Char('f' | 'F')) => {
                self.select_erase_mode(flash::EraseMode::Full);
            }
            (Screen::EraseReview, KeyCode::Char('i' | 'I'))
                if self.can_install_inactive_image() =>
            {
                self.settings.allow_inactive_firmware = !self.settings.allow_inactive_firmware;
                self.status = if self.settings.allow_inactive_firmware {
                    "Deactivation firmware remains installed. Electrical pin safety is untested. Keep loads disconnected."
                } else { "Blank application erase selected." }.into();
            }
            (Screen::EraseReview, KeyCode::Enter)
                if key.kind == KeyEventKind::Press && self.can_confirm_erase() =>
            {
                self.start_erase()
            }

            (Screen::Home, KeyCode::Enter) if key.kind == KeyEventKind::Press => {
                self.open_home_item(self.index)
            }
            (Screen::Home, KeyCode::Char('f' | 'F')) => self.open_home_item(home::FLASH),
            (Screen::Home, KeyCode::Char('r' | 'R')) => self.open_home_item(home::RESET),
            (Screen::Home, KeyCode::Char('x' | 'X')) => self.open_home_item(home::EXTRACT),
            (Screen::Home, KeyCode::Char('m' | 'M')) => self.open_home_item(home::MONITOR),
            (Screen::Home, KeyCode::Char('n' | 'N')) => self.open_home_item(home::RENAME),
            (Screen::Devices, KeyCode::Char('m' | 'M'))
                if self.purpose == Purpose::Monitor && self.can_select_device() =>
            {
                self.open_monitor()
            }
            (Screen::Result, KeyCode::Char('m' | 'M')) if self.monitor.is_some() => {
                self.open_monitor()
            }
            (Screen::Devices, KeyCode::Char('d' | 'D')) if self.purpose != Purpose::Rename => {
                self.diagnostics = match crate::diagnostics::doctor(false, None)
                    .map(|r| crate::diagnostics::summary(&r))
                {
                    Ok(text) => text,
                    Err(error) => format!("{error:#}"),
                };
                self.set_screen(Screen::Diagnostics);
            }
            (Screen::McuInfo, KeyCode::Char('r' | 'R')) if self.can_read_due_mcu() => {
                self.start_mcu_info()
            }
            (Screen::McuInfo, KeyCode::Char('e' | 'E' | 's' | 'S'))
                if self.can_choose_mcu_serial() =>
            {
                self.settings.protocol = Some(if matches!(key.code, KeyCode::Char('e' | 'E')) {
                    Protocol::Esp
                } else {
                    Protocol::Stm32Uart
                });
                self.start_mcu_info();
            }
            (Screen::McuInfo, KeyCode::Char('j' | 'J')) if self.can_choose_mcu_debug() => {
                self.settings.protocol = Some(if self.settings.protocol == Some(Protocol::Jtag) {
                    Protocol::Swd
                } else {
                    Protocol::Jtag
                });
                self.start_mcu_info();
            }
            (Screen::McuInfo, KeyCode::Char('b' | 'B')) if self.can_choose_mcu_profile() => {
                self.choose_profile(false);
            }
            (Screen::Devices, KeyCode::Char('p' | 'P'))
                if matches!(
                    self.purpose,
                    Purpose::Flash
                        | Purpose::Erase
                        | Purpose::Extract
                        | Purpose::McuInfo
                        | Purpose::Reset
                ) =>
            {
                match flash::avr::programmers() {
                    Ok(programmers) => {
                        self.programmers = programmers;
                        self.set_screen(Screen::Programmers);
                    }
                    Err(error) => self.status = format!("{error:#}"),
                }
            }
            (Screen::Programmers, KeyCode::Enter) => {
                if let Some(programmer) = self
                    .list_search
                    .index(self.index)
                    .and_then(|index| self.programmers.get(index))
                {
                    let mut matches = self
                        .devices
                        .iter()
                        .filter(|device| device.programmer() == Some(&programmer.id));
                    let default = matches
                        .next()
                        .and_then(|device| device.serial_path().ok())
                        .filter(|_| matches.next().is_none())
                        .and_then(|path| path.to_str())
                        .unwrap_or_default()
                        .to_owned();
                    self.start_input(Edit::ProgrammerPort(programmer.id.clone()), default);
                }
            }
            (Screen::Devices, KeyCode::Char('i' | 'I' | 's' | 'S'))
                if self.can_select_device()
                    && matches!(
                        self.purpose,
                        Purpose::Flash
                            | Purpose::Reset
                            | Purpose::Erase
                            | Purpose::Extract
                            | Purpose::Bootloader
                    )
                    && key.kind == KeyEventKind::Press =>
            {
                self.begin_verification();
            }
            (Screen::Devices, KeyCode::Char('b' | 'B')) if self.can_wait_for_board() => {
                self.select_device(None);
            }
            (Screen::Devices, KeyCode::Enter)
                if self.can_select_device() && key.kind == KeyEventKind::Press =>
            {
                match self.purpose {
                    Purpose::Flash
                    | Purpose::Extract
                    | Purpose::Reset
                    | Purpose::Erase
                    | Purpose::Bootloader
                    | Purpose::Monitor
                    | Purpose::McuInfo => {
                        let selected = self.visible_devices().get(self.index).map(|d| (*d).clone());
                        self.select_device(selected);
                    }
                    Purpose::Rename => self.rename_device(),
                }
            }
            (Screen::Devices, KeyCode::Enter) if key.kind == KeyEventKind::Press => {
                if let Some(device) = self.visible_devices().get(self.index).map(|d| (*d).clone())
                    && let Some(issue) = device.access.first().cloned()
                {
                    self.wait_for_access(device, &issue, false);
                }
            }
            (Screen::Identify, KeyCode::Enter) if key.kind == KeyEventKind::Press => {
                self.confirm_selected_device()
            }
            (Screen::Devices, KeyCode::Char('n' | 'N'))
                if self.purpose == Purpose::Rename && self.can_select_device() =>
            {
                self.rename_device()
            }
            (Screen::Ports, KeyCode::Enter) => {
                if let Some(index) = self.list_search.index(self.index)
                    && let Some(device) = self.device.as_mut()
                    && let Some(path) = device.ports.get(index).cloned()
                {
                    device.ports = vec![path];
                    device.serial_by_id = device
                        .serial_by_id
                        .iter()
                        .filter(|alias| device.matches_port(alias))
                        .cloned()
                        .collect();
                    self.select_device(self.device.clone());
                }
            }
            (Screen::Profiles, KeyCode::F(5)) => self.identify_profile(),
            (Screen::Profiles, KeyCode::Enter) => {
                if let Some(board) = self
                    .list_search
                    .index(self.index)
                    .and_then(|index| self.profiles.get(index))
                    .copied()
                {
                    self.select_board(board);
                }
            }
            (Screen::Files, KeyCode::Enter) if key.kind == KeyEventKind::Press => {
                self.open_selected(true);
            }
            (Screen::Files, KeyCode::Right) => self.open_selected(false),
            (Screen::Files, KeyCode::Left | KeyCode::Backspace) => self.open_parent(),
            (Screen::Files, KeyCode::Tab | KeyCode::BackTab | KeyCode::Char('g' | 'G'))
                if key.kind == KeyEventKind::Press =>
            {
                self.focus_path()
            }
            (Screen::Files, KeyCode::Char('+'))
                if self.purpose == Purpose::Flash
                    && self
                        .board
                        .is_some_and(|board| board.protocol == Protocol::Esp) =>
            {
                if let Some(entry) = self
                    .selected_file()
                    .filter(|entry| !entry.directory && is_raw_binary(&entry.path))
                {
                    self.start_input(Edit::Segment(entry.path.clone()), String::new());
                }
            }
            (Screen::Files, KeyCode::Char('f' | 'F')) if !self.segments.is_empty() => {
                self.source = Some(Source::Segments(self.segments.clone()));
                self.show_review();
            }
            (Screen::Files, KeyCode::Char('x' | 'X')) => self.segments.clear(),
            (Screen::Review, KeyCode::Enter) if key.kind == KeyEventKind::Press => {
                match self.purpose {
                    Purpose::Bootloader => self.check_bridge(),
                    Purpose::Reset => self.start_reset(),
                    Purpose::Extract => self.start_extract(),
                    Purpose::Rename => self.start_device_rename(),
                    Purpose::Monitor => {
                        if let Some(target) = self.device.clone() {
                            self.start_monitor(target);
                        }
                    }
                    _ => self.start_upload(),
                }
            }
            (Screen::Review | Screen::EraseReview, KeyCode::Char('t' | 'T'))
                if self.klipper_owns_target
                    && !matches!(self.purpose, Purpose::Reset | Purpose::Extract) =>
            {
                self.settings.allow_klipper_takeover = !self.settings.allow_klipper_takeover;
                let approved = self.settings.allow_klipper_takeover;
                if let Some(plan) = self.prepared.as_mut() {
                    plan.settings.allow_klipper_takeover = approved;
                }
                self.status = if approved {
                    "Temporary USB disconnect approved for this operation. Keep the printer idle."
                } else {
                    "USB disconnect disabled. Free the port before proceeding."
                }
                .into();
            }
            (Screen::Review, KeyCode::Char('a' | 'A')) if self.purpose == Purpose::Flash => {
                self.set_screen(Screen::Advanced)
            }
            (Screen::Advanced, KeyCode::Char('u' | 'U')) if self.can_use_uf2() => {
                self.settings.allow_unverified = !self.settings.allow_unverified;
                self.settings.require_verify = !self.settings.allow_unverified;
                self.explicit_transport = true;
                self.settings.protocol = Some(if self.settings.allow_unverified {
                    Protocol::Uf2
                } else {
                    Protocol::Picoboot
                });
                self.status = if self.settings.allow_unverified {
                    "UF2 drive selected for this upload. Flash readback is unavailable."
                } else {
                    "Direct USB Picoboot selected."
                }
                .into();
            }
            (Screen::Advanced, KeyCode::Char('t' | 'T')) => {
                let options = self.flash_transport_options();
                if options.len() > 1 {
                    let index = options
                        .iter()
                        .position(|p| Some(*p) == self.settings.protocol);
                    let next = options[index.map_or(0, |i| (i + 1) % options.len())];
                    self.explicit_transport = true;
                    self.settings.protocol = Some(next);
                    self.settings.require_verify = next == Protocol::Picoboot;
                    self.settings.allow_unverified = false;
                    if !self.can_toggle_erase() {
                        self.settings.erase = Erase::for_upload(next);
                        self.settings.confirmed_erase = self.settings.erase == Erase::Chip;
                    }
                    if !self.can_edit_baud() {
                        self.settings.baud = None;
                    }
                }
            }
            (Screen::Advanced | Screen::Review, KeyCode::Char('o' | 'O'))
                if self.purpose == Purpose::Flash && self.can_edit_offset() =>
            {
                self.start_input(
                    Edit::Offset,
                    self.offset
                        .map(|address| format!("0x{address:x}"))
                        .unwrap_or_default(),
                )
            }
            (Screen::Advanced, KeyCode::Char('o' | 'O')) => {
                self.status =
                    "Flash addresses come from the selected image or ESP segment list.".into();
            }
            (Screen::Advanced, KeyCode::Char('b' | 'B')) if self.can_edit_baud() => self
                .start_input(
                    Edit::Baud,
                    self.settings
                        .baud
                        .map(|baud| baud.to_string())
                        .unwrap_or_default(),
                ),
            (Screen::Advanced, KeyCode::Char('c' | 'C')) if self.can_toggle_erase() => {
                self.settings.erase = if self.settings.erase == Erase::Chip {
                    Erase::Page
                } else {
                    Erase::Chip
                };
                self.settings.confirmed_erase = self.settings.erase == Erase::Chip;
            }
            (Screen::Advanced, KeyCode::Char('p' | 'P')) => self.choose_profile(false),
            (Screen::Advanced, KeyCode::Enter) => self.show_review(),
            (Screen::Result, KeyCode::Char('v' | 'V'))
                if self.rename_pending && self.purpose == Purpose::Rename =>
            {
                if let (Some(target), Some(identity)) = (&self.device, &self.rename_identity) {
                    match identity
                        .validate(&self.rename_edits)
                        .and_then(|expected| crate::usb_name::verify_reconnected(target, &expected))
                    {
                        Ok(device) => {
                            self.device = Some(device);
                            self.rename_pending = false;
                            self.operation_succeeded = Some(true);
                            self.status = "Verified USB descriptors after reconnection.".into();
                        }
                        Err(e) => self.status = format!("{e:#}"),
                    }
                }
            }
            (Screen::Result, KeyCode::Enter) => self.open_home(),
            (Screen::Result, KeyCode::Char('x' | 'X')) if self.operation_report().is_some() => {
                self.start_input(Edit::SaveReport, "fff-report.json".into());
            }
            (Screen::Result, KeyCode::Char('f' | 'F'))
                if self.purpose == Purpose::Flash && self.source.is_some() =>
            {
                self.repeat_firmware = true;
                self.device = None;
                self.settings.allow_klipper_takeover = false;
                self.monitor.take();
                self.set_screen(Screen::Devices);
                self.status = "Select the device to flash using the same firmware file.".into();
            }
            (_, KeyCode::Char(ch))
                if plain
                    && !ch.is_control()
                    && self.list_search_available()
                    && (self.screen != Screen::Devices
                        || !matches!(
                            ch.to_ascii_lowercase(),
                            'b' | 'c' | 'd' | 'i' | 'm' | 'n' | 'p' | 's'
                        )) =>
            {
                self.list_search.insert(ch.encode_utf8(&mut [0; 4]));
                self.list_search_changed();
            }
            _ => {}
        }
        false
    }

    fn item_count(&self) -> usize {
        match self.screen {
            Screen::Programmers => self.list_search.count(self.programmers.len()),
            Screen::Devices => self.visible_devices().len(),
            Screen::Ports => self
                .list_search
                .count(self.device.as_ref().map_or(0, |device| device.ports.len())),
            Screen::Profiles => self.list_search.count(self.profiles.len()),
            Screen::Files => self.list_search.count(self.files.len()),
            Screen::Advanced => self.advanced_options().len(),
            _ => 0,
        }
    }

    fn select_erase_mode(&mut self, mode: flash::EraseMode) {
        self.erase_mode = mode;
        if mode == flash::EraseMode::Full {
            self.settings.allow_inactive_firmware = false;
        }
        self.index = 0;
        self.status.clear();
    }

    fn can_use_uf2(&self) -> bool {
        self.board.is_some_and(|board| {
            board.supports(Protocol::Uf2) && board.supports(Protocol::Picoboot)
        }) && self
            .device
            .as_ref()
            .is_some_and(|d| d.volume.is_some() && d.boot_ready(Protocol::Uf2))
            && matches!(&self.source, Some(Source::File { path, .. }) if path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("uf2")))
    }

    fn flash_transport_options(&self) -> Vec<Protocol> {
        let Some(board) = self.board else {
            return Vec::new();
        };
        let Some(device) = &self.device else {
            return Vec::new();
        };
        board
            .available_protocols()
            .into_iter()
            .filter(|&p| {
                !matches!(p, Protocol::Uf2 | Protocol::AvrProgrammer)
                    && flash::planner::Action::Flash.selectable(board, device, p)
            })
            .collect()
    }

    fn can_install_inactive_image(&self) -> bool {
        self.erase_mode == flash::EraseMode::Application
            && self.board.is_some_and(|board| {
                let protocol = crate::detection::transport(
                    board,
                    self.device.as_ref(),
                    self.settings.protocol,
                );
                flash::inactive_image(board, protocol).is_some()
            })
    }

    fn operation_report(&self) -> Option<serde_json::Value> {
        use serde_json::json;
        if let Some(report) = &self.report {
            Some(json!({"schema_version": 2, "status": "ok", "result": report}))
        } else if let Some(report) = &self.erase_report {
            Some(json!({"schema_version": 2, "status": "ok", "result": report}))
        } else if let Some(report) = &self.extract_report {
            Some(json!({"schema_version": 2, "status": "ok", "result": report}))
        } else {
            self.last_failure
                .as_ref()
                .map(|error| json!({"schema_version": 2, "status": "error", "error": error}))
        }
    }

    fn waiting_for_reconnect(&self) -> bool {
        self.purpose == Purpose::Rename
            && self
                .progress
                .as_ref()
                .is_some_and(|p| p.stage == flash::Stage::WaitingForReconnect)
    }

    fn status_text(&self) -> std::borrow::Cow<'_, str> {
        if self.quit_confirmation {
            return "".into();
        }
        if self.quit_after_upload && self.operation_active() {
            return "Stopping safely. Waiting for the current transfer before quitting.".into();
        }
        if self.operation_active() {
            if self.waiting_for_reconnect() {
                return "Waiting for the updated USB descriptors…".into();
            }
            if self.purpose == Purpose::Extract {
                return if self.cancel.requested() {
                    "Stopping extraction after the current transfer.".into()
                } else {
                    self.status.as_str().into()
                };
            }
            if self.purpose == Purpose::McuInfo {
                return if self.cancel.requested() {
                    "Stopping MCU read after the current transfer."
                } else {
                    "Reading the selected MCU."
                }
                .into();
            }
            if self
                .progress
                .as_ref()
                .is_some_and(|p| p.stage == flash::Stage::WaitingForBootloader)
            {
                return self.status.as_str().into();
            }
            return "Operation in progress. Navigation is locked; [Q] opens the quit confirmation."
                .into();
        }
        if self.screen == Screen::Devices
            && let Some(device) = self.visible_devices().get(self.index)
            && self.device_availability(device).is_err()
        {
            return self.device_availability(device).unwrap_err().into();
        }

        if self.screen == Screen::Help {
            return "Press [ESC] to return. Offline guides are available with fff guide TOPIC."
                .into();
        }
        if self.list_search_available()
            && self.list_search.has_filter()
            && self.item_count() == 0
            && (self.screen != Screen::Devices || self.scan_ready)
        {
            return "No matches. Edit the search or press [ESC] to clear it.".into();
        }
        if !self.status.is_empty() {
            return self.status.as_str().into();
        }
        let hint = match self.screen {
            Screen::Home => "",
            Screen::Settings => "No settings available yet.",
            Screen::Devices if !self.scan_ready => "Scanning USB…",
            Screen::Devices
                if self.purpose == Purpose::Flash && self.visible_devices().is_empty() =>
            {
                "Connect a board via USB or open Klipper CAN with [C]."
            }
            Screen::Devices if self.visible_devices().is_empty() => "Connect a board via USB.",
            Screen::Devices if self.purpose == Purpose::Monitor => {
                "Select a serial device to monitor."
            }
            Screen::Devices if self.purpose == Purpose::Rename => {
                "Select a USB connection to inspect its descriptors."
            }
            Screen::Devices if self.purpose == Purpose::Bootloader => {
                "Select a board to set up its USB bridge or review installation."
            }
            Screen::Devices if self.purpose == Purpose::Reset => "Select a controller to reset.",
            Screen::Devices => "Select a board to begin.",
            Screen::Identify => "Reconnect the selected board at the same USB port.",
            Screen::Profiles => "Select a board profile.",
            Screen::Ports => "Select a serial endpoint.",
            Screen::Programmers if self.programmers.is_empty() => "No programmers available.",
            Screen::Programmers => "Select a programmer.",
            Screen::Files if self.path_input.is_some() => self.path_hint(),
            Screen::Files if self.purpose == Purpose::Extract => self.file_hint(),
            Screen::Files if self.files.is_empty() => {
                "No matching files. Open a folder or enter a path."
            }
            Screen::Files => self.file_hint(),
            Screen::Review if self.purpose == Purpose::Flash && self.prepared.is_none() => {
                "Validating firmware…"
            }
            Screen::Advanced => "Choose a setting to edit.",
            Screen::Input => match &self.edit {
                Some(Edit::ProgrammerPort(_)) if self.purpose == Purpose::McuInfo => {
                    "Enter an exact serial path or a qualified USB programmer port."
                }
                Some(Edit::ProgrammerPort(_)) => "Enter usb[:serial] or a serial path.",
                Some(Edit::Offset | Edit::Baud) => "Leave empty for automatic settings.",
                Some(Edit::MonitorLog) => "Leave empty to disable logging.",
                Some(Edit::PlotPattern) => {
                    "Use named groups for values, e.g. ADC=(?P<adc>\\d+). Leave empty for auto detection."
                }
                Some(Edit::UsbName)
                    if self
                        .rename_identity
                        .as_ref()
                        .is_some_and(|id| id.writable.is_empty()) =>
                {
                    "Read-only connection. Esc returns to the device list."
                }
                Some(Edit::UsbName) => "Tab switches editable fields. Enter reviews changes.",
                Some(Edit::ExtractFilename(_)) => "Accept the suggested name or enter your own.",
                _ => "",
            },
            Screen::Diagnostics => "See fff guide recovery or permissions.",
            _ => "",
        };
        hint.into()
    }

    fn can_confirm_erase(&self) -> bool {
        self.purpose == Purpose::Erase && self.erase_plan(false).is_ok()
    }

    fn enter_hint(&self) -> Option<&'static str> {
        if self.quit_confirmation {
            return Some(ENTER_CONFIRM);
        }
        match self.screen {
            Screen::EraseReview if self.can_confirm_erase() => Some(ENTER_CONFIRM),
            Screen::Identify if self.can_confirm_device() => Some(ENTER_CONFIRM),
            Screen::Review => match self.purpose {
                Purpose::Flash
                    if self
                        .prepared
                        .as_ref()
                        .is_some_and(|p| !p.protocol.verifies_upload()) =>
                {
                    Some("[ENTER] Flash without readback")
                }
                Purpose::Flash if self.prepared.is_some() => Some(ENTER_CONFIRM),
                Purpose::Extract if self.extract_output.is_some() => Some(ENTER_CONFIRM),
                Purpose::Bootloader => self.bridge_hint(),
                Purpose::Reset if self.device.is_some() && self.board.is_some() => {
                    Some(ENTER_CONFIRM)
                }
                Purpose::Rename if self.device.is_some() => Some(ENTER_CONFIRM),
                Purpose::Monitor if self.device.is_some() => Some(ENTER_CONTINUE),
                _ => None,
            },
            Screen::Input if self.edit.is_some() => Some(ENTER_CONTINUE),
            Screen::Result => Some(ENTER_CONTINUE),
            _ => None,
        }
    }

    fn context_screen(&self) -> Screen {
        if matches!(self.screen, Screen::Input | Screen::Help) {
            self.return_to
        } else {
            self.screen
        }
    }

    fn mode_title(&self, width: u16) -> Option<&'static str> {
        let index = match self.context_screen() {
            Screen::Home => return None,
            Screen::Settings => home::SETTINGS,
            Screen::Monitor => home::MONITOR,
            Screen::Plotter => return Some("Serial Plotter"),
            _ => match self.purpose {
                Purpose::Flash => home::FLASH,
                Purpose::Extract => home::EXTRACT,
                Purpose::Reset => home::RESET,
                Purpose::Erase => home::ERASE,
                Purpose::Monitor => home::MONITOR,
                Purpose::Bootloader => home::BOOTLOADER,
                Purpose::Rename => home::RENAME,
                Purpose::McuInfo => home::MCU_INFO,
            },
        };
        let full = home::ITEMS[index];
        let side_width = (VERSION.len() + 2).max(DISPLAY_NAME.len() + 1);
        Some(
            if full.len() + 4 + 2 * side_width <= usize::from(bar_content_width(width)) {
                full
            } else {
                home::COMPACT_ITEMS[index]
            },
        )
    }

    fn device_context(&self) -> Option<(String, &str)> {
        if let Some(wizard) = &self.can_wizard {
            return wizard.device_context();
        }
        let screen = if self.screen == Screen::Help {
            self.return_to
        } else {
            self.screen
        };
        let (device, board) = match screen {
            Screen::Home | Screen::Settings | Screen::Devices | Screen::Programmers => return None,
            Screen::Input if matches!(self.edit, Some(Edit::ProgrammerPort(_))) => return None,
            Screen::Diagnostics => {
                let (device, _, review) = self.waiting_for_access.as_ref()?;
                (device, self.board.filter(|_| *review))
            }
            _ => (self.device.as_ref()?, self.board),
        };
        let controller = board
            .or_else(|| self.detected_board(device))
            .map(board_family_name)
            .or_else(|| {
                self.device_processor(device)
                    .map(|(processor, _)| processor)
            })
            .unwrap_or("Unknown MCU");
        Some((dashboard::device_path_name(device), controller))
    }

    fn render_operation_header(
        &self,
        frame: &mut Frame<'_>,
        area: Rect,
        mode: Option<&str>,
        workflow: Option<Line<'_>>,
    ) -> Rect {
        if area.is_empty() {
            return area;
        }
        let show_workflow = workflow.is_some();
        let [bar, navigation, rest] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(u16::from(show_workflow)),
            Constraint::Min(0),
        ])
        .areas(area);
        render_header(frame, bar, mode);
        if let Some(workflow) = workflow {
            frame.render_widget(workflow, bar_block().inner(navigation));
        }
        let Some((device, controller)) = self.device_context() else {
            return rest;
        };
        let width = rest.width.saturating_sub(BAR_SIDE_PADDING);
        let max_height = usize::from(area.height / 3);
        let device_line = |name: &str| {
            Line::from(vec![
                Span::styled("Device: ", Style::new().fg(Color::Cyan)),
                Span::raw(format!("{name} ({controller})")),
            ])
        };
        let mut line = Paragraph::new(device_line(device.as_str())).wrap(Wrap { trim: true });
        if line.line_count(width) > max_height {
            let tail_width = usize::from(width).saturating_sub(device_line("…").width()) as u16;
            let (tail, _) = visible_path(&device, device.len(), tail_width);
            line = Paragraph::new(device_line(&format!("…{tail}"))).wrap(Wrap { trim: true });
        }
        let height = line.line_count(width).min(max_height) as u16;
        let [_, label, body] = Layout::vertical([
            Constraint::Length(u16::from(show_workflow && height > 0)),
            Constraint::Length(height),
            Constraint::Min(0),
        ])
        .areas(rest);
        frame.render_widget(
            line,
            Rect::new(label.x + BAR_SIDE_PADDING, label.y, width, height),
        );
        body
    }

    fn render(&self, frame: &mut Frame<'_>) {
        let area = frame.area();
        if let Some(consent) = &self.port_consent {
            self.render_port_consent(frame, area, consent);
            return;
        }
        let (min_width, min_height) = if self.screen == Screen::Home && !self.quit_confirmation {
            (18, home::MIN_HEIGHT)
        } else {
            (40, 15)
        };
        if area.width < min_width || area.height < min_height {
            let area = self.render_operation_header(frame, area, self.mode_title(area.width), None);
            let keys = if self.quit_confirmation {
                self.shortcuts()
            } else {
                Vec::new()
            };
            let shortcut_width = keys.first().map_or(self.quit_shortcut(), |key| *key).len() as u16;
            let show_shortcuts =
                bar_content_width(area.width) >= shortcut_width && area.height >= 1;
            let [message, _, footer] = Layout::vertical([
                Constraint::Min(0),
                Constraint::Length(u16::from(show_shortcuts && area.height >= 2)),
                Constraint::Length(u16::from(show_shortcuts)),
            ])
            .areas(area);
            if self.quit_confirmation {
                self.render_quit_confirmation(frame, message);
            } else {
                let message_text = if self.quit_after_upload && self.operation_active() {
                    "Stopping safely before exit.".into()
                } else {
                    format!(
                        "Resize to at least {min_width} × {min_height} cells.\n{}",
                        self.status
                    )
                };
                frame.render_widget(
                    Paragraph::new(message_text)
                        .alignment(Alignment::Center)
                        .wrap(Wrap { trim: true }),
                    message,
                );
            }
            if show_shortcuts {
                frame.render_widget(
                    shortcut_bar(shortcut_lines(
                        &keys,
                        area.width,
                        self.quit_shortcut(),
                        false,
                    )),
                    footer,
                );
            }
            return;
        }
        if self.can_wizard.is_some() && !matches!(self.screen, Screen::Files | Screen::Help) {
            self.render_can(frame);
            return;
        }
        if self.screen == Screen::Home {
            self.render_home_screen(frame, area);
            return;
        }
        let workflow = self.workflow_navigation(bar_content_width(area.width));
        let area = self.render_operation_header(frame, area, self.mode_title(area.width), workflow);
        let shortcuts = shortcut_lines(
            &self.shortcuts(),
            area.width,
            self.quit_shortcut(),
            self.help_available(),
        );
        let status_height = self
            .status_text()
            .lines()
            .map(|line| {
                ratatui::text::Text::raw(line)
                    .width()
                    .div_ceil(usize::from(area.width).max(1))
                    .max(1)
            })
            .sum::<usize>()
            .clamp(2, 4) as u16;
        let [content, status, _, footer] = Layout::vertical([
            Constraint::Min(1),
            Constraint::Length(status_height),
            Constraint::Length(1),
            Constraint::Length(shortcuts.len() as u16),
        ])
        .areas(area);
        let show_search = self.list_search_visible();
        let top_height = if show_search {
            ListSearch::height(content.height)
        } else {
            u16::from(self.screen != Screen::Settings)
        };
        let [search_bar, body] =
            Layout::vertical([Constraint::Length(top_height), Constraint::Min(1)]).areas(content);
        if show_search {
            self.list_search.render(frame, search_bar);
        }
        self.render_body(frame, body);
        let status_style = if self.screen == Screen::Result {
            let color = match self
                .erase_report
                .as_ref()
                .map(|r| r.verification)
                .or_else(|| self.report.as_ref().map(|report| report.verification))
            {
                Some(flash::Verification::Verified) => Color::Green,
                Some(_) => Color::Yellow,
                None if self.operation_succeeded == Some(true) => Color::Green,
                None if self.purpose == Purpose::Rename && self.rename_pending => Color::Yellow,
                None => Color::Red,
            };
            Style::new().fg(color).bold()
        } else {
            Style::new().fg(MUTED)
        };
        frame.render_widget(
            Paragraph::new(self.status_text())
                .alignment(Alignment::Center)
                .wrap(Wrap { trim: true })
                .style(status_style),
            status,
        );
        frame.render_widget(shortcut_bar(shortcuts), footer);
    }

    fn render_body(&self, frame: &mut Frame<'_>, area: Rect) {
        if self.quit_confirmation {
            self.render_quit_confirmation(frame, area);
            return;
        }
        if self.purpose == Purpose::Erase
            && matches!(
                self.screen,
                Screen::EraseReview | Screen::Upload | Screen::Result
            )
        {
            self.render_erase(frame, area);
            return;
        }

        match self.screen {
            Screen::Home => self.render_home_menu(frame, area),
            Screen::EraseReview => unreachable!("erase rendered above"),
            Screen::Settings => frame.render_widget(panel("Settings"), area),
            Screen::Plotter => self.plotter.render(frame, area),
            Screen::Monitor => {
                let [output, input] =
                    Layout::vertical([Constraint::Min(1), Constraint::Length(3)]).areas(area);
                let text = self.monitor_buffer.text();
                let lines = text.lines().count();
                let output_text = if text.is_empty() {
                    ratatui::text::Text::styled("Waiting for serial data…", Style::new().fg(MUTED))
                } else {
                    ratatui::text::Text::raw(text)
                };
                frame.render_widget(
                    Paragraph::new(output_text)
                        .scroll((
                            lines
                                .saturating_sub(output.height.saturating_sub(2) as usize)
                                .min(u16::MAX as usize) as u16,
                            0,
                        ))
                        .block(panel(&format!(
                            "Serial monitor · {} · {}",
                            if self.monitor_options.hex {
                                "Hex"
                            } else {
                                "Text"
                            },
                            if self.monitor_options.detect_baud {
                                format!("Auto [{} baud]", self.monitor_options.baud)
                            } else {
                                format!("{} baud", self.monitor_options.baud)
                            }
                        ))),
                    output,
                );
                let send = panel(if self.monitor_actions {
                    "Monitor actions"
                } else {
                    "Send to board"
                })
                .border_style(Style::new().fg(Color::Cyan));
                let inner = send.inner(input);
                let (command, cursor) = visible_path(
                    &self.monitor_input,
                    self.monitor_input.len(),
                    inner.width.saturating_sub(3),
                );
                frame.render_widget(send, input);
                frame.render_widget(
                    Line::from(vec![
                        Span::styled("> ", Style::new().fg(Color::Cyan)),
                        Span::raw(command),
                    ]),
                    inner,
                );
                if !self.monitor_actions
                    && self.monitor_baud_menu.is_none()
                    && inner.width > 2
                    && inner.height > 0
                {
                    frame.set_cursor_position((inner.x + 2 + cursor, inner.y));
                }
                if let Some(selected) = self.monitor_baud_menu {
                    self.render_monitor_baud_menu(frame, area, selected);
                }
            }
            Screen::Programmers => self.render_list(
                frame,
                area,
                "AVR programmer",
                self.list_search
                    .items(&self.programmers)
                    .map(|p| format!("{} · {}", p.id, p.name))
                    .collect(),
            ),
            Screen::Diagnostics => {
                let text = self
                    .diagnostics
                    .strip_prefix("Connection diagnostics\n")
                    .unwrap_or(&self.diagnostics);
                let checks = text
                    .lines()
                    .take_while(|line| !line.starts_with("Run fff guide "))
                    .collect::<Vec<_>>()
                    .join("\n");
                self.render_detail_rows(
                    frame,
                    area,
                    "Diagnostics",
                    vec![
                        DetailRow::Heading("Connection checks"),
                        DetailRow::Message(ratatui::text::Text::raw(checks)),
                    ],
                );
            }
            Screen::McuInfo => self.render_mcu_info(frame, area),
            Screen::Devices => self.render_devices(frame, area),
            Screen::Identify => self.render_identify(frame, area),
            Screen::Ports => self.render_list(
                frame,
                area,
                "Serial endpoints",
                self.device
                    .iter()
                    .flat_map(|device| self.list_search.items(&device.ports))
                    .map(|path| path.display().to_string())
                    .collect(),
            ),
            Screen::Profiles => self.render_profiles(frame, area),
            Screen::Files => {
                let [list, path] =
                    Layout::vertical([Constraint::Min(1), Constraint::Length(1)]).areas(area);
                let title = if self.directory.is_none() {
                    "Drives".into()
                } else if self.purpose == Purpose::Extract {
                    "Save firmware".into()
                } else if self.segments.is_empty() {
                    "Firmware".into()
                } else {
                    format!("Local firmware · {} ESP segments", self.segments.len())
                };
                self.render_files(frame, list, &title);
                self.render_path(frame, path);
            }
            Screen::Review => self.render_review(frame, area),
            Screen::Advanced => self.render_advanced(frame, area),
            Screen::Input if matches!(self.edit, Some(Edit::UsbName)) => {
                self.render_usb_editor(frame, area)
            }
            Screen::Input => {
                let title = match &self.edit {
                    Some(Edit::ProgrammerPort(_)) => "Programmer port",
                    Some(Edit::MonitorBaud) => "Monitor baud rate",
                    Some(Edit::MonitorLog) => "Log path",
                    Some(Edit::PlotPattern) => "Plot pattern",
                    Some(Edit::Offset) => "Flash address",
                    Some(Edit::Baud) => "Baud rate",
                    Some(Edit::UsbName) => "USB descriptors",
                    Some(Edit::Segment(_)) => "ESP segment address",
                    Some(Edit::ExtractFilename(_)) => "Firmware filename",
                    Some(Edit::SaveReport) => "Report path",
                    None => "Input",
                };
                let block = panel(title).border_style(Style::new().fg(Color::Cyan));
                let inner = block.inner(area);
                frame.render_widget(block, area);
                let inner = self.render_enter_hint(frame, inner);
                let (value, cursor) = self.input.visible(inner.width);
                let style = if self.input.selected {
                    Style::new().add_modifier(Modifier::REVERSED)
                } else {
                    Style::new()
                };
                frame.render_widget(
                    Paragraph::new(Line::from(Span::styled(value, style))),
                    inner,
                );
                if inner.width != 0 && inner.height != 0 {
                    frame.set_cursor_position((inner.x + cursor, inner.y));
                }
            }
            Screen::Upload => self.render_upload(frame, area),
            Screen::Result => self.render_result(frame, area),
            Screen::Help => self.render_help(frame, area),
        }
    }

    fn render_help(&self, frame: &mut Frame<'_>, area: Rect) {
        let context = match self.return_to {
            Screen::Devices | Screen::Profiles | Screen::Review
                if self.purpose == Purpose::Bootloader =>
            {
                "Choose the USB connection with Enter. On a Due, use Native USB with a level-shifted ISP adapter to install the full 16U2 image. Keep the same USB socket when switching ports. Check the wiring before pressing Enter on the final review. DFU updates the bridge application only."
            }
            Screen::Devices if self.purpose == Purpose::Flash => {
                "Select a board with Enter. Press I and reconnect it to check its identity. Use B to wait for a USB bootloader or P for an AVR programmer."
            }
            Screen::Devices | Screen::Ports | Screen::Programmers => {
                "Use / to search by name or port. Use the arrow keys to highlight a connection and Enter to select it."
            }
            Screen::Profiles => {
                "Search by board, MCU or protocol with /. F5 reads the chip using the highlighted transport when supported. Serial and debug connections may reset the board. A shared USB ID can cover several models. Choose the exact flash layout."
            }
            Screen::Files if self.purpose == Purpose::Extract => {
                "Select a destination folder with Enter or use Tab to enter a new file path. Existing backups are kept."
            }
            Screen::Files => {
                "Enter opens a folder or selects a file. Left goes up one folder. Press / to filter or Tab to enter a path. Press Tab again to complete the path."
            }
            Screen::Review | Screen::Advanced if self.purpose == Purpose::Flash => {
                "Check the target, file, erase range and verification before confirming. Use Advanced to change the board, speed or address when available."
            }
            Screen::EraseReview => {
                "Up selects the application. Down selects the full chip. Check the erase range before pressing Enter."
            }
            Screen::Monitor | Screen::Plotter => {
                "Tab switches between monitor and plotter. In the monitor, press Down to change the baud rate, display mode or log file."
            }
            _ => {
                "Use the arrow keys to move, Enter to select and Esc to go back. Press Ctrl+Q to quit."
            }
        };
        let mut text = context.to_owned();
        if matches!(
            self.return_to,
            Screen::Files | Screen::Review | Screen::Advanced
        ) && self.purpose == Purpose::Flash
            && self.can_wizard.is_none()
            && let Some(board) = self.board
        {
            text.push_str(&format!("\n\n{}\n{}", board.name, board.instructions));
        }
        text.push_str("\n\nfff --help\nfff guide recovery\nfff guide programmers\nfff guide monitor\nfff guide katapult\nfff guide offsets\nfff guide architectures\nfff guide permissions");
        let block = panel("Help");
        let inner = block.inner(area);
        let help = Paragraph::new(text).wrap(Wrap { trim: true });
        let limit = help
            .line_count(inner.width)
            .saturating_sub(usize::from(inner.height)) as u16;
        self.detail_max_scroll.set(limit);
        frame.render_widget(block, area);
        frame.render_widget(help.scroll((self.help_scroll.min(limit), 0)), inner);
    }

    fn render_monitor_baud_menu(&self, frame: &mut Frame<'_>, area: Rect, selected: usize) {
        let width = area.width.min(34);
        let height = area
            .height
            .min((crate::monitor::BAUD_RATES.len() + 4) as u16);
        let popup = Rect {
            x: area.x + (area.width - width) / 2,
            y: area.y + (area.height - height) / 2,
            width,
            height,
        };
        let items = std::iter::once(format!("Auto [{} baud]", self.monitor_options.baud))
            .chain(
                crate::monitor::BAUD_RATES
                    .iter()
                    .map(|rate| format!("{rate} baud")),
            )
            .chain(std::iter::once("Custom…".into()))
            .map(ListItem::new)
            .collect::<Vec<_>>();
        let list = List::new(items)
            .block(panel("Baud rate"))
            .highlight_style(
                Style::new()
                    .fg(ON_ACCENT)
                    .bg(ACCENT)
                    .add_modifier(Modifier::BOLD),
            )
            .highlight_symbol("> ");
        frame.render_widget(Clear, popup);
        self.viewport
            .render_list(frame, popup, list, Some(selected));
    }

    fn render_list(&self, frame: &mut Frame<'_>, area: Rect, title: &str, rows: Vec<String>) {
        if rows.is_empty() {
            frame.render_widget(panel(title), area);
            return;
        }
        let selected = self.index.min(rows.len() - 1);
        let items: Vec<_> = rows
            .into_iter()
            .map(|text| ListItem::new(Line::raw(text)))
            .collect();
        let list = List::new(items)
            .block(panel(title))
            .highlight_style(
                Style::new()
                    .fg(ON_ACCENT)
                    .bg(ACCENT)
                    .add_modifier(Modifier::BOLD),
            )
            .highlight_symbol("> ");
        self.viewport.render_list(frame, area, list, Some(selected));
    }

    fn render_path(&self, frame: &mut Frame<'_>, area: Rect) {
        if area.is_empty() {
            return;
        }
        const LABEL: &str = "Absolute path: ";
        let width = area.width.saturating_sub(LABEL.len() as u16);
        let mut label = Style::new().fg(MUTED);
        let mut style = Style::new();
        let directory;
        let text = if let Some(input) = &self.path_input {
            let (text, cursor) = input.visible(width);
            label = label.fg(Color::White).add_modifier(Modifier::BOLD);
            if input.selected {
                style = style.add_modifier(Modifier::REVERSED);
            }
            if width > 0 {
                frame.set_cursor_position((area.x + LABEL.len() as u16 + cursor, area.y));
            }
            text
        } else {
            directory = self.directory.as_deref().map_or_else(String::new, |path| {
                clean_path_label(&path.to_string_lossy())
            });
            visible_path(&directory, directory.len(), width).0
        };
        frame.render_widget(
            Line::from_iter([Span::styled(LABEL, label), Span::styled(text, style)]),
            area,
        );
    }

    fn quit_shortcut(&self) -> &'static str {
        if self.quit_confirmation {
            ""
        } else if self.text_entry_active() {
            "[CTRL+Q] Quit"
        } else {
            QUIT_SHORTCUT
        }
    }

    fn shortcuts(&self) -> Vec<&'static str> {
        let mut keys = Vec::new();
        if self.quit_confirmation {
            return vec!["[ESC] Continue"];
        }
        if self.operation_active() {
            if matches!(self.purpose, Purpose::McuInfo | Purpose::Extract) {
                keys.push("[ESC] Cancel read");
            } else if self.waiting_for_reconnect() {
                keys.push("[ESC] Verify later");
            } else if self
                .progress
                .as_ref()
                .is_some_and(|p| p.stage == flash::Stage::WaitingForBootloader)
            {
                keys.push("[ESC] Stop waiting");
            }
            return keys;
        }
        if self.list_search_available() && self.list_search.focused {
            keys.extend(["[↑↓] Move", "[ESC] Clear search"]);
            if self.item_count() > 0 {
                keys.push("[ENTER] Select");
            }
            return keys;
        }
        match self.screen {
            Screen::Home => keys.extend(["[UP/DOWN] Move", "[ENTER] Open"]),
            Screen::Settings => keys.push("[ESC] Home"),
            Screen::Devices => {
                if self.purpose == Purpose::Flash {
                    keys.push("[C] Klipper CAN");
                }
                if self.can_select_device() {
                    keys.push(match self.purpose {
                        Purpose::Flash
                        | Purpose::Reset
                        | Purpose::Erase
                        | Purpose::Extract
                        | Purpose::Bootloader => "[ENTER] Select",
                        Purpose::Monitor => "[ENTER] Monitor",
                        Purpose::Rename => "[ENTER] Rename",
                        Purpose::McuInfo => "[ENTER] Info",
                    });
                } else if self
                    .visible_devices()
                    .get(self.index)
                    .is_some_and(|d| !d.access.is_empty())
                {
                    keys.push("[ENTER] Setup instructions");
                }
                if self.can_select_device()
                    && matches!(
                        self.purpose,
                        Purpose::Flash
                            | Purpose::Erase
                            | Purpose::Extract
                            | Purpose::Reset
                            | Purpose::Bootloader
                    )
                {
                    keys.push("[I] Identify by reconnecting");
                }
                if matches!(self.purpose, Purpose::Flash | Purpose::Erase) {
                    keys.push("[P] Programmer");
                }
                if self.can_wait_for_board() {
                    keys.push("[B] Board not connected");
                }
                if self.purpose != Purpose::Rename {
                    keys.push("[D] Diagnose");
                }
                if matches!(
                    self.purpose,
                    Purpose::McuInfo | Purpose::Extract | Purpose::Reset
                ) {
                    keys.push("[P] Programmer");
                }
                keys.push("[ESC] Home");
            }
            Screen::Monitor => {
                if self.monitor_baud_menu.is_some() {
                    return vec![
                        "[↑↓] Select",
                        "[ENTER] Apply",
                        "[TAB] Plotter",
                        "[ESC] Close",
                    ];
                }
                if self.monitor_actions {
                    keys.extend(["[B] Baud", "[X] Text/Hex", "[L] Log"]);
                    if self.can_flash_monitor() {
                        keys.push("[F] Flash");
                    }
                    keys.extend(["[TAB] Plotter", "[ESC] Close"]);
                    return keys;
                }
                if self.monitor.is_some() {
                    keys.push("[ENTER] Send");
                }
                keys.extend(["[TAB] Plotter", "[↓] Actions", "[ESC] Back"]);
            }
            Screen::Plotter => keys.extend(self.plotter.shortcuts()),
            Screen::Programmers | Screen::Ports | Screen::Profiles => {
                if self.screen == Screen::Profiles
                    && let Some(protocol) = self.identification_protocol()
                {
                    keys.push(
                        if matches!(protocol, Protocol::Picoboot | Protocol::Stm32Dfu) {
                            "[F5] Identify"
                        } else {
                            "[F5] Identify (may reset)"
                        },
                    );
                }
                if self.index < self.item_count() {
                    keys.push("[ENTER] Select");
                }
                keys.push("[ESC] Back");
            }
            Screen::Identify => keys.push("[ESC] Back"),
            Screen::Files if self.path_input.is_some() => {
                let enter = if self.purpose == Purpose::Extract {
                    "[ENTER] Use path"
                } else {
                    "[ENTER] Open"
                };
                keys.extend(["[ESC] Files", "[TAB] Complete", enter]);
            }
            Screen::Files => {
                if self
                    .directory
                    .as_ref()
                    .is_some_and(|path| cfg!(windows) || path.parent().is_some())
                {
                    keys.push("[LEFT] Parent");
                }
                if let Some(entry) = self.selected_file() {
                    if entry.directory && self.directory.as_ref() != Some(&entry.path) {
                        keys.push("[RIGHT] Folder");
                    }
                    keys.push(if self.purpose == Purpose::Extract {
                        "[ENTER] Use folder"
                    } else if entry.directory {
                        "[ENTER] Open"
                    } else {
                        "[ENTER] Select"
                    });
                    if !entry.directory
                        && is_raw_binary(&entry.path)
                        && self.purpose == Purpose::Flash
                        && self
                            .board
                            .is_some_and(|board| board.protocol == Protocol::Esp)
                    {
                        keys.push("[+] Add");
                    }
                }
                keys.push("[TAB] Path");
                if !self.segments.is_empty() {
                    keys.extend(["[F] Review", "[X] Clear"]);
                }
                keys.push("[ESC] Back");
            }
            Screen::EraseReview => {
                keys.push("[UP/DOWN] Erase scope");
                if self.can_install_inactive_image() {
                    keys.push(if self.settings.allow_inactive_firmware {
                        "[I] Blank application"
                    } else {
                        "[I] Deactivation firmware"
                    });
                }
                keys.push("[ESC] Back");
            }
            Screen::Review => {
                if self.purpose == Purpose::Flash {
                    keys.push("[A] Advanced");
                    if self.can_edit_offset() && self.prepared.is_none() {
                        keys.push("[O] Flash address");
                    }
                }
                keys.push("[ESC] Back");
            }
            Screen::Advanced => {
                keys.push("[UP/DOWN] Move");
                keys.push(if self.index == 0 {
                    "[ENTER] Review"
                } else {
                    "[ENTER] Select"
                });
                keys.push("[ESC] Back");
            }
            Screen::Input => keys.push("[ESC] Back"),
            Screen::Upload => {
                // Active operations are handled before screen shortcuts.
            }
            Screen::Result => {
                if self.purpose == Purpose::Rename && self.rename_pending {
                    keys.push("[V] Verify reconnection");
                }
                keys.push("[ESC] Home");
                if self.operation_report().is_some() {
                    keys.push("[X] Save report");
                }
                if self.purpose == Purpose::Flash && self.source.is_some() {
                    keys.push("[F] Same firmware");
                }
                if self.monitor.is_some() {
                    keys.push("[M] Monitor");
                }
            }
            Screen::Diagnostics => keys.push("[ESC] Back"),
            Screen::McuInfo => keys.extend(self.mcu_info_shortcuts()),
            Screen::Help => keys.extend(["[ESC] Back", "[UP/DOWN] Scroll"]),
        }
        if self.klipper_owns_target
            && !matches!(self.purpose, Purpose::Reset | Purpose::Extract)
            && matches!(self.screen, Screen::Review | Screen::EraseReview)
        {
            keys.insert(
                0,
                if self.settings.allow_klipper_takeover {
                    "[T] Revoke USB disconnect"
                } else {
                    "[T] Allow USB disconnect"
                },
            );
        }
        if self.can_scroll_details()
            && self.detail_max_scroll.get() > 0
            && self.screen != Screen::McuInfo
        {
            keys.push(if self.screen == Screen::EraseReview {
                "[PGUP/PGDN] Details"
            } else {
                "[UP/DOWN] Scroll"
            });
        }
        if let Some(index) = keys.iter().position(|key| key.starts_with("[ESC]")) {
            let escape = keys.remove(index);
            keys.insert(0, escape);
        }
        keys
    }
}

fn board_family_name(board: &Board) -> &str {
    board.name.split(" (").next().unwrap_or(&board.name)
}

fn render_header(frame: &mut Frame<'_>, bar_area: Rect, mode: Option<&str>) {
    let style = Style::new().fg(ON_ACCENT).bg(BAR_BACKGROUND).bold();
    let bar = bar_block().style(style);
    let area = bar.inner(bar_area);
    frame.render_widget(bar, bar_area);
    let version = format!("v{VERSION}");
    let title_width = DISPLAY_NAME.len() as u16;
    let version_width = if area.width > title_width + version.len() as u16 {
        version.len() as u16 + 1
    } else {
        0
    };
    let side_width = version_width.max(title_width + 1);
    let mode = mode.map(|mode| format!("> {mode} <"));
    let mode = mode
        .as_deref()
        .filter(|mode| mode.len() as u16 + 2 * side_width <= area.width);
    frame.render_widget(
        Paragraph::new(DISPLAY_NAME).style(style),
        Rect::new(area.x, area.y, title_width.min(area.width), area.height),
    );
    frame.render_widget(
        Paragraph::new(version)
            .alignment(Alignment::Right)
            .style(style),
        Rect::new(
            area.right() - version_width,
            area.y,
            version_width,
            area.height,
        ),
    );
    if let Some(mode) = mode {
        let mode_width = mode.len() as u16;
        frame.render_widget(
            Paragraph::new(mode).style(style.bold()),
            Rect::new(
                area.x + (area.width - mode_width) / 2,
                area.y,
                mode_width,
                area.height,
            ),
        );
    }
}

fn bar_content_width(width: u16) -> u16 {
    width.saturating_sub(2 * BAR_SIDE_PADDING)
}

fn bar_block() -> Block<'static> {
    Block::default()
        .style(Style::new().fg(ON_ACCENT).bg(BAR_BACKGROUND))
        .padding(Padding::horizontal(BAR_SIDE_PADDING))
}

fn shortcut_bar<'a>(content: impl Into<Text<'a>>) -> Paragraph<'a> {
    Paragraph::new(content).block(bar_block())
}

fn shortcut_lines(shortcuts: &[&str], width: u16, quit: &str, help: bool) -> Vec<Line<'static>> {
    let width = usize::from(bar_content_width(width));
    let right = if help && HELP_SHORTCUT.len() + 2 + quit.len() <= width {
        format!("{HELP_SHORTCUT}  {quit}")
    } else {
        quit.to_owned()
    };
    let mut lines = Vec::new();
    let mut line = Line::default();
    for shortcut in shortcuts {
        let shortcut = Span::raw((*shortcut).to_owned());
        if !line.spans.is_empty() {
            if line.width() + 2 + shortcut.width() > width {
                lines.push(std::mem::take(&mut line));
            } else {
                line.spans.push(Span::raw("  "));
            }
        }
        line.spans.push(shortcut);
    }
    if !right.is_empty() && !line.spans.is_empty() && line.width() + 2 + right.len() > width {
        lines.push(std::mem::take(&mut line));
    }
    let padding = width.saturating_sub(line.width() + right.len());
    line.spans.push(Span::raw(" ".repeat(padding)));
    line.spans.push(Span::raw(right));
    lines.push(line);
    lines
}

fn is_raw_binary(path: &Path) -> bool {
    path.extension()
        .and_then(|part| part.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("bin"))
}

fn eligible_firmware(path: &Path, protocol: Option<Protocol>) -> bool {
    let Some(extension) = path.extension().and_then(|extension| extension.to_str()) else {
        return false;
    };
    if extension.eq_ignore_ascii_case("fff") {
        return protocol != Some(Protocol::Uf2);
    }
    match protocol {
        Some(Protocol::Uf2) => extension.eq_ignore_ascii_case("uf2"),
        Some(Protocol::Picoboot) => ["uf2", "elf", "bin", "hex"]
            .iter()
            .any(|format| extension.eq_ignore_ascii_case(format)),
        Some(Protocol::Esp) => {
            extension.eq_ignore_ascii_case("bin") || extension.eq_ignore_ascii_case("json")
        }
        _ => ["bin", "hex", "elf"]
            .iter()
            .any(|format| extension.eq_ignore_ascii_case(format)),
    }
}

fn file_label(path: &Path) -> String {
    clean_path_label(
        &path
            .file_name()
            .unwrap_or(path.as_os_str())
            .to_string_lossy(),
    )
}

fn panel(title: &str) -> Block<'_> {
    Block::default()
        .title(title)
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(MUTED))
}

fn render_text(frame: &mut Frame<'_>, area: Rect, title: &str, text: &str) {
    frame.render_widget(
        Paragraph::new(text)
            .block(panel(title))
            .wrap(Wrap { trim: true }),
        area,
    );
}

struct TerminalMode {
    screen_ready: bool,
}

impl TerminalMode {
    fn enter() -> Result<Self> {
        terminal::enable_raw_mode()?;
        let mut guard = Self {
            screen_ready: false,
        };
        execute!(
            io::stdout(),
            EnterAlternateScreen,
            Hide,
            MoveTo(0, 0),
            terminal::Clear(ClearType::FromCursorDown)
        )?;
        guard.screen_ready = true;
        let _ = execute!(io::stdout(), EnableBracketedPaste);
        Ok(guard)
    }
}

impl Drop for TerminalMode {
    fn drop(&mut self) {
        let _ = execute!(io::stdout(), DisableBracketedPaste);
        if self.screen_ready {
            // tmux can put a full-screen erase into scrollback when the alternate
            // screen is disabled. Erase the first row and the remaining rows separately.
            let _ = execute!(
                io::stdout(),
                MoveTo(0, 0),
                terminal::Clear(ClearType::CurrentLine),
                MoveTo(0, 1),
                terminal::Clear(ClearType::FromCursorDown),
                MoveTo(0, 0)
            );
        }
        let _ = execute!(io::stdout(), LeaveAlternateScreen, Show);
        let _ = terminal::disable_raw_mode();
    }
}

pub fn run() -> Result<()> {
    run_with_port_policy(false)
}

pub(crate) fn run_with_port_policy(kill_process: bool) -> Result<()> {
    run_menu(kill_process, false)
}

pub(crate) fn run_rename(kill_process: bool) -> Result<()> {
    run_menu(kill_process, true)
}

fn run_menu(kill_process: bool, rename: bool) -> Result<()> {
    let _guard = crate::access::PortPolicy::Keep.install();
    let _mode = TerminalMode::enter()?;
    let (sender, receiver) = mpsc::channel();
    let scanner = sender.clone();
    thread::spawn(move || {
        let mut watcher = devices::Hotplug::start();
        loop {
            let result = devices::scan();
            if scanner
                .send(Message::Snapshot(result, watcher.removals()))
                .is_err()
            {
                break;
            }
            thread::sleep(devices::POLL_INTERVAL);
        }
    });
    let mut terminal = Terminal::new(CrosstermBackend::new(io::stdout()))?;
    let mut app = App::new(sender);
    app.kill_process = kill_process;
    if rename {
        app.open_home_item(home::RENAME);
    }
    app.logo_corners = logo::Corners::detect();
    event_loop(&mut terminal, &receiver, app)
}

fn event_loop(
    terminal: &mut Terminal<CrosstermBackend<Stdout>>,
    receiver: &Receiver<Message>,
    mut app: App,
) -> Result<()> {
    let result = (|| -> Result<()> {
        loop {
            app.poll_monitor();
            for message in receiver.try_iter().take(128) {
                app.message(message);
            }
            if app.quit_after_upload && !app.operation_active() {
                return Ok(());
            }
            terminal.draw(|frame| app.render(frame))?;
            if event::poll(TICK)? {
                match event::read()? {
                    Event::Key(key) if app.key(key) => return Ok(()),
                    Event::Paste(text) if app.port_consent.is_none() => {
                        if let Some(input) = app.path_input.as_mut() {
                            input.insert(&clean_path_label(&text));
                            app.status = app.path_hint().into();
                        } else if app.list_search_available() {
                            app.list_search.insert(&text);
                            app.list_search_changed();
                        } else if app.screen == Screen::Monitor && app.text_entry_active() {
                            if app.monitor_input.len() + text.len() <= 8192 {
                                app.monitor_input.push_str(&clean_path_label(&text));
                            }
                        } else if app.screen == Screen::Input
                            && (!matches!(app.edit, Some(Edit::UsbName))
                                || app.editable_usb_field())
                        {
                            app.input.insert(&clean_path_label(&text));
                        } else if let Some(wizard) = &mut app.can_wizard {
                            wizard.paste(&clean_path_label(&text));
                        }
                    }
                    _ => {}
                }
            }
        }
    })();
    if result.is_err() && app.operation_active() {
        app.cancel.request();
        app.port_consent.take();
        app.quit_after_upload = true;
        while app.operation_active() {
            match receiver.recv() {
                Ok(message) => app.message(message),
                Err(_) => break,
            }
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn port_conflict() -> PortConflict {
        PortConflict {
            port: "COM4".into(),
            owners: vec![crate::access::Owner {
                pid: 42,
                program: "monitor".into(),
                klipper: false,
            }],
        }
    }

    #[test]
    fn port_consent_requires_an_explicit_yes_for_the_current_operation() {
        let (sender, _) = mpsc::channel();
        let mut app = App::new(sender);
        let operation = app.begin_operation();
        for (selection, confirm, answer) in [
            (&[][..], KeyCode::Enter, false),
            (&[KeyCode::Right][..], KeyCode::Enter, true),
            (&[KeyCode::Right, KeyCode::Left][..], KeyCode::Enter, false),
            (&[KeyCode::Char('y')][..], KeyCode::Esc, false),
        ] {
            let (reply, result) = mpsc::channel();
            app.message(Message::PortConsent(operation, port_conflict(), reply));
            for &key in selection {
                app.key(KeyEvent::new(key, KeyModifiers::NONE));
                assert_eq!(result.try_recv(), Err(mpsc::TryRecvError::Empty));
            }
            app.key(KeyEvent::new(confirm, KeyModifiers::NONE));
            assert_eq!(result.try_recv(), Ok(answer));
            assert!(app.port_consent.is_none());
        }
        let (reply, result) = mpsc::channel();
        app.message(Message::PortConsent(operation + 1, port_conflict(), reply));
        assert!(result.recv().is_err());
    }

    #[test]
    fn port_consent_highlights_the_choice_and_scrolls_processes_above_it() -> Result<()> {
        use ratatui::backend::TestBackend;

        for (width, height) in [(100, 25), (40, 15), (24, 8)] {
            let mut app = App::new(mpsc::channel().0);
            app.purpose = Purpose::Reset;
            let operation = app.begin_operation();
            let mut conflict = port_conflict();
            conflict
                .owners
                .extend((43..=70).map(|pid| crate::access::Owner {
                    pid,
                    program: "serial-client".into(),
                    klipper: false,
                }));
            let (reply, _result) = mpsc::channel();
            app.message(Message::PortConsent(operation, conflict, reply));
            let mut terminal = Terminal::new(TestBackend::new(width, height))?;
            for (label, color, detail) in [("No", ACTION_KEY, "COM4"), ("Yes", ACCENT, "PID 70")] {
                terminal.draw(|frame| app.render(frame))?;
                let buffer = terminal.backend().buffer();
                let rows = (0..height)
                    .map(|y| {
                        (0..width)
                            .map(|x| buffer[(x, y)].symbol())
                            .collect::<String>()
                    })
                    .collect::<Vec<_>>();
                assert!(rows.iter().any(|row| row.contains(detail)), "{rows:?}");
                let (y, x) = rows
                    .iter()
                    .enumerate()
                    .find_map(|(y, row)| {
                        row.split_once(&format!("› {label}"))
                            .map(|(before, _)| (y, before.chars().count()))
                    })
                    .expect("selected choice");
                assert_eq!(buffer[(x as u16 + 2, y as u16)].bg, color);
                app.key(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE));
                for _ in 0..app.detail_max_scroll.get().div_ceil(8) {
                    app.key(KeyEvent::new(KeyCode::PageDown, KeyModifiers::NONE));
                }
            }
        }
        Ok(())
    }

    #[test]
    fn pico_usb_selection_accepts_bin_from_browser_and_typed_path() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let image = directory.path().join("blink.bin");
        fs::write(&image, [0x42; 256])?;
        let (sender, receiver) = mpsc::channel();
        let mut app = App::new(sender);
        app.device = Some(Device {
            vid: Some(0x2e8a),
            pid: Some(0x0003),
            location: Some("usb:1:2".into()),
            boot_protocol: Some(Protocol::Uf2),
            board_candidates: vec!["pico".into()],
            ..Device::default()
        });
        app.select_board(boards::get("pico")?);
        assert_eq!(app.settings.protocol, Some(Protocol::Picoboot));
        assert!(!app.settings.allow_unverified);
        assert_eq!(
            app.directory.as_deref(),
            Some(std::env::current_dir()?.as_path())
        );
        assert!(app.load_directory(directory.path().to_owned()));
        assert!(app.files.iter().any(|entry| entry.path == image));
        app.path_input = Some(PathInput::new("blink.bin".into()));
        app.path_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(app.screen == Screen::Review);
        app.message(receiver.recv_timeout(Duration::from_secs(5))?);
        let plan = app.prepared.as_ref().expect("Pico BIN preflight");
        assert_eq!(plan.protocol, Protocol::Picoboot);
        assert_eq!(plan.firmware.segments[0].address, 0x1000_0000);
        Ok(())
    }

    fn verification_app() -> App {
        let (sender, _) = mpsc::channel();
        let mut app = App::new(sender);
        app.set_screen(Screen::Devices);
        app.scan_ready = true;
        app.devices = (1..=2)
            .map(|id| Device {
                id: format!("usb:{id}"),
                attachment: format!("attachment-{id}"),
                location: Some(format!("usb:1:{id}")),
                serial: Some(format!("test-{id}")),
                name: format!("Test board {id}"),
                vid: Some(0x2341),
                pid: Some(0x003e),
                ports: vec![PathBuf::from(format!("port-{id}"))],
                board_candidates: vec!["arduino-due-native".into()],
                ..Device::default()
            })
            .collect();
        app
    }

    #[test]
    fn device_picker_shows_distinct_serial_ids_for_identical_boards() -> Result<()> {
        let mut app = verification_app();
        app.purpose = Purpose::McuInfo;
        let ids = [
            "usb-Klipper_sam3x8e_203220444D3547503231303030303134-if00",
            "usb-Klipper_sam3x8e_203220444D3547503138303231303134-if00",
        ];
        for (device, id) in app.devices.iter_mut().zip(ids) {
            device.serial_by_id = vec![PathBuf::from(format!("/dev/serial/by-id/{id}"))];
        }
        let render = |app: &App, width| -> Result<String> {
            let mut terminal = Terminal::new(ratatui::backend::TestBackend::new(width, 25))?;
            terminal.draw(|frame| app.render_devices(frame, frame.area()))?;
            let buffer = terminal.backend().buffer();
            Ok((0..25)
                .map(|y| {
                    (0..width)
                        .map(|x| buffer[(x, y)].symbol())
                        .collect::<String>()
                })
                .collect::<Vec<_>>()
                .join("\n"))
        };
        let wide = render(&app, 180)?;
        for id in ids {
            assert!(wide.contains(id));
        }
        for (index, id) in ids.into_iter().enumerate() {
            app.index = index;
            assert!(render(&app, 80)?.contains(id));
            assert_eq!(app.devices[index].ports.len(), 1);
        }
        Ok(())
    }

    #[test]
    fn setup_guidance_resumes_only_the_selected_attachment() {
        let mut app = verification_app();
        let other = app.devices[1].clone();
        let mut selected = app.devices[0].clone();
        let issue = devices::AccessIssue {
            transport: devices::AccessTransport::Serial,
            reason: devices::AccessReason::DriverMissing,
            os_code: Some(28),
            interface: None,
            port: None,
            message: "Run fff setup".into(),
            windows_instance: None,
        };
        selected.access.push(issue.clone());
        app.wait_for_access(selected.clone(), &issue, false);
        app.devices = vec![other];
        app.resume_after_setup();
        assert!(app.waiting_for_access.is_some());
        app.devices.push(selected.clone());
        app.resume_after_setup();
        assert!(app.waiting_for_access.is_some());
        selected.access.clear();
        app.devices[1] = selected.clone();
        app.resume_after_setup();
        assert!(app.waiting_for_access.is_none());
        assert_eq!(app.device.as_ref().map(|d| &d.id), Some(&selected.id));
        assert!(!app.operation_active());
    }

    fn klipper_due(device: &mut Device) {
        device.name = "P400_Printhead_Motherboard_sam3x8e".into();
        device.vid = Some(0x1d50);
        device.pid = Some(0x614e);
        device.usb_manufacturer = Some("Klipper".into());
        device.board_candidates = vec!["arduino-due-native".into()];
        device.ports.truncate(1);
    }

    #[test]
    fn select_then_enter_confirms_the_highlighted_device() {
        let mut app = verification_app();
        app.index = 1;
        app.key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE));
        assert!(app.screen == Screen::Identify);
        let mut repeat = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
        repeat.kind = KeyEventKind::Repeat;
        app.key(repeat);
        assert!(app.screen == Screen::Identify);
        app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(app.screen == Screen::Files);
        assert_eq!(app.device.unwrap().id, "usb:2");
    }

    #[test]
    fn replug_verifies_only_the_selected_device() {
        let mut app = verification_app();
        app.index = 1;
        app.key(KeyEvent::new(KeyCode::Char('i'), KeyModifiers::NONE));
        let now = Instant::now();
        app.devices[0].attachment = "other-replugged".into();
        app.observe_verification(&[], now);
        app.observe_verification(&[], now + Duration::from_secs(2));
        assert!(app.screen == Screen::Identify);
        app.devices[1].attachment = "selected-replugged".into();
        let later = now + Duration::from_secs(3);
        app.observe_verification(&[], later);
        app.observe_verification(&[], later + Duration::from_secs(2));
        assert!(app.screen == Screen::Files);
        assert_eq!(app.device.unwrap().id, "usb:2");
    }

    #[test]
    fn board_not_connected_opens_profiles_only_for_flash_with_other_boards_present() {
        let mut app = verification_app();
        app.purpose = Purpose::Rename;
        klipper_due(&mut app.devices[0]);
        app.key(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE));
        assert!(app.screen == Screen::Input);
        app.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        app.key(KeyEvent::new(KeyCode::Char('B'), KeyModifiers::SHIFT));
        assert!(app.screen == Screen::Devices);
        app.purpose = Purpose::Flash;
        assert!(app.shortcuts().contains(&"[B] Board not connected"));
        app.key(KeyEvent::new(KeyCode::Char('B'), KeyModifiers::SHIFT));
        assert!(app.screen == Screen::Profiles && app.purpose == Purpose::Flash);
        assert!(app.device.is_none() && !app.operation_active());
        assert!(app.profiles.iter().any(|b| b.id == "arduino-due-native"));
        assert!(
            !app.profiles
                .iter()
                .any(|b| b.id == "arduino-due-programming")
        );
    }

    #[test]
    fn shortcuts_follow_the_selected_mode_and_device_availability() {
        let mut app = verification_app();
        let keys = app.shortcuts();
        assert!(keys.contains(&"[ENTER] Select") && keys.contains(&"[P] Programmer"));
        assert!(!keys.iter().any(|key| key.contains("Monitor")
            || key.contains("Name")
            || key.contains("Bootloader")));

        app.purpose = Purpose::Monitor;
        let keys = app.shortcuts();
        assert!(keys.contains(&"[ENTER] Monitor"));
        assert!(!keys.iter().any(|key| key.contains("Programmer")
            || key.contains("Bootloader")
            || key.contains("Rename")));
        app.key(KeyEvent::new(KeyCode::Char('B'), KeyModifiers::NONE));
        assert!(app.screen == Screen::Devices);

        app.purpose = Purpose::Rename;
        klipper_due(&mut app.devices[0]);
        assert_eq!(app.shortcuts(), ["[ESC] Home", "[ENTER] Rename"]);
        app.key(KeyEvent::new(KeyCode::Char('P'), KeyModifiers::NONE));
        assert!(app.screen == Screen::Devices && app.status.is_empty());
        app.devices.clear();
        assert_eq!(app.shortcuts(), ["[ESC] Home"]);
    }

    #[test]
    fn shortcuts_omit_unavailable_file_and_flash_operations() {
        let mut app = verification_app();
        app.set_screen(Screen::Files);
        app.directory = None;
        app.files.clear();
        assert_eq!(app.shortcuts(), ["[ESC] Back", "[TAB] Path"]);

        app.board = Some(boards::get("esp32").unwrap());
        app.files.push(Entry {
            path: "firmware.bin".into(),
            directory: false,
            size: Some(4),
        });
        assert!(app.shortcuts().contains(&"[+] Add"));
        app.purpose = Purpose::Extract;
        assert!(!app.shortcuts().contains(&"[+] Add"));
        app.purpose = Purpose::Flash;
        assert!(!app.shortcuts().contains(&"[RIGHT] Folder"));
        assert!(!app.shortcuts().contains(&"[F] Review"));
        app.segments.push((0x1000, "firmware.bin".into()));
        assert!(app.shortcuts().contains(&"[F] Review"));
        app.files[0].directory = true;
        assert!(app.shortcuts().contains(&"[RIGHT] Folder"));
        assert!(!app.shortcuts().contains(&"[+] Add"));
        app.focus_path();
        assert_eq!(app.quit_shortcut(), "[CTRL+Q] Quit");
        assert_eq!(
            app.shortcuts(),
            ["[ESC] Files", "[TAB] Complete", "[ENTER] Open"]
        );
        assert!(!app.key(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE)));
        assert!(!app.key(KeyEvent::new(KeyCode::Char('Q'), KeyModifiers::SHIFT)));
        assert!(app.key(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::CONTROL)));
        app.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(app.screen == Screen::Files && app.path_input.is_none());

        app.set_screen(Screen::Review);
        assert!(!app.shortcuts().contains(&"[ENTER] Upload"));
        app.set_screen(Screen::Advanced);
        app.board = Some(boards::get("stm32f411ce").unwrap());
        app.settings.protocol = Some(Protocol::Swd);
        app.source = Some(Source::File {
            path: "firmware.elf".into(),
            offset: None,
        });
        assert!(
            !app.shortcuts()
                .iter()
                .any(|key| ["[O] Address", "[B] Baud", "[C] Erase"].contains(key))
        );
        let erase = app.settings.erase;
        app.key(KeyEvent::new(KeyCode::Char('B'), KeyModifiers::NONE));
        app.key(KeyEvent::new(KeyCode::Char('C'), KeyModifiers::NONE));
        assert!(app.screen == Screen::Advanced && app.settings.erase == erase);
    }

    #[test]
    fn file_browser_arrows_open_folders_and_restore_the_previous_selection() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let folder = temp.path().join("second folder");
        fs::create_dir(temp.path().join("first folder"))?;
        fs::create_dir(&folder)?;
        fs::write(folder.join("firmware.bin"), [0; 8])?;

        let mut app = verification_app();
        assert!(app.load_directory(temp.path().to_owned()));
        app.key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        app.key(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE));
        assert_eq!(app.directory.as_deref(), Some(folder.as_path()));
        app.key(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE));
        assert!(app.source.is_none());
        app.key(KeyEvent::new(KeyCode::Left, KeyModifiers::NONE));
        assert_eq!(app.directory.as_deref(), Some(temp.path()));
        assert_eq!(app.files[app.index].path, folder);
        Ok(())
    }

    #[test]
    fn file_browser_path_field_completes_and_opens_relative_paths_with_spaces() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let folder = temp.path().join("Project One");
        fs::create_dir(&folder)?;
        fs::create_dir(temp.path().join("Project Two"))?;
        let firmware = folder.join("firmware image.bin");
        fs::write(&firmware, [0; 8])?;
        fs::write(folder.join("firmware image.txt"), [])?;

        let mut app = verification_app();
        app.board = Some(boards::get("arduino-due-native")?);
        assert!(app.load_directory(temp.path().to_owned()));
        let tab = KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE);
        let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
        app.key(tab);
        app.path_input.as_mut().unwrap().insert("Pro");
        app.key(tab);
        assert_eq!(app.path_input.as_ref().unwrap().value, "Project ");
        assert!(app.status.contains("Project Two"));
        app.key(KeyEvent::new(KeyCode::Char('O'), KeyModifiers::SHIFT));
        app.key(tab);
        assert_eq!(
            app.path_input.as_ref().unwrap().value,
            format!("Project One{MAIN_SEPARATOR}")
        );
        app.key(enter);
        assert_eq!(app.directory.as_deref(), Some(folder.as_path()));

        app.key(tab);
        app.key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT));
        assert!(app.path_input.is_none());
        app.key(tab);
        app.path_input.as_mut().unwrap().insert("./firm");
        app.key(tab);
        assert_eq!(
            app.path_input.as_ref().unwrap().value,
            "./firmware image.bin"
        );
        app.key(enter);
        assert!(app.screen == Screen::Review);
        assert!(matches!(app.source, Some(Source::File { path, .. }) if path == firmware));
        Ok(())
    }

    #[test]
    fn file_browser_path_resolves_home_and_parent_components() -> Result<()> {
        let Some(home) = std::env::home_dir() else {
            return Ok(());
        };
        assert_eq!(resolve_path(None, "~")?, home);
        assert_eq!(resolve_path(None, "~/test/../folder")?, home.join("folder"));
        assert_eq!(
            resolve_path(Some(&home.join("child")), "../sibling")?,
            home.join("sibling")
        );
        #[cfg(windows)]
        {
            assert_eq!(resolve_path(None, "C:")?, PathBuf::from(r"C:\"));
            assert_eq!(
                resolve_path(Some(&home), r"\\server\share\temp\..\firmware")?,
                PathBuf::from(r"\\server\share\firmware")
            );
        }
        Ok(())
    }

    #[test]
    fn layout_survives_wide_portrait_and_tiny_terminals() -> Result<()> {
        use ratatui::backend::TestBackend;
        for (columns, rows) in [
            (160, 25),
            (120, 25),
            (80, 25),
            (40, 35),
            (160, 18),
            (120, 18),
            (80, 18),
            (40, 15),
            (22, 8),
            (3, 1),
            (2, 2),
            (1, 1),
        ] {
            let (sender, _) = mpsc::channel();
            let mut app = App::new(sender);
            let backend = TestBackend::new(columns, rows);
            let mut terminal = Terminal::new(backend)?;
            for screen in [
                Screen::Home,
                Screen::Settings,
                Screen::Devices,
                Screen::Identify,
                Screen::Profiles,
                Screen::Ports,
                Screen::Files,
                Screen::Review,
                Screen::Advanced,
                Screen::Input,
                Screen::Help,
                Screen::Result,
                Screen::Upload,
            ] {
                app.set_screen(screen);
                terminal.draw(|frame| app.render(frame))?;
                if columns >= 40 && rows >= 15 {
                    let buffer = terminal.backend().buffer();
                    let footer_start = rows
                        - shortcut_lines(
                            &app.shortcuts(),
                            columns,
                            app.quit_shortcut(),
                            app.help_available(),
                        )
                        .len() as u16;
                    let first = (0..columns)
                        .map(|column| buffer[(column, footer_start)].symbol())
                        .collect::<String>();
                    assert!((0..columns).all(|column| {
                        let cell = &buffer[(column, footer_start - 1)];
                        cell.symbol() == " " && cell.bg == Color::Reset
                    }));
                    assert_eq!(
                        first.starts_with(" [ESC]"),
                        !matches!(screen, Screen::Home | Screen::Upload)
                    );
                    let last = (0..columns)
                        .map(|column| buffer[(column, rows - 1)].symbol())
                        .collect::<String>();
                    assert!(last.ends_with(&format!("{} ", app.quit_shortcut())));
                    assert_eq!(last.contains(HELP_SHORTCUT), app.help_available());
                    for shortcut in app.shortcuts() {
                        assert!((footer_start..rows).any(|row| {
                            (0..columns)
                                .map(|column| buffer[(column, row)].symbol())
                                .collect::<String>()
                                .contains(shortcut)
                        }));
                    }
                    if screen == Screen::Home {
                        let rendered = (0..rows)
                            .map(|row| {
                                (0..columns)
                                    .map(|column| buffer[(column, row)].symbol())
                                    .collect::<String>()
                            })
                            .collect::<Vec<_>>()
                            .join("\n");
                        for item in home::visible_items().map(|index| home::ITEMS[index]) {
                            assert!(rendered.contains(item), "Missing home item {item}");
                        }
                        if rows >= 25 {
                            assert!(rendered.contains("╭─────╮ ╭─────╮ ╭─────╮"));
                            assert!(rendered.contains("│ ╭───╯ ╰───╮ │ │ ╭───╯"));
                        }
                        assert!(!rendered.contains("F L A S H I N G"));
                        assert!(!rendered.contains('▀'));
                        assert!((1..footer_start).all(|row| {
                            (0..columns).all(|column| buffer[(column, row)].bg != Color::White)
                        }));
                    }
                    if screen == Screen::Devices {
                        let box_bottom = (0..rows)
                            .find(|row| buffer[(0, *row)].symbol() == "╰")
                            .unwrap();
                        let instruction_row = (0..rows)
                            .find(|row| {
                                (0..columns)
                                    .map(|column| buffer[(column, *row)].symbol())
                                    .collect::<String>()
                                    .contains("Scanning USB")
                            })
                            .unwrap();
                        assert!(instruction_row > box_bottom);
                        let line = (0..columns)
                            .map(|column| buffer[(column, instruction_row)].symbol())
                            .collect::<String>();
                        let left = line.len() - line.trim_start().len();
                        let right = line.len() - line.trim_end().len();
                        assert!(left.abs_diff(right) <= 1);
                    }
                    for shortcut in app.shortcuts() {
                        let key = shortcut
                            .split_once('[')
                            .unwrap()
                            .1
                            .split_once(']')
                            .unwrap()
                            .0;
                        assert_eq!(key, key.to_ascii_uppercase());
                    }
                }
                if screen == Screen::Files && columns >= 40 && rows >= 15 {
                    let buffer = terminal.backend().buffer();
                    assert!((0..rows).any(|row| {
                        (0..columns)
                            .map(|column| buffer[(column, row)].symbol())
                            .collect::<String>()
                            .starts_with("Absolute path:")
                    }));
                }
            }
            let buffer = terminal.backend().buffer();
            let top = (0..columns)
                .map(|column| buffer[(column, 0)].symbol())
                .collect::<String>();
            let content_width = usize::from(bar_content_width(columns));
            let name = DISPLAY_NAME.chars().take(content_width).collect::<String>();
            assert!(top.starts_with(&format!(" {name}")));
            assert!(top.ends_with(' '));
            if content_width > DISPLAY_NAME.len() + VERSION.len() + 1 {
                assert!(top.ends_with(&format!("v{VERSION} ")));
            }
            assert!(
                (0..columns).all(|column| buffer[(column, 0)].bg == BAR_BACKGROUND
                    && buffer[(column, 0)].fg == ON_ACCENT)
            );
            if columns >= 40 && rows >= 15 {
                let footer = (0..columns)
                    .map(|column| buffer[(column, rows - 1)].symbol())
                    .collect::<String>();
                assert!(!footer.contains("[ESC]"));
                assert!(footer.ends_with(&format!("{QUIT_SHORTCUT} ")));
                assert!(!footer.contains(HELP_SHORTCUT));
                assert_eq!(buffer[(columns - 1, rows - 1)].bg, BAR_BACKGROUND);
                assert_eq!(buffer[(0, rows - 1)].fg, ON_ACCENT);

                app.set_screen(Screen::Devices);
                terminal.draw(|frame| app.render(frame))?;
                let buffer = terminal.backend().buffer();
                let footer_rows = (1..rows)
                    .rev()
                    .take_while(|&row| buffer[(0, row)].bg == BAR_BACKGROUND)
                    .collect::<Vec<_>>();
                for shortcut in app.shortcuts() {
                    assert!(footer_rows.iter().any(|&row| {
                        (0..columns)
                            .map(|column| buffer[(column, row)].symbol())
                            .collect::<String>()
                            .contains(shortcut)
                    }));
                }
            }
        }
        Ok(())
    }

    #[test]
    fn both_due_ports_open_passive_bootloader_setup() -> Result<()> {
        let mut app = verification_app();
        let native = &mut app.devices[0];
        native.vid = Some(0x1209);
        native.pid = Some(1);
        native.usb_revision = Some(0x0102);
        native.name = "FFF Arduino Due Blink".into();
        native.ports = vec!["COM34".into()];
        let programming = &mut app.devices[1];
        programming.pid = Some(0x003d);
        programming.ports = vec!["COM43".into()];
        programming.board_candidates = vec!["arduino-due-programming".into()];
        let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
        let esc = KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE);
        let render = |app: &App, width| -> Result<String> {
            let mut terminal = Terminal::new(ratatui::backend::TestBackend::new(width, 31))?;
            terminal.draw(|frame| app.render(frame))?;
            Ok(terminal.backend().to_string())
        };
        app.open_home_item(home::BOOTLOADER);
        let list = render(&app, 178)?;
        assert!(list.contains("COM34") && list.contains("COM43"));
        assert!(list.contains("Prepare Native USB") && list.contains("Switch to Native USB"));
        assert!(list.contains("[ENTER] Select"));
        for (index, title, action) in [
            (
                1,
                "Prepare Due Programming Port",
                "Check the same USB socket",
            ),
            (0, "Prepare Due Native USB", "Start SAM-BA without erasing"),
        ] {
            app.index = index;
            assert!(app.can_select_device());
            assert!(render(&app, 80)?.contains(if index == 0 { "COM34" } else { "COM43" }));
            app.key(enter);
            assert!(app.screen == Screen::Review && !app.operation_active());
            assert!(app.enter_hint().unwrap().contains(action));
            let review = render(&app, 125)?;
            assert!(review.contains(title) && review.contains("ATmega16U2"));
            app.key(KeyEvent::new(KeyCode::Char('w'), KeyModifiers::NONE));
            assert!(!app.operation_active());
            if index == 1 {
                app.key(esc);
                assert!(app.screen == Screen::Devices);
            }
        }
        let mut rom = app.devices[0].clone();
        rom.vid = Some(0x03eb);
        rom.pid = Some(0x6124);
        rom.boot_protocol = Some(Protocol::SamBa);
        rom.ports = vec!["COM39".into()];
        let id = app.begin_operation();
        app.message(Message::BridgePrepared(id, Ok(rom)));
        assert!(app.screen == Screen::Review && app.bridge_wired());
        assert!(!app.operation_active());
        let review = render(&app, 125)?;
        assert!(review.contains("COM39") && review.contains("[ENTER] Confirm wiring and flash"));
        #[cfg(feature = "showcase")]
        {
            // Exercise the real key handling without starting a hardware worker.
            app.showcase = true;
            app.key(enter);
            assert!(app.screen == Screen::Upload && app.operation_active());
            assert_eq!(app.upload_bytes, 16384);
        }
        Ok(())
    }

    #[test]
    fn wired_install_ignores_w_and_repeated_enter() {
        let mut app = verification_app();
        let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
        app.open_home_item(home::MCU_INFO);
        app.key(enter);
        assert!(app.screen == Screen::McuInfo && !app.operation_active());
        assert!(matches!(app.mcu_info_result, Some(Ok(_))));
        app.open_home_item(home::BOOTLOADER);
        assert!(app.can_select_device());
        app.key(enter);
        assert!(app.screen == Screen::Review && !app.operation_active());
        assert_eq!(app.bridge_route(), Some(bridge::Route::Native));
        assert!(app.enter_hint().unwrap().contains("Check for SAM-BA"));
        app.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        app.devices[0].vid = Some(0x03eb);
        app.devices[0].pid = Some(0x6124);
        app.devices[0].boot_protocol = Some(Protocol::SamBa);
        app.key(enter);
        assert!(app.screen == Screen::Profiles);
        assert_eq!(app.profiles.len(), crate::usb_name::fff::MODELS.len());
        app.key(enter);
        assert!(app.screen == Screen::Review && app.bridge_wired());
        let mut repeat = enter;
        repeat.kind = KeyEventKind::Repeat;
        app.key(repeat);
        for key in ['w', 'W'] {
            app.key(KeyEvent::new(KeyCode::Char(key), KeyModifiers::NONE));
        }
        assert!(app.screen == Screen::Review && !app.operation_active());
        assert_eq!(app.enter_hint(), Some("[ENTER] Confirm wiring and flash"));
    }

    #[test]
    fn home_hides_upcoming_items_and_selects_the_visible_row() -> Result<()> {
        let (sender, _) = mpsc::channel();
        let mut app = App::new(sender);
        let mut terminal = Terminal::new(ratatui::backend::TestBackend::new(40, 11))?;
        terminal.draw(|frame| app.render_home_menu(frame, frame.area()))?;
        let buffer = terminal.backend().buffer();
        let rendered: String = buffer.content.iter().map(|cell| cell.symbol()).collect();
        assert!(rendered.contains("Flash Bootloader") && !rendered.contains("Settings"));

        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        for (code, index) in [
            (KeyCode::Up, home::FLASH),
            (KeyCode::Down, home::RESET),
            (KeyCode::Down, home::ERASE),
            (KeyCode::Down, home::EXTRACT),
            (KeyCode::Down, home::MONITOR),
            (KeyCode::Down, home::BOOTLOADER),
            (KeyCode::Down, home::RENAME),
            (KeyCode::Up, home::BOOTLOADER),
            (KeyCode::Up, home::MONITOR),
            (KeyCode::End, home::MCU_INFO),
            (KeyCode::Down, home::MCU_INFO),
            (KeyCode::Home, home::FLASH),
        ] {
            app.key(key(code));
            assert!(app.screen == Screen::Home);
            assert_eq!(app.index, index);
            terminal.draw(|frame| app.render_home_menu(frame, frame.area()))?;
            let selected = terminal
                .backend()
                .buffer()
                .content
                .chunks(40)
                .map(|row| row.iter().map(|cell| cell.symbol()).collect::<String>())
                .find(|row| row.contains('›'))
                .unwrap();
            assert!(selected.contains(home::ITEMS[index]));
        }
        for shortcut in ['b', 'B', 's', 'S'] {
            app.key(key(KeyCode::Char(shortcut)));
            assert!(app.screen == Screen::Home && app.index == 0);
        }
        {
            let index = home::SETTINGS;
            app.index = index;
            app.key(key(KeyCode::Enter));
            assert!(app.screen == Screen::Home && app.home_index == 0);
        }
        Ok(())
    }

    #[test]
    fn pico_profiles_show_wifi_labels_on_narrow_and_wide_screens() -> Result<()> {
        let mut app = App::new(mpsc::channel().0);
        app.set_screen(Screen::Profiles);
        let profiles = [
            ("pico", "Pico / Pico H", "(no WiFi)"),
            ("pico-w", "Pico W / Pico WH", "(WiFi)"),
            ("pico-2", "Pico 2", "(no WiFi)"),
            ("pico-2-w", "Pico 2 W", "(WiFi)"),
        ];
        app.profiles = profiles
            .iter()
            .map(|(id, _, _)| boards::get(id))
            .collect::<Result<_>>()?;
        for width in [40, 65, 80, 103, 104, 120] {
            let mut terminal = Terminal::new(ratatui::backend::TestBackend::new(width, 22))?;
            terminal.draw(|frame| app.render(frame))?;
            let rows = terminal
                .backend()
                .buffer()
                .content
                .chunks(usize::from(width))
                .map(|row| row.iter().map(|cell| cell.symbol()).collect::<String>())
                .collect::<Vec<_>>();
            for (_, variant, label) in profiles {
                assert!(
                    rows.iter()
                        .any(|row| row.contains(variant) && row.contains(label)),
                    "{variant} at width {width}: {rows:?}"
                );
            }
        }
        Ok(())
    }

    #[test]
    fn narrow_home_shows_the_compact_operation_names_without_escape_hint() -> Result<()> {
        let (sender, _) = mpsc::channel();
        let app = App::new(sender);
        let width = 30u16;
        let mut terminal = Terminal::new(ratatui::backend::TestBackend::new(width, 22))?;
        terminal.draw(|frame| app.render(frame))?;
        let lines = terminal
            .backend()
            .buffer()
            .content
            .chunks(usize::from(width))
            .map(|line| line.iter().map(|cell| cell.symbol()).collect::<String>())
            .collect::<Vec<_>>();
        let first = lines
            .iter()
            .position(|line| line.contains("Operations"))
            .unwrap()
            + 1;
        for (row, name) in [
            "Flash", "Reset", "Erase", "Extract", "Monitor", "BLoader", "Rename", "Info",
        ]
        .into_iter()
        .enumerate()
        {
            let line = lines[first + row].trim_matches(['│', ' ', '›']);
            assert_eq!(line, name);
        }
        assert!(lines.iter().all(|line| !line.contains("[ESC] Home")));
        assert!(lines.iter().all(|line| !line.contains("Settings")));
        Ok(())
    }

    #[test]
    fn home_routes_actions_without_skipping_flash_confirmation() {
        assert_eq!(
            home::ITEMS,
            [
                "Flash Firmware",
                "Reset Controller",
                "Erase Flash",
                "Extract Firmware",
                "Serial Monitor",
                "Flash Bootloader",
                "Rename USB Device",
                "MCU Info",
                "Settings"
            ]
        );
        for width in [40, 120] {
            for (index, mode) in home::ITEMS.iter().enumerate() {
                if index == home::SETTINGS {
                    continue;
                }
                let mut app = verification_app();
                app.open_home_item(index);
                let mut terminal =
                    Terminal::new(ratatui::backend::TestBackend::new(width, 25)).unwrap();
                terminal.draw(|frame| app.render(frame)).unwrap();
                let buffer = terminal.backend().buffer();
                let expected = mode;
                let mode = format!("> {expected} <");
                let start = (width - mode.len() as u16) / 2;
                let title = (start..start + mode.len() as u16)
                    .map(|column| buffer[(column, 0)].symbol())
                    .collect::<String>();
                assert_eq!(title, mode);
                assert!((start..start + mode.len() as u16).all(|column| {
                    let cell = &buffer[(column, 0)];
                    cell.fg == ON_ACCENT
                        && cell.bg == BAR_BACKGROUND
                        && cell.modifier.contains(Modifier::BOLD)
                }));
                if index != home::FLASH {
                    assert!((0..width).all(|column| buffer[(column, 1)].fg != ACCENT));
                }
            }
        }
        let mut app = verification_app();
        let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
        let esc = KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE);
        app.open_home();
        app.key(enter);
        assert!(app.screen == Screen::Devices && app.purpose == Purpose::Flash);
        app.key(enter);
        assert!(app.screen == Screen::Files);

        app.open_home();
        app.key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::NONE));
        assert!(app.screen == Screen::Devices && app.purpose == Purpose::Reset);
        app.devices[0].board_candidates = vec!["arduino-due-programming".into()];
        app.devices[0].pid = Some(0x003d);
        app.key(enter);
        assert!(app.screen == Screen::Review);
        assert!(!app.resetting);
        app.key(esc);
        app.key(esc);
        assert!(app.screen == Screen::Home && app.index == home::RESET);

        app.key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        app.key(enter);
        assert!(app.screen == Screen::Devices && app.purpose == Purpose::Erase);
        app.key(esc);
        assert!(app.screen == Screen::Home && app.index == home::ERASE);
        app.key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        app.key(enter);
        assert!(app.screen == Screen::Devices && app.purpose == Purpose::Extract);
        app.key(esc);
        assert!(app.screen == Screen::Home && app.index == home::EXTRACT);
        app.key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        app.key(enter);
        assert!(app.screen == Screen::Devices && app.purpose == Purpose::Monitor);
        app.devices[0].ports.push("second-port".into());
        app.key(enter);
        assert!(app.screen == Screen::Ports);

        app.key(esc);
        app.key(esc);
        assert!(app.screen == Screen::Home && app.index == home::MONITOR);
        app.key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        assert_eq!(app.index, home::BOOTLOADER);
        app.key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        app.key(enter);
        assert!(app.screen == Screen::Devices && app.purpose == Purpose::Rename);
        klipper_due(&mut app.devices[0]);
        app.key(enter);
        assert!(app.screen == Screen::Input && matches!(app.edit, Some(Edit::UsbName)));
        assert_eq!(app.input.value, "P400_Printhead_Motherboard_sam3x8e");

        app.key(esc);
        app.key(esc);
        assert!(app.screen == Screen::Home && app.index == home::RENAME);
        app.key(KeyEvent::new(KeyCode::Char('m'), KeyModifiers::NONE));
        app.key(esc);
        assert!(app.screen == Screen::Home && app.index == home::MONITOR);
        let (sender, _) = mpsc::channel();
        let fresh = App::new(sender);
        assert_eq!(fresh.home_index, 0);
    }

    #[test]
    fn editing_the_usb_name_requires_confirmation_before_restarting_the_device() {
        let mut app = verification_app();
        app.purpose = Purpose::Rename;
        klipper_due(&mut app.devices[0]);
        let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
        app.key(enter);
        assert!(app.screen == Screen::Input);
        app.key(KeyEvent::new(KeyCode::Home, KeyModifiers::NONE));
        app.key(KeyEvent::new(KeyCode::Char('X'), KeyModifiers::NONE));
        app.key(enter);
        assert!(app.screen == Screen::Review && !app.operation_active());
        assert_eq!(app.input.value, "XP400_Printhead_Motherboard_sam3x8e");
    }

    #[test]
    fn usb_editor_keeps_edits_across_tabs_and_skips_the_hardware_serial() -> Result<()> {
        let mut app = verification_app();
        app.purpose = Purpose::Rename;
        app.devices[0].pid = Some(0x0042);
        app.devices[0].usb_manufacturer = Some("Arduino".into());
        app.devices[0].usb_product = None;
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        app.key(key(KeyCode::Enter));
        app.key(key(KeyCode::Tab));
        assert!(app.rename_edits.product.is_none());
        app.key(key(KeyCode::Tab));
        app.input = PathInput::at_end("M220".into());
        app.key(key(KeyCode::Tab));
        assert_eq!(app.rename_field, crate::usb_name::Field::Manufacturer);
        app.input = PathInput::at_end("Apium".into());
        app.key(key(KeyCode::Tab));
        assert_eq!(app.input.value, "M220");
        app.key(key(KeyCode::Enter));
        assert!(app.screen == Screen::Review && !app.operation_active());
        let next = app
            .rename_identity
            .as_ref()
            .unwrap()
            .validate(&app.rename_edits)?;
        assert_eq!(next.serial, app.devices[0].serial);
        assert_eq!(next.manufacturer.as_deref(), Some("Apium"));
        assert_eq!(next.product.as_deref(), Some("M220"));
        Ok(())
    }

    #[test]
    fn rename_displays_unknown_firmware_as_read_only() {
        let mut app = verification_app();
        app.open_home_item(home::RENAME);
        klipper_due(&mut app.devices[0]);
        app.devices[0].usb_manufacturer = Some("Arduino".into());
        app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(app.screen == Screen::Input && !app.editable_usb_field());
        app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(app.screen == Screen::Input && !app.operation_active());
    }

    #[test]
    fn mcu_info_starts_as_soon_as_the_endpoint_and_transport_are_selected() {
        let mut app = verification_app();
        app.devices = vec![Device {
            id: "adapter".into(),
            ports: vec!["port-a".into(), "port-b".into()],
            ..Device::default()
        }];
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        app.open_home_item(home::MCU_INFO);
        app.key(key(KeyCode::Enter));
        assert!(app.screen == Screen::Ports);
        app.key(key(KeyCode::Down));
        app.key(key(KeyCode::Enter));
        assert!(app.screen == Screen::McuInfo);
        assert_eq!(
            app.device.as_ref().unwrap().ports,
            [PathBuf::from("port-b")]
        );
        assert!(!app.operation_active());
        app.key(key(KeyCode::Char('s')));
        assert!(app.screen == Screen::Upload && app.operation_active());
        assert_eq!(app.settings.protocol, Some(Protocol::Stm32Uart));

        let operation = app.operation.unwrap();
        app.key(key(KeyCode::Esc));
        assert!(app.cancel.requested() && app.operation_active());
        app.message(Message::Inspected(operation, Err(anyhow!("cancelled"))));
        assert!(app.screen == Screen::McuInfo && !app.operation_active());
        assert!(
            app.mcu_info_result
                .as_ref()
                .unwrap()
                .as_ref()
                .unwrap_err()
                .contains("cancelled")
        );
        app.key(key(KeyCode::Esc));
        assert!(app.screen == Screen::Devices && app.settings.protocol.is_none());
    }

    #[test]
    fn mcu_info_starts_directly_for_a_detected_board() {
        let mut app = verification_app();
        app.devices = vec![Device {
            id: "mcu-info-test-device".into(),
            ports: vec!["test-port".into()],
            board_candidates: vec!["esp32".into()],
            ..Device::default()
        }];
        app.open_home_item(home::MCU_INFO);
        app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(app.screen == Screen::Upload && app.operation_active());
        assert_eq!(app.board.unwrap().id, "esp32");
    }

    #[test]
    fn shortcut_bar_is_white_on_red_even_when_wrapped() -> Result<()> {
        let width = 28;
        let lines = shortcut_lines(
            &["[ESC] Back", "[ENTER] Select", "[T] Allow USB disconnect"],
            width,
            QUIT_SHORTCUT,
            true,
        );
        let height = lines.len() as u16;
        assert!(height > 1);
        let mut terminal = Terminal::new(ratatui::backend::TestBackend::new(width, height))?;
        terminal.draw(|frame| frame.render_widget(shortcut_bar(lines), frame.area()))?;
        let buffer = terminal.backend().buffer();
        assert!(
            buffer
                .content
                .iter()
                .all(|cell| cell.fg == ON_ACCENT && cell.bg == BAR_BACKGROUND)
        );
        for row in 0..height {
            assert_eq!(buffer[(0, row)].symbol(), " ");
            assert_eq!(buffer[(width - 1, row)].symbol(), " ");
        }
        assert_eq!(buffer[(1, 0)].symbol(), "[");
        assert_eq!(buffer[(width - 2, height - 1)].symbol(), "t");
        Ok(())
    }

    #[test]
    fn absolute_path_label_uses_white_only_while_the_editor_is_focused() -> Result<()> {
        let mut app = verification_app();
        app.directory = Some(PathBuf::from("/firmware"));
        let mut terminal = Terminal::new(ratatui::backend::TestBackend::new(60, 1))?;
        for (focused, color) in [(false, MUTED), (true, Color::White)] {
            if focused {
                app.focus_path();
            }
            terminal.draw(|frame| app.render_path(frame, frame.area()))?;
            let buffer = terminal.backend().buffer();
            assert!((0.."Absolute path:".len() as u16).all(|x| buffer[(x, 0)].fg == color));
        }
        Ok(())
    }

    #[test]
    fn friendly_board_names_progress_and_result_survive_narrow_layouts() -> Result<()> {
        use ratatui::backend::TestBackend;
        let mut app = verification_app();
        app.devices[0].name = "sam3x8e".into();
        assert_eq!(
            app.device_name(&app.devices[0]),
            "Arduino Due (Native USB Port)"
        );
        let unknown = Device {
            name: "USB serial".into(),
            ..Device::default()
        };
        assert_eq!(app.device_name(&unknown), "USB serial");
        app.board = Some(boards::get("arduino-due-native")?);
        app.device = Some(app.devices[0].clone());
        app.upload_started = Some(Instant::now());
        app.upload_firmware = "arduino_due.bin".into();
        app.upload_bytes = 14336;
        for (columns, rows) in [(120, 25), (40, 15)] {
            let mut terminal = Terminal::new(TestBackend::new(columns, rows))?;
            let snapshot = |terminal: &Terminal<TestBackend>| {
                let buffer = terminal.backend().buffer();
                (0..rows)
                    .map(|row| {
                        (0..columns)
                            .map(|column| buffer[(column, row)].symbol())
                            .collect::<String>()
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            app.settings.erase = Erase::Chip;
            app.set_screen(Screen::Review);
            terminal.draw(|frame| app.render(frame))?;
            assert!(snapshot(&terminal).contains("FULL CHIP"));
            let operation = app.begin_operation();
            app.progress = Some(Progress {
                stage: flash::Stage::Writing,
                message: "Writing flash".into(),
                fraction: Some(0.375),
            });
            terminal.draw(|frame| app.render(frame))?;
            assert!(snapshot(&terminal).contains("Writing  38%"));
            app.progress.as_mut().unwrap().fraction = None;
            terminal.draw(|frame| app.render(frame))?;
            assert!(!snapshot(&terminal).contains('%'));
            app.message(Message::Finished(
                operation,
                Ok(flash::Report {
                    board: "arduino-due-native",
                    protocol: Protocol::SamBa,
                    device: "usb:1".into(),
                    firmware: "blink.bin".into(),
                    ranges: Vec::new(),
                    verification: flash::Verification::Verified,
                    bytes_written: 14336,
                    addressed_image_sha256: String::new(),
                    source_sha256: None,
                    evidence: flash::Evidence::default(),
                }),
            ));
            terminal.draw(|frame| app.render(frame))?;
            let result = snapshot(&terminal);
            assert!(result.contains("14336 B"));
            assert!(result.contains("Verified"));
            assert!(
                result
                    .lines()
                    .last()
                    .unwrap()
                    .ends_with(&format!("{QUIT_SHORTCUT} "))
            );
            println!("{result}");
        }
        Ok(())
    }
}

#[cfg(test)]
mod command_center_tests {
    use super::*;
    use ratatui::backend::TestBackend;

    #[test]
    fn uno_r4_review_survives_help_and_requires_explicit_unverified_confirmation() -> Result<()> {
        let (sender, receiver) = mpsc::channel();
        let mut app = App::new(sender);
        let board = boards::get("arduino-uno-r4-minima")?;
        app.device = Some(Device {
            board_candidates: vec![board.id.clone()],
            boot_protocol: Some(Protocol::ArduinoDfu),
            ..Device::default()
        });
        app.settings.require_verify = true;
        app.select_board(board);
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("sketch.bin");
        let mut data = [0; 256];
        data[..4].copy_from_slice(&0x2000_8000u32.to_le_bytes());
        data[4..8].copy_from_slice(&0x4009u32.to_le_bytes());
        fs::write(&path, data)?;
        app.select_file(path);
        app.key(KeyEvent::new(KeyCode::Char('?'), KeyModifiers::NONE));
        assert!(app.screen == Screen::Help);
        app.message(receiver.recv_timeout(Duration::from_secs(5))?);
        app.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(app.screen == Screen::Review && !app.operation_active());
        assert!(app.prepared.is_some(), "{}", app.status);
        for (width, height) in [(80, 24), (110, 30)] {
            let mut terminal = Terminal::new(TestBackend::new(width, height))?;
            terminal.draw(|frame| app.render(frame))?;
            let screen = terminal.backend().to_string();
            assert!(
                screen.contains("[ENTER] Flash without readback"),
                "{screen}"
            );
            assert!(!screen.contains("Check target and written flash"));
            assert_eq!(screen.matches("arduino-dfu").count(), 1);
        }
        Ok(())
    }

    #[test]
    fn small_terminal_help_scrolls_independently_of_the_selected_file() -> Result<()> {
        let mut app = App::new(mpsc::channel().0);
        app.set_screen(Screen::Files);
        app.board = Some(boards::get("pico")?);
        app.index = 3;
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        app.key(key(KeyCode::Char('?')));
        let mut terminal = Terminal::new(TestBackend::new(40, 15))?;
        terminal.draw(|frame| app.render(frame))?;
        assert!(app.detail_max_scroll.get() > 0);
        app.key(key(KeyCode::End));
        terminal.draw(|frame| app.render(frame))?;
        assert!(
            terminal
                .backend()
                .to_string()
                .contains("fff guide permissions")
        );
        app.key(key(KeyCode::Esc));
        assert!(app.screen == Screen::Files);
        assert_eq!(app.index, 3);
        Ok(())
    }

    #[test]
    fn esp_bin_address_can_be_supplied_from_review_without_starting_upload() -> Result<()> {
        let (sender, receiver) = mpsc::channel();
        let mut app = App::new(sender);
        app.device = Some(Device::explicit_port(Path::new("mock")));
        app.select_board(boards::get("esp32")?);
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("app.bin");
        fs::write(&path, [0x42; 256])?;
        app.select_file(path);
        app.message(receiver.recv_timeout(Duration::from_secs(5))?);
        assert!(app.status.contains("[O]") && app.enter_hint().is_none());
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        app.key(key(KeyCode::Char('o')));
        assert!(app.screen == Screen::Input);
        app.input = PathInput::at_end("0x10000".into());
        app.key(key(KeyCode::Enter));
        app.message(receiver.recv_timeout(Duration::from_secs(5))?);
        assert!(app.screen == Screen::Review && !app.operation_active());
        assert_eq!(app.prepared.unwrap().firmware.segments[0].address, 0x10000);
        Ok(())
    }

    #[test]
    fn esp_segment_input_rejects_duplicate_and_unaligned_addresses_without_replacing_files() {
        let mut app = App::new(mpsc::channel().0);
        app.set_screen(Screen::Files);
        app.segments.push((0x1000, "boot.bin".into()));
        app.start_input(Edit::Segment("other.bin".into()), "0x1000".into());
        assert!(
            app.apply_input()
                .unwrap_err()
                .to_string()
                .contains("boot.bin")
        );
        app.input = PathInput::at_end("0x1001".into());
        assert!(app.apply_input().is_err());
        assert_eq!(app.segments, [(0x1000, PathBuf::from("boot.bin"))]);
    }

    #[test]
    fn changing_binary_clears_the_previous_files_address() -> Result<()> {
        let (sender, receiver) = mpsc::channel();
        let mut app = App::new(sender);
        app.select_board(boards::get("pico")?);
        app.offset = Some(0x1000_2000);
        app.source = Some(Source::File {
            path: "previous.bin".into(),
            offset: app.offset,
        });
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("different.bin");
        fs::write(&path, [0x42; 256])?;
        app.select_file(path);
        app.message(receiver.recv_timeout(Duration::from_secs(5))?);
        assert_eq!(app.offset, None);
        assert_eq!(
            app.prepared.unwrap().firmware.segments[0].address,
            0x1000_0000
        );
        Ok(())
    }

    #[test]
    fn profile_search_filters_live_and_enter_selects_the_highlighted_match() -> Result<()> {
        let mut app = App::new(mpsc::channel().0);
        app.set_screen(Screen::Profiles);
        app.profiles = vec![
            boards::get("pico")?,
            boards::get("arduino-uno-r3")?,
            boards::get("arduino-mega-2560")?,
        ];
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        for ch in "ATMEGA".chars() {
            app.key(key(KeyCode::Char(ch)));
        }
        assert_eq!(app.item_count(), 2);
        let mut terminal = Terminal::new(TestBackend::new(72, 20))?;
        terminal.draw(|frame| app.render(frame))?;
        let rendered: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(rendered.contains("Search: ATMEGA"));
        assert!(!rendered.contains("Pico"));
        app.key(key(KeyCode::Down));
        let selected = app.profiles[app.list_search.index(app.index).unwrap()]
            .id
            .clone();
        app.key(key(KeyCode::Enter));
        assert_eq!(app.board.unwrap().id, selected);
        assert!(app.screen == Screen::Files);
        assert!(app.list_search.query().is_empty());
        Ok(())
    }

    #[test]
    fn device_search_tracks_the_same_highlighted_device_across_snapshots() -> Result<()> {
        let mut app = App::new(mpsc::channel().0);
        app.set_screen(Screen::Devices);
        let mock = |id: &str, profile: &str| Device {
            id: id.into(),
            name: profile.into(),
            board_candidates: vec![profile.into()],
            location: Some(id.into()),
            ports: vec!["mock-port".into()],
            ..Device::default()
        };
        let pico = mock("usb:1", "pico");
        let first = mock("usb:2", "arduino-mega-2560");
        let second = mock("usb:3", "arduino-mega-2560");
        app.message(Message::Snapshot(
            Ok(vec![pico.clone(), first.clone(), second.clone()]),
            vec![],
        ));
        app.key(KeyEvent::new(KeyCode::Char('f'), KeyModifiers::CONTROL));
        for ch in "2560".chars() {
            app.key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
        }
        assert_eq!(app.item_count(), 2);
        app.key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        assert_eq!(app.visible_devices()[app.index].id, second.id);
        app.key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        app.key(KeyEvent::new(KeyCode::Char('?'), KeyModifiers::NONE));
        assert!(app.screen == Screen::Help);
        app.message(Message::Snapshot(
            Ok(vec![second.clone(), pico, first]),
            vec![],
        ));
        app.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        app.key(KeyEvent::new(KeyCode::Char('f'), KeyModifiers::CONTROL));
        assert_eq!(app.visible_devices()[app.index].id, second.id);

        app.key(KeyEvent::new(KeyCode::Char('1'), KeyModifiers::NONE));
        assert_eq!(app.item_count(), 0);
        app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(app.screen == Screen::Devices && app.device.is_none());
        app.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert_eq!(app.item_count(), 3);
        Ok(())
    }

    #[test]
    fn workflow_header_shows_the_selected_device_one_blank_line_below_navigation() -> Result<()> {
        let mut app = App::new(mpsc::channel().0);
        app.board = Some(boards::get("arduino-due-native")?);
        app.directory = Some(PathBuf::from("firmware"));
        app.return_to = Screen::Devices;
        let name =
            "usb-Klipper_P400_Printhead_Motherboard_sam3x8e_203220444D3547503138303231303134-if00";
        app.device = Some(Device {
            id: "usb:001:1.3.1.2".into(),
            serial_by_id: vec![Path::new("/dev/serial/by-id").join(name)],
            ports: vec![PathBuf::from("/dev/ttyACM0")],
            ..Device::default()
        });
        let mut terminal = Terminal::new(TestBackend::new(120, 20))?;
        for (purpose, screen) in [
            (Purpose::Flash, Screen::Files),
            (Purpose::Flash, Screen::Review),
            (Purpose::Flash, Screen::Upload),
            (Purpose::Flash, Screen::Result),
            (Purpose::Erase, Screen::EraseReview),
            (Purpose::Extract, Screen::Files),
            (Purpose::Reset, Screen::Review),
            (Purpose::Bootloader, Screen::Review),
            (Purpose::Monitor, Screen::Monitor),
            (Purpose::Rename, Screen::Input),
            (Purpose::McuInfo, Screen::McuInfo),
        ] {
            app.purpose = purpose;
            app.set_screen(screen);
            terminal.draw(|frame| app.render(frame))?;
            let rendered = terminal.backend().to_string();
            let mut rows = rendered.lines().skip(1);
            let navigation = rows.next().unwrap().trim_matches('"').trim();
            assert!(navigation.starts_with("Board"), "{rendered}");
            assert!(rows.next().unwrap().trim_matches('"').trim().is_empty());
            let device = rows.next().unwrap().trim_matches('"').trim();
            assert_eq!(device, format!("Device: {name} (Arduino Due)"));
            assert!(!rendered.contains("Firmware · Arduino Due"));
            assert!(!rendered.contains("Board: usb:001:1.3.1.2"));
        }

        app.purpose = Purpose::Flash;
        app.set_screen(Screen::Files);
        let mut narrow = Terminal::new(TestBackend::new(40, 15))?;
        narrow.draw(|frame| app.render(frame))?;
        let rendered = narrow.backend().to_string();
        let header: String = rendered
            .lines()
            .skip(3)
            .take_while(|line| !line.contains("Search:") && !line.contains('╭'))
            .map(|line| line.trim_matches('"'))
            .flat_map(str::chars)
            .filter(|ch| !ch.is_whitespace())
            .collect();
        assert_eq!(header, format!("Device:{name}(ArduinoDue)"));

        let device = app.device.as_mut().unwrap();
        device.serial_by_id = vec![PathBuf::from(format!("{}{name}", "Klipper_".repeat(20)))];
        narrow.draw(|frame| app.render(frame))?;
        assert!(
            narrow
                .backend()
                .to_string()
                .lines()
                .nth(3)
                .unwrap()
                .contains("-if00 (Arduino Due)")
        );

        app.go_back();
        terminal.draw(|frame| app.render(frame))?;
        assert!(!terminal.backend().to_string().contains("Device:"));
        Ok(())
    }

    #[test]
    fn device_header_uses_native_port_names_and_usb_id_fallback() {
        let mut app = App::new(mpsc::channel().0);
        app.set_screen(Screen::Profiles);
        for (port, name, controller) in [
            (Some("COM4"), "COM4", "Arduino Due"),
            (Some("/dev/cu.usbmodem123"), "cu.usbmodem123", "Arduino Due"),
            (None, "usb:001:1.3.1.2", "Unknown MCU"),
        ] {
            app.device = Some(Device {
                id: "usb:001:1.3.1.2".into(),
                board_candidates: vec!["arduino-due-native".into()],
                ports: port.map(PathBuf::from).into_iter().collect(),
                ..Device::default()
            });
            assert_eq!(app.device_context(), Some((name.into(), controller)));
        }
    }

    #[test]
    fn workflow_steps_use_the_same_position_and_colors_across_operations() -> Result<()> {
        let (sender, _) = mpsc::channel();
        let mut app = App::new(sender);
        let mut terminal = Terminal::new(TestBackend::new(72, 20))?;
        for (purpose, screen, workflow, current) in [
            (
                Purpose::Flash,
                Screen::Files,
                "Board › Firmware › Review › Flash › Result",
                "Firmware",
            ),
            (
                Purpose::Erase,
                Screen::EraseReview,
                "Board › Scope › Erase › Result",
                "Scope",
            ),
            (
                Purpose::Reset,
                Screen::Review,
                "Board › Review › Reset › Result",
                "Review",
            ),
            (
                Purpose::Bootloader,
                Screen::Upload,
                "Board › Review › Install › Result",
                "Install",
            ),
            (
                Purpose::Rename,
                Screen::Review,
                "Board › Name › Review › Update › Result",
                "Review",
            ),
            (
                Purpose::Monitor,
                Screen::Monitor,
                "Board › Connect › Monitor",
                "Monitor",
            ),
            (
                Purpose::McuInfo,
                Screen::Upload,
                "Board › Read › Result",
                "Read",
            ),
        ] {
            app.purpose = purpose;
            app.set_screen(screen);
            terminal.draw(|frame| app.render(frame))?;
            let buffer = terminal.backend().buffer();
            let line: String = (0..72).map(|column| buffer[(column, 1)].symbol()).collect();
            assert_eq!(line.trim(), workflow);
            assert_eq!(buffer[(0, 1)].symbol(), " ");
            assert_eq!(buffer[(71, 1)].symbol(), " ");
            let column =
                1 + u16::try_from(workflow[..workflow.find(current).unwrap()].chars().count())?;
            assert_eq!(buffer[(column, 1)].fg, Color::Cyan);
            assert!(buffer[(column, 1)].modifier.contains(Modifier::UNDERLINED));
            assert_eq!(buffer[(1, 1)].fg, Color::Green);
        }
        Ok(())
    }

    #[test]
    fn workflow_uses_the_box_columns_without_clipping_narrow_steps() -> Result<()> {
        let (sender, _) = mpsc::channel();
        let mut app = App::new(sender);
        let width = 40;
        let mut terminal = Terminal::new(TestBackend::new(width, 20))?;
        for (purpose, expected) in [
            (Purpose::McuInfo, "Board › Read › Result"),
            (Purpose::Flash, "Board›Image›Review›Flash›Result"),
            (Purpose::Extract, "Board›Save to›Review›Extract›Result"),
        ] {
            app.purpose = purpose;
            app.set_screen(Screen::Devices);
            terminal.draw(|frame| app.render(frame))?;
            let buffer = terminal.backend().buffer();
            let line: String = (1..width - 1).map(|x| buffer[(x, 1)].symbol()).collect();
            assert_eq!(line.trim_end(), expected);
            assert_eq!(buffer[(0, 1)].symbol(), " ");
            assert_eq!(buffer[(width - 1, 1)].symbol(), " ");
            let list_top = (2..20)
                .find(|&y| buffer[(0, y)].symbol() == "╭" && buffer[(1, y)].symbol() == "B")
                .expect("Boards panel below the workflow navigation");
            assert!((2..list_top).any(|y| {
                let line: String = (0..width).map(|x| buffer[(x, y)].symbol()).collect();
                line.contains("Search:")
            }));
        }
        Ok(())
    }

    #[test]
    fn flash_and_erase_always_show_a_progress_bar() -> Result<()> {
        let (sender, _) = mpsc::channel();
        let mut app = App::new(sender);
        let mut terminal = Terminal::new(TestBackend::new(72, 24))?;
        for purpose in [
            Purpose::Flash,
            Purpose::Erase,
            Purpose::Bootloader,
            Purpose::Reset,
            Purpose::Rename,
            Purpose::McuInfo,
        ] {
            app.purpose = purpose;
            app.set_screen(Screen::Upload);
            for fraction in [None, Some(0.42)] {
                app.progress = Some(Progress {
                    stage: flash::Stage::Verifying,
                    message: "Reading device".into(),
                    fraction,
                });
                terminal.draw(|frame| app.render(frame))?;
                let buffer = terminal.backend().buffer();
                let contains = |text| {
                    (0..24).any(|y| {
                        (0..72)
                            .map(|x| buffer[(x, y)].symbol())
                            .collect::<String>()
                            .contains(text)
                    })
                };
                assert_eq!(
                    contains("╭Progress"),
                    fraction.is_some() || matches!(purpose, Purpose::Flash | Purpose::Erase)
                );
                assert_eq!(contains("42%"), fraction.is_some());
            }
        }
        Ok(())
    }

    #[test]
    fn advanced_settings_can_be_selected_from_the_panel() -> Result<()> {
        let (sender, _) = mpsc::channel();
        let mut app = App::new(sender);
        app.board = Some(boards::get("stm32f411ce")?);
        app.settings.protocol = Some(Protocol::Stm32Uart);
        app.source = Some(Source::File {
            path: "firmware.bin".into(),
            offset: None,
        });
        app.set_screen(Screen::Advanced);
        app.key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        assert_eq!(app.advanced_options()[app.index].0, KeyCode::Char('o'));
        app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(app.screen == Screen::Input && matches!(app.edit, Some(Edit::Offset)));
        Ok(())
    }
    #[test]
    fn new_command_center_panels_resize_and_keep_quit_visible() {
        for (width, height) in [(45, 18), (80, 24), (130, 35)] {
            let (sender, _) = mpsc::channel();
            let mut app = App::new(sender);
            app.monitor_buffer.push("23.0\n24.5\n");
            app.diagnostics = "No devices connected\nConnect a probe or serial board".into();
            app.programmers = vec![flash::avr::Programmer {
                id: "usbasp".into(),
                name: "USBasp ISP".into(),
                hardware_validation: "unconfirmed",
            }];
            let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
            for screen in [Screen::Monitor, Screen::Programmers, Screen::Diagnostics] {
                app.screen = screen;
                terminal.draw(|frame| app.render(frame)).unwrap();
                let buffer = terminal.backend().buffer();
                let last = (0..width)
                    .map(|x| buffer[(x, height - 1)].symbol())
                    .collect::<String>();
                assert!(last.ends_with(&format!("{} ", app.quit_shortcut())));
            }
        }
    }
    #[test]
    fn stm32_bootloader_and_probe_select_the_actual_transport() {
        let (sender, _) = mpsc::channel();
        let mut app = App::new(sender);
        app.device = Some(Device {
            id: "usb:1".into(),
            boot_protocol: Some(Protocol::Stm32Dfu),
            location: Some("usb:1".into()),
            ..Device::default()
        });
        app.select_board(boards::get("stm32f411ce").unwrap());
        assert_eq!(app.settings.protocol, Some(Protocol::Stm32Dfu));
        app.settings.baud = Some(115200);
        app.settings.erase = Erase::Chip;
        app.device = Some(Device {
            id: "probe:1234:5678".into(),
            ..Device::default()
        });
        app.select_board(boards::get("stm32f411ce").unwrap());
        assert_eq!(app.settings.protocol, Some(Protocol::Swd));
        assert_eq!(app.settings.baud, None);
        assert_eq!(app.settings.erase, Erase::Page);
    }
}

#[cfg(test)]
mod erase_ui_tests {
    use super::*;
    use ratatui::backend::TestBackend;
    #[test]
    fn unavailable_devices_stay_visible_gray_and_cannot_be_activated() -> Result<()> {
        let (sender, _) = mpsc::channel();
        let mut app = App::new(sender);
        app.open_home_item(home::ERASE);
        app.scan_ready = true;
        app.devices = vec![
            Device {
                id: "uf2".into(),
                name: "RP2 Boot".into(),
                board_candidates: vec!["pico".into()],
                boot_protocol: Some(Protocol::Uf2),
                volume: Some("mount".into()),
                ..Device::default()
            },
            Device {
                id: "due".into(),
                name: "Due".into(),
                board_candidates: vec!["arduino-due-native".into()],
                ports: vec!["port".into()],
                location: Some("usb:1:2".into()),
                ..Device::default()
            },
        ];
        assert_eq!(app.visible_devices().len(), 2);
        assert!(!app.can_select_device());
        app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(app.screen == Screen::Devices && app.device.is_none());
        let mut terminal = Terminal::new(TestBackend::new(120, 30))?;
        terminal.draw(|f| app.render(f))?;
        let buffer = terminal.backend().buffer();
        assert!(
            buffer
                .content
                .iter()
                .any(|cell| cell.symbol() == "P" && cell.fg == MUTED)
        );
        app.index = 1;
        assert!(app.can_select_device());
        app.purpose = Purpose::Monitor;
        assert_eq!(app.visible_devices().len(), 2);
        app.index = 0;
        assert!(!app.can_select_device());
        Ok(())
    }
    #[test]
    fn erase_review_uses_the_board_default_without_starting_an_operation() {
        let (sender, _) = mpsc::channel();
        let mut app = App::new(sender);
        app.purpose = Purpose::Erase;
        for (profile, mode) in [
            ("arduino-nano-every", flash::EraseMode::Full),
            ("nucleo-f446re", flash::EraseMode::Full),
            ("arduino-uno-r3", flash::EraseMode::Application),
            ("arduino-mega-2560", flash::EraseMode::Application),
        ] {
            app.select_board(boards::get(profile).unwrap());
            assert!(app.screen == Screen::EraseReview);
            assert_eq!(app.erase_mode, mode);
            assert!(app.erase_plan(false).is_ok());
            assert!(!app.settings.confirmed_erase);
            assert!(!app.operation_active());
        }
    }

    #[test]
    fn erase_review_needs_an_explicit_action_and_no_firmware_file() {
        let (sender, _) = mpsc::channel();
        let mut app = App::new(sender);
        app.purpose = Purpose::Erase;
        app.device = Some(Device {
            id: "erase-review-test-device".into(),
            board_candidates: vec!["arduino-due-native".into()],
            ports: vec!["port".into()],
            location: Some("usb:1:2".into()),
            ..Device::default()
        });
        app.select_board(boards::get("arduino-due-native").unwrap());
        assert!(app.screen == Screen::EraseReview);
        assert!(app.source.is_none());
        assert!(app.erase_plan(false).is_ok());
        app.key(KeyEvent::new(KeyCode::Char('e'), KeyModifiers::NONE));
        let mut repeat = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
        repeat.kind = KeyEventKind::Repeat;
        app.key(repeat);
        assert!(app.screen == Screen::EraseReview && !app.operation_active());
        app.key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        assert_eq!(app.erase_mode, flash::EraseMode::Full);
        app.key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE));
        assert_eq!(app.erase_mode, flash::EraseMode::Application);
        assert!(!app.operation_active());
        app.key(KeyEvent::new(KeyCode::Char('f'), KeyModifiers::NONE));
        assert_eq!(app.erase_mode, flash::EraseMode::Full);
        app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(app.screen == Screen::Upload && app.operation_active());
        app.cancel.request();
    }
}
