use std::{
    collections::BTreeSet,
    fs,
    io::{self, Stdout},
    path::{MAIN_SEPARATOR, Path, PathBuf, is_separator},
    sync::mpsc::{self, Receiver, Sender},
    thread,
    time::{Duration, Instant},
};

use anyhow::{Result, anyhow};
use crossterm::{
    event::{
        self, DisableBracketedPaste, EnableBracketedPaste, Event, KeyCode, KeyEvent, KeyEventKind,
        KeyModifiers,
    },
    execute,
    terminal::{self, EnterAlternateScreen, LeaveAlternateScreen},
};
use ratatui::{
    Frame, Terminal,
    backend::CrosstermBackend,
    layout::{Alignment, Constraint, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Borders, List, ListItem, ListState, Paragraph, Wrap},
};

use crate::{
    DESCRIPTION, DISPLAY_NAME, VERSION, aliases,
    boards::{self, Board, Protocol},
    cli,
    devices::{self, Device, Identification, Round},
    firmware::Source,
    flash::{self, Cancel, Erase, Prepared, Progress, Settings},
};

mod dashboard;
mod path_input;

use path_input::{PathInput, clean_path_label, resolve_path, visible_path};

const ACCENT: Color = Color::Cyan;
const MUTED: Color = Color::DarkGray;
const TICK: Duration = Duration::from_millis(70);
const QUIT_SHORTCUT: &str = "[Q] Quit";
const FILE_HINT: &str = "Select a local firmware image.";
const PATH_HINT: &str = "Tab completes paths. Shift+Tab returns to files.";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Screen {
    Devices,
    Identify,
    Ports,
    Profiles,
    Files,
    Review,
    Advanced,
    Input,
    Upload,
    Result,
    Help,
}

#[derive(Clone)]
enum Edit {
    Offset,
    Baud,
    Alias(Option<String>, Box<Device>),
    Segment(PathBuf),
}

struct Entry {
    path: PathBuf,
    directory: bool,
    size: Option<u64>,
}

enum Message {
    Snapshot(Result<Vec<Device>>, Vec<String>),
    Prepared(u64, Result<Box<Prepared>>),
    Progress(Progress),
    Finished(Result<flash::Report, flash::Failure>),
}

struct App {
    screen: Screen,
    return_to: Screen,
    index: usize,
    devices: Vec<Device>,
    scan_ready: bool,
    aliases: aliases::Aliases,
    round: Option<Round>,
    device: Option<Device>,
    board: Option<&'static Board>,
    profiles: Vec<&'static Board>,
    directory: Option<PathBuf>,
    files: Vec<Entry>,
    path_input: Option<PathInput>,
    segments: Vec<(u32, PathBuf)>,
    source: Option<Source>,
    offset: Option<u32>,
    settings: Settings,
    pending: u64,
    prepared: Option<Prepared>,
    edit: Option<Edit>,
    input: String,
    status: String,
    progress: Option<Progress>,
    report: Option<flash::Report>,
    upload_started: Option<Instant>,
    upload_elapsed: Option<Duration>,
    upload_firmware: String,
    upload_bytes: u64,
    cancel: Cancel,
    quit_after_upload: bool,
    sender: Sender<Message>,
}

impl App {
    fn new(sender: Sender<Message>) -> Self {
        let (aliases, status) = match aliases::load() {
            Ok(aliases) => (aliases, "Select a board to begin.".into()),
            Err(error) => (
                aliases::Aliases::default(),
                format!("Could not load device names: {error:#}"),
            ),
        };
        Self {
            screen: Screen::Devices,
            return_to: Screen::Devices,
            index: 0,
            devices: Vec::new(),
            scan_ready: false,
            aliases,
            round: None,
            device: None,
            board: None,
            profiles: Vec::new(),
            directory: std::env::current_dir()
                .ok()
                .or_else(std::env::home_dir)
                .or_else(|| cfg!(unix).then(|| PathBuf::from("/"))),
            files: Vec::new(),
            path_input: None,
            segments: Vec::new(),
            source: None,
            offset: None,
            settings: Settings {
                wait: Some(Duration::from_secs(30)),
                ..Settings::default()
            },
            pending: 0,
            prepared: None,
            edit: None,
            input: String::new(),
            status,
            progress: None,
            report: None,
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
        self.screen = screen;
        self.index = 0;
        self.path_input = None;
    }

    fn visible_devices(&self) -> Vec<&Device> {
        self.devices
            .iter()
            .filter(|device| cli::relevant(device))
            .collect()
    }

    fn device_name(&self, device: &Device) -> String {
        let detected = self.detected_board(device);
        let name = detected.map_or(device.name.as_str(), |board| {
            board.name.split(" (").next().unwrap_or(&board.name)
        });
        match self.aliases.labels(device).next() {
            Some((alias, "device")) => format!("{alias} · {name}"),
            Some((alias, kind)) => format!("{alias} ({kind}) · {name}"),
            None => name.into(),
        }
    }

    fn detected_board(&self, device: &Device) -> Option<&'static Board> {
        let [id] = device.board_candidates.as_slice() else {
            return None;
        };
        boards::get(id).ok()
    }

    fn message(&mut self, message: Message) {
        match message {
            Message::Snapshot(Ok(devices), detached) => {
                self.scan_ready = true;
                let previous = (self.screen == Screen::Devices)
                    .then(|| {
                        self.visible_devices()
                            .get(self.index)
                            .map(|device| device.id.clone())
                    })
                    .flatten();
                self.devices = devices;
                if let Some(id) = previous
                    && let Some(index) = self
                        .visible_devices()
                        .iter()
                        .position(|device| device.id == id)
                {
                    self.index = index;
                }
                if self.screen == Screen::Devices {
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
                if id == self.pending && self.screen == Screen::Review =>
            {
                match result {
                    Ok(plan) => {
                        self.status = "Ready. Enter starts the upload.".into();
                        self.prepared = Some(*plan);
                    }
                    Err(error) => self.status = format!("{error:#}"),
                }
            }
            Message::Progress(progress) if self.screen == Screen::Upload => {
                self.status.clone_from(&progress.message);
                self.progress = Some(progress);
            }
            Message::Finished(result) => {
                self.progress = None;
                self.upload_elapsed = self.upload_started.map(|started| started.elapsed());
                self.set_screen(Screen::Result);
                self.status = match result {
                    Ok(report) => {
                        self.report = Some(report);
                        String::new()
                    }
                    Err(error) => error.message,
                };
            }
            _ => {}
        }
    }

    fn begin_verification(&mut self) {
        let Some(device) = self
            .visible_devices()
            .get(self.index)
            .map(|device| (*device).clone())
        else {
            self.status = "Connect a device before selecting it.".into();
            return;
        };
        self.device = Some(device);
        self.set_screen(Screen::Identify);
        self.restart_verification(Instant::now());
        self.status = "Reconnect this board, or Enter to confirm.".into();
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
                self.status = "Timed out. Enter confirms. Esc selects again.".into();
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
            self.status = "The selected device changed or disconnected. Reconnect it to verify, or press Esc to select again.".into();
        }
    }

    fn select_device(&mut self, device: Option<Device>) {
        self.device = device;
        if self
            .device
            .as_ref()
            .is_some_and(|device| device.ports.len() > 1)
        {
            self.set_screen(Screen::Ports);
        } else {
            self.choose_profile(true);
        }
    }

    fn choose_profile(&mut self, use_detection: bool) {
        let known = self
            .device
            .as_ref()
            .map(|device| device.board_candidates.as_slice())
            .unwrap_or_default();
        if use_detection
            && let [id] = known
            && let Ok(board) = boards::get(id)
            && self
                .device
                .as_ref()
                .is_none_or(|device| device.compatible(board))
        {
            self.select_board(board);
            return;
        }
        self.profiles = boards::all()
            .iter()
            .filter(|board| {
                self.device.as_ref().map_or_else(
                    || matches!(board.protocol, Protocol::Stm32Dfu | Protocol::Uf2),
                    |device| device.compatible(board),
                )
            })
            .collect();
        if self.profiles.is_empty() {
            self.status = "No profile matches this connection. Use a supported serial or USB bootloader endpoint.".into();
            self.set_screen(Screen::Devices);
        } else {
            if known.len() > 1
                && self
                    .device
                    .as_ref()
                    .is_some_and(|device| device.boot_protocol == Some(Protocol::Uf2))
            {
                self.status = "Shared BOOTSEL ID. Choose your board.".into();
            }
            self.set_screen(Screen::Profiles);
        }
    }

    fn select_board(&mut self, board: &'static Board) {
        if self.board.map(|previous| &previous.id) != Some(&board.id) {
            self.source = None;
            self.segments.clear();
            self.settings.baud = None;
            let full_erase = board.protocol == Protocol::SamBa;
            self.settings.erase = if full_erase { Erase::Chip } else { Erase::Page };
            self.settings.confirmed_erase = full_erase;
            self.offset = None;
        }
        self.board = Some(board);
        self.settings.allow_unverified = board.protocol == Protocol::Uf2;
        self.set_screen(Screen::Files);
        self.files.clear();
        if let Some(directory) = self.directory.clone() {
            self.load_directory(directory);
        } else {
            #[cfg(windows)]
            self.show_drives();
        }
    }

    fn load_directory(&mut self, directory: PathBuf) -> bool {
        let result = fs::read_dir(&directory);
        match result {
            Ok(entries) => {
                let protocol = self.board.map(|board| board.protocol);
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
                        (eligible_firmware(&path, protocol) && metadata.is_file()).then_some(
                            Entry {
                                path,
                                directory: false,
                                size: Some(metadata.len()),
                            },
                        )
                    })
                    .collect();
                self.files.sort_by(|left, right| {
                    right
                        .directory
                        .cmp(&left.directory)
                        .then_with(|| left.path.cmp(&right.path))
                });
                self.directory = Some(directory);
                self.set_screen(Screen::Files);
                self.status = FILE_HINT.into();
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
        if let Some(entry) = self.files.get(self.index) {
            if entry.directory {
                self.load_directory(entry.path.clone());
            } else if include_files {
                self.select_file(entry.path.clone());
            }
        }
    }

    fn select_file(&mut self, path: PathBuf) {
        self.source = Some(Source::File {
            path,
            offset: self.offset,
        });
        self.show_review();
    }

    fn focus_path(&mut self) {
        let mut value = self.directory.as_deref().map_or_else(String::new, |path| {
            clean_path_label(&path.to_string_lossy())
        });
        if !value.is_empty() && !value.ends_with(is_separator) {
            value.push(MAIN_SEPARATOR);
        }
        self.path_input = Some(PathInput::new(value));
        self.status = PATH_HINT.into();
    }

    fn path_key(&mut self, key: KeyEvent) {
        let Some(input) = self.path_input.as_mut() else {
            return;
        };
        let protocol = self.board.map(|board| board.protocol);
        let code = if key.code == KeyCode::Tab && key.modifiers.contains(KeyModifiers::SHIFT) {
            KeyCode::BackTab
        } else {
            key.code
        };
        match code {
            KeyCode::Esc | KeyCode::BackTab => {
                self.path_input = None;
                self.status = FILE_HINT.into();
            }
            KeyCode::Tab => {
                self.status = match input.complete(self.directory.as_deref(), |path| {
                    eligible_firmware(path, protocol)
                }) {
                    Ok(status) if status.is_empty() => PATH_HINT.into(),
                    Ok(status) => status,
                    Err(error) => format!("{error:#}"),
                };
            }
            KeyCode::Enter if key.kind == KeyEventKind::Press => {
                let path = match resolve_path(self.directory.as_deref(), &input.value) {
                    Ok(path) => path,
                    Err(error) => {
                        self.status = format!("{error:#}");
                        return;
                    }
                };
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
                self.status = PATH_HINT.into();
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
        let settings = self.settings.clone();
        let sender = self.sender.clone();
        self.pending = self.pending.wrapping_add(1);
        let id = self.pending;
        self.prepared = None;
        self.set_screen(Screen::Review);
        self.status = "Validating firmware…".into();
        thread::spawn(move || {
            let _ = sender.send(Message::Prepared(
                id,
                Prepared::new(board, device, settings, &source).map(Box::new),
            ));
        });
    }

    fn start_upload(&mut self) {
        let Some(prepared) = self.prepared.take() else {
            return;
        };
        self.upload_firmware = prepared.firmware.name.clone();
        self.upload_bytes = prepared
            .firmware
            .segments
            .iter()
            .map(|segment| segment.data.len() as u64)
            .sum();
        self.upload_started = Some(Instant::now());
        self.upload_elapsed = None;
        self.report = None;
        self.progress = None;
        self.set_screen(Screen::Upload);
        self.status = "Starting upload…".into();
        self.cancel = Cancel::default();
        let cancel = self.cancel.clone();
        let sender = self.sender.clone();
        thread::spawn(move || {
            let result = flash::execute(prepared, &cancel, |progress| {
                let _ = sender.send(Message::Progress(progress));
            });
            let _ = sender.send(Message::Finished(result));
        });
    }

    fn start_input(&mut self, edit: Edit, value: String) {
        self.return_to = self.screen;
        self.set_screen(Screen::Input);
        self.edit = Some(edit);
        self.input = value;
    }

    fn apply_input(&mut self) -> Result<()> {
        let input = self.input.trim();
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
                self.set_screen(Screen::Advanced);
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
            Edit::Alias(existing, device) => {
                if let Some(existing) = existing {
                    if existing != input {
                        aliases::rename(&existing, input)?;
                    }
                } else {
                    aliases::set(input, &device, &self.devices)?;
                }
                self.aliases = aliases::load()?;
                self.status = format!("Saved device name: {input}");
                self.set_screen(Screen::Devices);
            }
            Edit::Segment(path) => {
                let address = cli::parse_address(input).map_err(anyhow::Error::msg)?;
                self.segments.retain(|(existing, _)| *existing != address);
                self.segments.push((address, path));
                self.set_screen(Screen::Files);
            }
        }
        self.edit = None;
        Ok(())
    }

    fn key(&mut self, key: KeyEvent) -> bool {
        if !matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat) {
            return false;
        }
        let quit = (matches!(key.code, KeyCode::Char('q' | 'c'))
            && key.modifiers.contains(KeyModifiers::CONTROL))
            || (self.path_input.is_none()
                && (key.code == KeyCode::Char('Q')
                    || (key.code == KeyCode::Char('q') && self.screen != Screen::Input)));
        if quit {
            if self.screen == Screen::Upload {
                self.quit_after_upload = true;
                self.cancel.request();
                self.status = "Quitting after the current upload operation.".into();
                return false;
            }
            return true;
        }
        if self.path_input.is_some() {
            self.path_key(key);
            return false;
        }
        if self.screen == Screen::Input {
            match key.code {
                KeyCode::Esc => self.set_screen(self.return_to),
                KeyCode::Backspace => {
                    self.input.pop();
                }
                KeyCode::Enter => {
                    if let Err(error) = self.apply_input() {
                        self.status = format!("{error:#}");
                    }
                }
                KeyCode::Char(character)
                    if !key
                        .modifiers
                        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
                {
                    self.input.push(character)
                }
                _ => {}
            }
            return false;
        }
        if self.screen == Screen::Upload {
            if key.code == KeyCode::Esc {
                self.cancel.request();
                self.status =
                    "Cancellation requested. Waiting for the current transport operation.".into();
            }
            return false;
        }

        if key.code == KeyCode::Char('?') && self.screen != Screen::Help {
            self.return_to = self.screen;
            self.screen = Screen::Help;
            return false;
        }
        if key.code == KeyCode::Esc {
            match self.screen {
                Screen::Devices => return true,
                Screen::Identify => {
                    self.round = None;
                    self.set_screen(Screen::Devices);
                }
                Screen::Help => self.screen = self.return_to,
                Screen::Advanced => self.show_review(),
                Screen::Review => self.set_screen(Screen::Files),
                _ => self.set_screen(Screen::Devices),
            }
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
            _ => {}
        }

        match (self.screen, key.code) {
            (Screen::Devices, KeyCode::Enter | KeyCode::Char('s' | 'S'))
                if self.scan_ready && key.kind == KeyEventKind::Press =>
            {
                self.begin_verification();
            }
            (Screen::Identify, KeyCode::Enter) if key.kind == KeyEventKind::Press => {
                self.confirm_selected_device()
            }
            (Screen::Devices, KeyCode::Char('b' | 'B')) => self.select_device(None),
            (Screen::Devices, KeyCode::Char('n' | 'N')) => {
                let device = self
                    .visible_devices()
                    .get(self.index)
                    .map(|device| (*device).clone());
                if let Some(device) = device {
                    let existing = self
                        .aliases
                        .labels(&device)
                        .next()
                        .map(|(name, _)| name.to_owned());
                    self.start_input(
                        Edit::Alias(existing.clone(), Box::new(device)),
                        existing.unwrap_or_default(),
                    );
                }
            }
            (Screen::Ports, KeyCode::Enter) => {
                if let Some(device) = self.device.as_mut()
                    && let Some(path) = device.ports.get(self.index).cloned()
                {
                    device.ports = vec![path];
                    self.choose_profile(true);
                }
            }
            (Screen::Profiles, KeyCode::Enter) => {
                if let Some(board) = self.profiles.get(self.index).copied() {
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
                if self
                    .board
                    .is_some_and(|board| board.protocol == Protocol::Esp) =>
            {
                if let Some(entry) = self.files.get(self.index).filter(|entry| !entry.directory) {
                    self.start_input(Edit::Segment(entry.path.clone()), String::new());
                }
            }
            (Screen::Files, KeyCode::Char('f')) if !self.segments.is_empty() => {
                self.source = Some(Source::Segments(self.segments.clone()));
                self.show_review();
            }
            (Screen::Files, KeyCode::Char('x')) => self.segments.clear(),
            (Screen::Review, KeyCode::Enter) if key.kind == KeyEventKind::Press => {
                self.start_upload()
            }
            (Screen::Review, KeyCode::Char('a')) => self.set_screen(Screen::Advanced),
            (Screen::Advanced, KeyCode::Char('o')) if matches!(&self.source, Some(Source::File { path, .. }) if is_raw_binary(path)) => {
                self.start_input(
                    Edit::Offset,
                    self.offset
                        .map(|address| format!("0x{address:x}"))
                        .unwrap_or_default(),
                )
            }
            (Screen::Advanced, KeyCode::Char('o')) => {
                self.status =
                    "Flash addresses come from the selected image or ESP segment list.".into();
            }
            (Screen::Advanced, KeyCode::Char('b')) => self.start_input(
                Edit::Baud,
                self.settings
                    .baud
                    .map(|baud| baud.to_string())
                    .unwrap_or_default(),
            ),
            (Screen::Advanced, KeyCode::Char('c')) => {
                if self
                    .board
                    .is_some_and(|board| board.protocol == Protocol::SamBa)
                {
                    self.status = "Arduino Due uploads require a full-chip erase.".into();
                } else if self.board.is_some_and(|board| board.chip_erase) {
                    self.settings.erase = if self.settings.erase == Erase::Chip {
                        Erase::Page
                    } else {
                        Erase::Chip
                    };
                    self.settings.confirmed_erase = self.settings.erase == Erase::Chip;
                }
            }
            (Screen::Advanced, KeyCode::Char('p')) => self.choose_profile(false),
            (Screen::Advanced, KeyCode::Enter) => self.show_review(),
            (Screen::Result, KeyCode::Enter) => self.set_screen(Screen::Devices),
            _ => {}
        }
        false
    }

    fn item_count(&self) -> usize {
        match self.screen {
            Screen::Devices => self.visible_devices().len(),
            Screen::Ports => self.device.as_ref().map_or(0, |device| device.ports.len()),
            Screen::Profiles => self.profiles.len(),
            Screen::Files => self.files.len(),
            _ => 0,
        }
    }

    fn render(&self, frame: &mut Frame<'_>) {
        let area = frame.area();
        if area.width < 40 || area.height < 15 {
            let show_quit = area.width >= QUIT_SHORTCUT.len() as u16 && area.height >= 2;
            let [header, message, footer] = Layout::vertical([
                Constraint::Length(1),
                Constraint::Min(0),
                Constraint::Length(u16::from(show_quit)),
            ])
            .areas(area);
            render_header(frame, header, true);
            frame.render_widget(
                Paragraph::new(format!(
                    "Resize to at least 40 × 15 cells.\n{}",
                    self.status
                ))
                .wrap(Wrap { trim: true }),
                message,
            );
            if show_quit {
                frame.render_widget(shortcut_bar(shortcut_lines(&[], area.width)), footer);
            }
            return;
        }
        let shortcuts = shortcut_lines(self.shortcuts(), area.width);
        let [header, navigation, body, status, footer] = Layout::vertical([
            Constraint::Length(2),
            Constraint::Length(1),
            Constraint::Min(1),
            Constraint::Length(2),
            Constraint::Length(shortcuts.len() as u16),
        ])
        .areas(area);
        render_header(frame, header, false);
        self.render_navigation(frame, navigation);
        self.render_body(frame, body);
        let status_color = if self.screen == Screen::Result && self.report.is_none() {
            Color::Red
        } else {
            MUTED
        };
        frame.render_widget(
            Paragraph::new(self.status.as_str())
                .wrap(Wrap { trim: true })
                .style(Style::new().fg(status_color)),
            status,
        );
        frame.render_widget(shortcut_bar(shortcuts), footer);
    }

    fn render_body(&self, frame: &mut Frame<'_>, area: Rect) {
        match self.screen {
            Screen::Devices => self.render_devices(frame, area),
            Screen::Identify => self.render_identify(frame, area),
            Screen::Ports => self.render_list(
                frame,
                area,
                "Serial endpoints",
                self.device
                    .iter()
                    .flat_map(|device| device.ports.iter())
                    .map(|path| path.display().to_string())
                    .collect(),
            ),
            Screen::Profiles => self.render_profiles(frame, area),
            Screen::Files => {
                let [list, path] =
                    Layout::vertical([Constraint::Min(1), Constraint::Length(1)]).areas(area);
                let title = if self.directory.is_none() {
                    "Drives".into()
                } else if self.segments.is_empty() {
                    self.board.map_or_else(
                        || "Firmware".into(),
                        |board| {
                            format!(
                                "Firmware · {}",
                                board.name.split(" (").next().unwrap_or(&board.name)
                            )
                        },
                    )
                } else {
                    format!("Local firmware · {} ESP segments", self.segments.len())
                };
                self.render_files(frame, list, &title);
                self.render_path(frame, path);
            }
            Screen::Review => self.render_review(frame, area),
            Screen::Advanced => {
                let offset = self
                    .offset
                    .map(|address| format!("0x{address:08x}"))
                    .unwrap_or_else(|| "Automatic".into());
                let baud = self
                    .settings
                    .baud
                    .map(|baud| baud.to_string())
                    .unwrap_or_else(|| "Automatic".into());
                let erase = if self.settings.erase == Erase::Chip {
                    "Full chip"
                } else {
                    "Pages or sectors"
                };
                let protocol = self.board.map_or("", |board| board.protocol.name());
                render_text(
                    frame,
                    area,
                    "Advanced settings",
                    &format!(
                        "[O] Flash address   {offset}\n[B] Baud rate       {baud}\n[C] Erase mode      {erase}\n[P] Board protocol  {protocol}"
                    ),
                );
            }
            Screen::Input => {
                let title = match &self.edit {
                    Some(Edit::Offset) => "Flash address (empty for automatic)",
                    Some(Edit::Baud) => "Baud rate (empty for automatic)",
                    Some(Edit::Alias(..)) => "Device name",
                    Some(Edit::Segment(_)) => "ESP segment address",
                    None => "Input",
                };
                render_text(frame, area, title, &format!("{}_", self.input));
            }
            Screen::Upload => self.render_upload(frame, area),
            Screen::Result => self.render_result(frame, area),
            Screen::Help => render_text(
                frame,
                area,
                "Help",
                "[s / Enter] Select board\n[Enter] Confirm or reconnect board\n[Left / Right] Browse folders\n[Tab] Edit path and complete\n\nBoard missing?\nDue: connect the Programming USB port.\nOther boards: reconnect in bootloader mode.\nAFK handles supported reset and port changes automatically.\n\nReference: afk --help",
            ),
        }
    }

    fn render_list(&self, frame: &mut Frame<'_>, area: Rect, title: &str, rows: Vec<String>) {
        if rows.is_empty() {
            render_text(frame, area, title, "No entries available.");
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
                    .fg(Color::Black)
                    .bg(ACCENT)
                    .add_modifier(Modifier::BOLD),
            )
            .highlight_symbol("> ");
        frame.render_stateful_widget(
            list,
            area,
            &mut ListState::default().with_selected(Some(selected)),
        );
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
            label = label.fg(ACCENT).add_modifier(Modifier::BOLD);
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

    fn shortcuts(&self) -> &'static [&'static str] {
        match self.screen {
            Screen::Devices => &["[s] Select", "[B] Bootloader", "[n] Name", "[?] Help"],
            Screen::Identify => &["[Enter] Verify", "[Esc] Back"],
            Screen::Ports | Screen::Profiles => &["[Enter] Select", "[Esc] Back"],
            Screen::Files if self.path_input.is_some() => {
                &["[Tab] Complete", "[Enter] Open", "[Esc] List"]
            }
            Screen::Files
                if self
                    .board
                    .is_some_and(|board| board.protocol == Protocol::Esp) =>
            {
                &[
                    "[Left] Parent",
                    "[Right] Folder",
                    "[Enter] Select",
                    "[Tab] Path",
                    "[+] Add",
                    "[F] Review",
                    "[X] Clear",
                    "[Esc] Back",
                ]
            }
            Screen::Files => &[
                "[Left] Parent",
                "[Right] Folder",
                "[Enter] Select",
                "[Tab] Path",
                "[Esc] Back",
            ],
            Screen::Review => &["[Enter] Upload", "[A] Advanced", "[Esc] Files"],
            Screen::Advanced => &[
                "[Enter] Review",
                "[O] Address",
                "[B] Baud",
                "[C] Erase",
                "[P] Profile",
            ],
            Screen::Input => &["[Enter] Save", "[Esc] Back"],
            Screen::Upload => &["[Esc] Cancel"],
            Screen::Result => &["[Enter] Devices"],
            Screen::Help => &["[Esc] Back"],
        }
    }
}

fn render_header(frame: &mut Frame<'_>, area: Rect, compact: bool) {
    let version = format!("v{VERSION}");
    let [title_area, version_area] = Layout::horizontal([
        Constraint::Fill(1),
        Constraint::Length(version.len() as u16 + 1),
    ])
    .areas(area);
    let title = if compact {
        DISPLAY_NAME.to_owned()
    } else {
        format!("{DISPLAY_NAME} - {DESCRIPTION}")
    };
    let style = Style::new().fg(ACCENT).add_modifier(Modifier::BOLD);
    frame.render_widget(
        Paragraph::new(title).wrap(Wrap { trim: true }).style(style),
        title_area,
    );
    frame.render_widget(
        Paragraph::new(version)
            .alignment(Alignment::Right)
            .style(style),
        version_area,
    );
}

fn shortcut_bar(lines: Vec<Line<'static>>) -> Paragraph<'static> {
    Paragraph::new(lines).style(Style::new().fg(Color::Black).bg(Color::White))
}

fn shortcut_lines(shortcuts: &[&str], width: u16) -> Vec<Line<'static>> {
    let width = usize::from(width);
    let mut lines = Vec::new();
    let mut line = String::new();
    for shortcut in shortcuts {
        if !line.is_empty() {
            if line.len() + 2 + shortcut.len() > width {
                lines.push(Line::from(std::mem::take(&mut line)));
            } else {
                line.push_str("  ");
            }
        }
        line.push_str(shortcut);
    }
    if !line.is_empty() && line.len() + 2 + QUIT_SHORTCUT.len() > width {
        lines.push(Line::from(std::mem::take(&mut line)));
    }
    let padding = width.saturating_sub(line.len() + QUIT_SHORTCUT.len());
    line.extend(std::iter::repeat_n(' ', padding));
    line.push_str(QUIT_SHORTCUT);
    lines.push(Line::from(line));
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
    match protocol {
        Some(Protocol::Uf2) => extension.eq_ignore_ascii_case("uf2"),
        Some(Protocol::Esp) => extension.eq_ignore_ascii_case("bin"),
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

struct TerminalMode;

impl TerminalMode {
    fn enter() -> Result<Self> {
        terminal::enable_raw_mode()?;
        let guard = Self;
        execute!(io::stdout(), EnterAlternateScreen, crossterm::cursor::Hide)?;
        let _ = execute!(io::stdout(), EnableBracketedPaste);
        Ok(guard)
    }
}

impl Drop for TerminalMode {
    fn drop(&mut self) {
        let _ = terminal::disable_raw_mode();
        let _ = execute!(io::stdout(), DisableBracketedPaste);
        let _ = execute!(io::stdout(), LeaveAlternateScreen, crossterm::cursor::Show);
    }
}

pub fn run() -> Result<()> {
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
    event_loop(&mut terminal, &receiver, App::new(sender))
}

fn event_loop(
    terminal: &mut Terminal<CrosstermBackend<Stdout>>,
    receiver: &Receiver<Message>,
    mut app: App,
) -> Result<()> {
    loop {
        for message in receiver.try_iter().take(128) {
            app.message(message);
        }
        if app.quit_after_upload && app.screen == Screen::Result {
            return Ok(());
        }
        terminal.draw(|frame| app.render(frame))?;
        if event::poll(TICK)? {
            match event::read()? {
                Event::Key(key) if app.key(key) => return Ok(()),
                Event::Paste(text) => {
                    if let Some(input) = app.path_input.as_mut() {
                        input.insert(&clean_path_label(&text));
                        app.status = PATH_HINT.into();
                    } else if app.screen == Screen::Input {
                        app.input.push_str(&clean_path_label(&text));
                    }
                }
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn verification_app() -> App {
        let (sender, _) = mpsc::channel();
        let mut app = App::new(sender);
        app.scan_ready = true;
        app.devices = (1..=2)
            .map(|id| Device {
                id: format!("usb:{id}"),
                attachment: format!("attachment-{id}"),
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
        app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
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
    fn bootloader_and_name_shortcuts_open_their_screens() {
        let mut app = verification_app();
        app.key(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE));
        assert!(app.screen == Screen::Input);
        app.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        app.key(KeyEvent::new(KeyCode::Char('B'), KeyModifiers::SHIFT));
        assert!(app.screen == Screen::Profiles);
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
        for (columns, rows) in [(120, 25), (40, 35), (40, 15), (22, 8)] {
            let (sender, _) = mpsc::channel();
            let mut app = App::new(sender);
            let backend = TestBackend::new(columns, rows);
            let mut terminal = Terminal::new(backend)?;
            for screen in [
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
            assert!(top.starts_with(DISPLAY_NAME));
            assert!(top.ends_with(&format!("v{VERSION}")));
            if columns >= 64 {
                assert!(top.starts_with(&format!("{DISPLAY_NAME} - {DESCRIPTION}")));
            }
            if columns >= 40 && rows >= 15 {
                let footer = (0..columns)
                    .map(|column| buffer[(column, rows - 1)].symbol())
                    .collect::<String>();
                assert!(footer.starts_with("[Esc] Cancel"));
                assert!(footer.ends_with(QUIT_SHORTCUT));
                assert_eq!(buffer[(columns - 1, rows - 1)].bg, Color::White);
                assert_eq!(buffer[(0, rows - 1)].fg, Color::Black);

                app.set_screen(Screen::Devices);
                terminal.draw(|frame| app.render(frame))?;
                let buffer = terminal.backend().buffer();
                for shortcut in app.shortcuts() {
                    assert!((rows - 3..rows).any(|row| {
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
    fn friendly_board_names_progress_and_result_survive_narrow_layouts() -> Result<()> {
        use ratatui::backend::TestBackend;
        let mut app = verification_app();
        app.devices[0].name = "sam3x8e".into();
        assert_eq!(app.device_name(&app.devices[0]), "Arduino Due");
        let unknown = Device {
            name: "USB serial".into(),
            ..Device::default()
        };
        assert_eq!(app.device_name(&unknown), "USB serial");
        app.board = Some(boards::get("arduino-due-native")?);
        app.device = Some(app.devices[0].clone());
        app.upload_started = Some(Instant::now());
        app.upload_firmware = "firmware_blink_sam3x8e.bin".into();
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
            app.set_screen(Screen::Upload);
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
            app.message(Message::Finished(Ok(flash::Report {
                board: "arduino-due-native",
                protocol: Protocol::SamBa,
                device: "usb:1".into(),
                firmware: "blink.bin".into(),
                ranges: Vec::new(),
                verification: flash::Verification::Verified,
                addressed_image_sha256: String::new(),
                source_sha256: None,
                evidence: flash::Evidence::default(),
                bytes_written: 14336,
            })));
            terminal.draw(|frame| app.render(frame))?;
            let result = snapshot(&terminal);
            assert!(result.contains("14336 B"));
            assert!(result.contains("Verified"));
            assert!(result.lines().last().unwrap().ends_with(QUIT_SHORTCUT));
            println!("{result}");
        }
        Ok(())
    }
}
