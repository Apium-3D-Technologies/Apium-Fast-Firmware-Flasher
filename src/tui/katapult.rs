use crate::katapult::{
    self, Connection, Install, Inventory, Preview, Report, Request, Target, remote,
};

use super::*;

const INSTALL_BOARDS: [(&str, &str); 2] = [
    (katapult::EBB, "BTT EBB36/42 v1.2 · STM32G0B1CB · 8 KiB"),
    (katapult::OCTOPUS, "BTT Octopus v1.1 · STM32F446 · 32 KiB"),
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum View {
    Devices,
    Maintenance,
    InstallBoard,
    ApplicationFile,
    BootloaderFile,
    Review,
    Working,
    Result,
    Edit(Field),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Field {
    Host,
    Interface,
    Bitrate,
    Uuid,
    Config,
    Report,
}

impl Field {
    fn label(self) -> &'static str {
        match self {
            Self::Host => "SSH host alias or user@hostname (empty for local)",
            Self::Interface => "CAN interface ID (empty for all interfaces)",
            Self::Bitrate => "CAN bitrate in bits/s (empty to use the build metadata)",
            Self::Uuid => "Klipper CAN UUID (12 hexadecimal digits)",
            Self::Config => "Path to the Katapult build .config",
            Self::Report => "New path for the JSON report",
        }
    }

    fn view(self) -> View {
        match self {
            Self::Config => View::Review,
            Self::Report => View::Result,
            _ => View::Devices,
        }
    }
}

pub(super) struct Wizard {
    view: View,
    connection: Connection,
    host: Option<String>,
    inventory: Option<Inventory>,
    position: usize,
    viewport: Viewport,
    search: ListSearch,
    input: PathInput,
    target: Option<Target>,
    board: Option<&'static Board>,
    install: bool,
    firmware: Option<PathBuf>,
    katapult_file: Option<PathBuf>,
    config: Option<PathBuf>,
    preview: Option<Preview>,
    request: Option<Request>,
    units: Vec<String>,
    report: Option<Report>,
    status: String,
}

impl Default for Wizard {
    fn default() -> Self {
        Self {
            view: View::Devices,
            connection: Connection::default(),
            host: None,
            inventory: None,
            position: 0,
            viewport: Viewport::default(),
            search: ListSearch::default(),
            input: PathInput::default(),
            target: None,
            board: None,
            install: false,
            firmware: None,
            katapult_file: None,
            config: None,
            preview: None,
            request: None,
            units: Vec::new(),
            report: None,
            status: String::new(),
        }
    }
}

impl Wizard {
    pub(super) fn device_context(&self) -> Option<(String, &'static str)> {
        if matches!(
            self.view,
            View::Devices
                | View::Maintenance
                | View::Edit(Field::Host | Field::Interface | Field::Bitrate | Field::Uuid)
        ) {
            return None;
        }
        let target = self.target.as_ref()?;
        let controller = self
            .board
            .or_else(|| katapult::suggested_profile(target).ok())
            .map_or("Unknown MCU", board_family_name);
        Some((target.uuid.to_string(), controller))
    }

    pub fn file_hint(&self) -> &'static str {
        if self.view == View::BootloaderFile {
            "Choose your Katapult bootloader image."
        } else {
            "Choose the Klipper firmware image."
        }
    }

    pub fn text_entry(&self) -> bool {
        matches!(self.view, View::Edit(_)) || (self.search_available() && self.search.focused)
    }

    pub fn paste(&mut self, text: &str) {
        if matches!(self.view, View::Edit(_)) {
            self.input.insert(text);
        } else if self.search_available() {
            self.search.insert(text);
            self.refresh_search();
            self.position = 0;
            self.viewport.first.set(0);
        }
    }

    fn search_available(&self) -> bool {
        matches!(self.view, View::Devices | View::InstallBoard)
    }

    pub(super) fn search_key(&mut self, key: KeyEvent) -> bool {
        if !self.search_available() {
            return false;
        }
        let before = self.search.query().to_owned();
        if !self.search.key(key) {
            return false;
        }
        if self.search.query() != before {
            self.refresh_search();
            self.position = 0;
            self.viewport.first.set(0);
        }
        true
    }

    fn refresh_search(&mut self) {
        let matches = match self.view {
            View::Devices => self.search.rank(
                self.inventory
                    .iter()
                    .flat_map(|inventory| &inventory.targets)
                    .map(|target| vec![target.label()]),
            ),
            View::InstallBoard => self.search.rank(
                INSTALL_BOARDS
                    .iter()
                    .map(|(id, name)| vec![(*id).into(), (*name).into()]),
            ),
            _ => None,
        };
        self.search.update(matches);
    }

    fn list_count(&self) -> usize {
        self.search.count(match self.view {
            View::Devices => self
                .inventory
                .as_ref()
                .map_or(0, |inventory| inventory.targets.len()),
            View::InstallBoard => INSTALL_BOARDS.len(),
            _ => 0,
        })
    }

    fn selected_target(&self) -> Option<&Target> {
        self.inventory
            .as_ref()?
            .targets
            .get(self.search.index(self.position)?)
    }

    fn can_enter_uuid(&self) -> bool {
        self.inventory.as_ref().is_some_and(|inventory| {
            !inventory.targets.is_empty() || inventory.interfaces.len() == 1
        })
    }

    fn needs_maintenance(&self) -> bool {
        self.host.is_none() && !cfg!(target_os = "linux") && !self.connection.maintenance
    }

    fn choose_field(&mut self, field: Field) {
        let value = match field {
            Field::Host => self.host.clone(),
            Field::Interface => self.connection.interface.clone(),
            Field::Bitrate => self.connection.bitrate.map(|n| n.to_string()),
            Field::Config => self
                .config
                .as_ref()
                .map(|p| p.to_string_lossy().into_owned()),
            Field::Uuid | Field::Report => None,
        };
        self.input = PathInput::new(value.unwrap_or_default());
        self.view = View::Edit(field);
        self.status.clear();
    }
}

impl App {
    pub(super) fn open_can(&mut self) {
        self.can_wizard = Some(Wizard::default());
        self.refresh_can(cfg!(target_os = "linux"));
    }

    fn refresh_can(&mut self, search: bool) {
        let Some(wizard) = &mut self.can_wizard else {
            return;
        };
        wizard.view = View::Devices;
        wizard.inventory = None;
        wizard.search = ListSearch::default();
        wizard.position = 0;
        wizard.viewport.first.set(0);
        wizard.status = "Reading CAN interfaces and Klipper targets…".into();
        self.pending = self.pending.wrapping_add(1);
        let id = self.pending;
        let connection = wizard.connection.clone();
        let host = wizard.host.clone();
        let tx = self.sender.clone();
        thread::spawn(move || {
            let result = if let Some(host) = host {
                remote::discover(&host, &connection, search)
            } else {
                katapult::discover(&connection, search)
            };
            let _ = tx.send(Message::CanInventory(id, result));
        });
    }

    pub(super) fn can_inventory(&mut self, result: Result<Inventory>) {
        let Some(wizard) = &mut self.can_wizard else {
            return;
        };
        match result {
            Ok(inventory) => {
                wizard.status = if inventory.targets.is_empty() {
                    if inventory.interfaces.is_empty() {
                        "Connect a CAN adapter or choose the Linux printer host with [H].".into()
                    } else if inventory.interfaces.len() == 1 {
                        "No targets yet. Search in maintenance mode or enter a known CAN UUID."
                            .into()
                    } else {
                        "No targets yet. Search in maintenance mode or select an adapter for UUID entry."
                            .into()
                    }
                } else {
                    "Choose the Klipper device to flash.".into()
                };
                wizard.inventory = Some(inventory);
                wizard.refresh_search();
            }
            Err(error) => wizard.status = format!("{error:#}"),
        }
    }

    fn can_file_browser(&mut self, boot: bool) {
        let Some(wizard) = &mut self.can_wizard else {
            return;
        };
        wizard.view = if boot {
            View::BootloaderFile
        } else {
            View::ApplicationFile
        };
        self.board = wizard.board;
        self.settings.protocol = Some(Protocol::Stm32Dfu);
        self.open_firmware_explorer();
        self.status = self.file_hint().into();
    }

    pub(super) fn can_back_from_files(&mut self) {
        let Some(wizard) = &mut self.can_wizard else {
            return;
        };
        let back_to_application = wizard.view == View::BootloaderFile;
        if back_to_application {
            self.can_file_browser(false);
        } else {
            wizard.view = if wizard.install {
                View::InstallBoard
            } else {
                View::Devices
            };
            self.set_screen(Screen::Devices);
        }
    }

    pub(super) fn can_select_file(&mut self, path: PathBuf) {
        let Some(wizard) = &mut self.can_wizard else {
            return;
        };
        if wizard.view == View::BootloaderFile {
            wizard.katapult_file = Some(path);
        } else {
            wizard.firmware = Some(path);
            if wizard.install {
                self.can_file_browser(true);
                return;
            }
        }
        self.start_can_preview();
    }

    fn start_can_preview(&mut self) {
        self.set_screen(Screen::Devices);
        let Some(wizard) = &mut self.can_wizard else {
            return;
        };
        let (Some(board), Some(firmware)) = (wizard.board, &wizard.firmware) else {
            return;
        };
        wizard.view = View::Review;
        wizard.status = "Checking firmware…".into();
        wizard.preview = None;
        wizard.request = None;
        let request = Request {
            firmware: firmware.clone(),
            offset: None,
            board: board.id.clone(),
            target: wizard.target.clone(),
            connection: wizard.connection.clone(),
            allow_stop: false,
            approved_units: None,
            install: if wizard.install {
                wizard.katapult_file.as_ref().map(|path| Install {
                    firmware: path.clone(),
                    config: wizard.config.clone(),
                    device: None,
                    confirmed: false,
                    allow_unconfirmed_build: false,
                })
            } else {
                None
            },
            wait_seconds: 45,
        };
        wizard.request = Some(request.clone());
        self.pending = self.pending.wrapping_add(1);
        let id = self.pending;
        let host = wizard.host.clone();
        let tx = self.sender.clone();
        thread::spawn(move || {
            let result = katapult::preview(&request).and_then(|preview| {
                let units = if let Some(host) = host {
                    remote::service_units(&host, &request)?
                } else {
                    katapult::service_units(&request)?
                };
                Ok((preview, units))
            });
            let _ = tx.send(Message::CanPreview(id, result));
        });
    }

    pub(super) fn can_preview(&mut self, result: Result<(Preview, Vec<String>)>) {
        let Some(wizard) = &mut self.can_wizard else {
            return;
        };
        match result {
            Ok((preview, units)) => {
                wizard.status = if wizard.needs_maintenance() {
                    "Desktop CAN requires Klipper to be stopped. Return to the target list and confirm maintenance with [M]."
                } else if wizard.install {
                    "Confirm the bootloader replacement and Klipper update."
                } else {
                    "Confirm the target and firmware to start the update."
                }
                .into();
                wizard.preview = Some(preview);
                wizard.units = units;
            }
            Err(error) => wizard.status = format!("{error:#}"),
        }
    }

    fn start_can_update(&mut self) {
        let Some(wizard) = &mut self.can_wizard else {
            return;
        };
        let (Some(preview), Some(mut request)) = (&wizard.preview, wizard.request.clone()) else {
            return;
        };
        if wizard.needs_maintenance() {
            wizard.status = "Desktop CAN requires Klipper to be stopped. Return to the target list and confirm maintenance with [M].".into();
            return;
        }
        request.allow_stop = !wizard.units.is_empty();
        request.approved_units = Some(wizard.units.clone());
        if let Some(install) = request.install.as_mut() {
            install.confirmed = true;
            install.allow_unconfirmed_build = preview.katapult_build_config == Some(false);
        }
        let host = wizard.host.clone();
        wizard.view = View::Working;
        let id = self.begin_operation();
        self.status = "Preparing Katapult update…".into();
        let tx = self.sender.clone();
        let cancel = self.cancel.clone();
        self.spawn_operation(
            id,
            move || {
                let publish = |update| {
                    let _ = tx.send(Message::Progress(id, update));
                };
                if let Some(host) = host {
                    remote::flash(&host, request, &cancel, publish)
                } else {
                    Ok(katapult::flash(request, &cancel, publish))
                }
            },
            Message::CanFinished,
        );
    }

    pub(super) fn can_finished(&mut self, result: Result<Report>) {
        self.finish_operation();
        let Some(wizard) = &mut self.can_wizard else {
            return;
        };
        wizard.view = View::Result;
        wizard.report = None;
        wizard.status = match result {
            Ok(report) => {
                let text = report.summary();
                wizard.report = Some(report);
                text
            }
            Err(error) => format!("{error:#}"),
        };
    }

    fn can_stop_waiting(&self) -> bool {
        self.progress.as_ref().is_none_or(|p| {
            matches!(
                p.stage,
                flash::Stage::Connecting | flash::Stage::WaitingForBootloader
            )
        })
    }

    pub(super) fn can_key(&mut self, key: KeyEvent) {
        let Some(wizard) = &mut self.can_wizard else {
            return;
        };
        let view = wizard.view;
        let installing = wizard.install;
        if view == View::Working {
            if key.code == KeyCode::Esc && self.can_stop_waiting() {
                self.cancel.request();
                self.status = "Stopping at the next safe point…".into();
            }
            return;
        }
        if key.code == KeyCode::Esc {
            wizard.status.clear();
            match view {
                View::Devices => {
                    self.pending = self.pending.wrapping_add(1);
                    self.can_wizard = None;
                    self.board = None;
                    self.settings.protocol = None;
                    self.set_screen(Screen::Devices);
                }
                View::Review => self.can_file_browser(installing),
                View::Edit(field) => wizard.view = field.view(),
                _ => {
                    wizard.view = View::Devices;
                    wizard.search = ListSearch::default();
                    wizard.position = 0;
                }
            }
            return;
        }
        if let View::Edit(field) = view {
            if key.code == KeyCode::Enter {
                if let Err(error) = self.submit_can_field(field)
                    && let Some(wizard) = &mut self.can_wizard
                {
                    wizard.status = format!("{error:#}");
                }
            } else {
                wizard.input.edit(key);
            }
            return;
        }
        match (view, key.code) {
            (View::Devices, KeyCode::Up) => wizard.position = wizard.position.saturating_sub(1),
            (View::Devices, KeyCode::Down) => {
                wizard.position = (wizard.position + 1).min(wizard.list_count().saturating_sub(1));
            }
            (View::Devices, KeyCode::Enter) => {
                if let Some(target) = wizard.selected_target().cloned() {
                    self.choose_can_target(target);
                } else if !wizard.search.has_filter() {
                    self.refresh_can(true);
                }
            }
            (View::Devices, KeyCode::Char('u' | 'U')) if wizard.can_enter_uuid() => {
                wizard.choose_field(Field::Uuid)
            }
            (View::Devices, KeyCode::Char('h' | 'H')) => wizard.choose_field(Field::Host),
            (View::Devices, KeyCode::Char('a' | 'A')) => wizard.choose_field(Field::Interface),
            (View::Devices, KeyCode::Char('b' | 'B')) => wizard.choose_field(Field::Bitrate),
            (View::Devices, KeyCode::Char('r' | 'R')) => self.refresh_can(true),
            (View::Devices, KeyCode::Char('m' | 'M')) => wizard.view = View::Maintenance,
            (View::Devices, KeyCode::Char('i' | 'I')) => {
                let selected = wizard.selected_target().cloned();
                wizard.view = View::InstallBoard;
                wizard.search = ListSearch::default();
                wizard.install = true;
                wizard.position =
                    usize::from(selected.as_ref().is_some_and(|target| target.bridge));
                wizard.target = selected;
                wizard.board = None;
                wizard.katapult_file = None;
                wizard.config = None;
                wizard.status.clear();
            }
            (View::Maintenance, KeyCode::Enter) => {
                wizard.connection.maintenance = true;
                self.refresh_can(true);
            }
            (View::InstallBoard, KeyCode::Up | KeyCode::Down) if wizard.list_count() == 2 => {
                wizard.position = 1 - wizard.position.min(1)
            }
            (View::InstallBoard, KeyCode::Enter) => {
                let Some(index) = wizard.search.index(wizard.position) else {
                    return;
                };
                wizard.board = boards::get(INSTALL_BOARDS[index].0).ok();
                if wizard
                    .target
                    .as_ref()
                    .is_some_and(|target| target.bridge != (index == 1))
                {
                    wizard.target = None;
                }
                self.can_file_browser(false);
            }
            (View::Review, KeyCode::Enter) => self.start_can_update(),
            (View::Review, KeyCode::Char('g' | 'G')) if wizard.install => {
                wizard.choose_field(Field::Config)
            }
            (View::Result, KeyCode::Char('s' | 'S')) if wizard.report.is_some() => {
                wizard.choose_field(Field::Report)
            }
            (View::Result, KeyCode::Enter) => self.refresh_can(false),
            (_, KeyCode::Char(ch))
                if wizard.search_available()
                    && (view != View::Devices || !ch.eq_ignore_ascii_case(&'u'))
                    && !(key.modifiers - KeyModifiers::SHIFT)
                        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
                    && !ch.is_control() =>
            {
                wizard.paste(ch.encode_utf8(&mut [0; 4]));
            }
            _ => {}
        }
    }

    fn choose_can_target(&mut self, target: Target) {
        let Some(wizard) = &mut self.can_wizard else {
            return;
        };
        match katapult::suggested_profile(&target) {
            Ok(board) => {
                wizard.board = Some(board);
                wizard.target = Some(target);
                wizard.install = false;
                self.can_file_browser(false);
            }
            Err(error) => wizard.status = format!("{error:#}"),
        }
    }

    fn submit_can_field(&mut self, field: Field) -> Result<()> {
        let wizard = self
            .can_wizard
            .as_mut()
            .context("Klipper CAN workflow closed")?;
        let value = wizard.input.value.trim();
        let optional = (!value.is_empty()).then(|| value.to_owned());
        match field {
            Field::Host => {
                wizard.host = optional;
                wizard.connection = Connection::default();
                self.refresh_can(false);
            }
            Field::Interface => {
                wizard.connection.interface = optional;
                self.refresh_can(false);
            }
            Field::Bitrate => {
                let rate = optional.as_deref().map(str::parse::<u32>).transpose()?;
                anyhow::ensure!(
                    rate.is_none_or(|n| (10_000..=1_000_000).contains(&n)),
                    "Enter a classic CAN bitrate from 10000 to 1000000"
                );
                wizard.connection.bitrate = rate;
                self.refresh_can(true);
            }
            Field::Uuid => {
                let uuid = value.parse()?;
                let inventory = wizard
                    .inventory
                    .as_ref()
                    .context("Wait for CAN interface discovery")?;
                let target = katapult::explicit_target(inventory, uuid)?;
                self.choose_can_target(target);
            }
            Field::Config => {
                wizard.config = optional.map(PathBuf::from);
                self.start_can_preview();
            }
            Field::Report => {
                anyhow::ensure!(!value.is_empty(), "Enter a report file path");
                let report = wizard
                    .report
                    .as_ref()
                    .context("No Katapult report is available")?;
                cli::save_report(&PathBuf::from(value), &serde_json::to_value(report)?)?;
                wizard.status = format!("{}\nSaved report to {value}", report.summary());
                wizard.view = View::Result;
            }
        }
        Ok(())
    }

    fn can_shortcuts(&self, wizard: &Wizard) -> Vec<&'static str> {
        if self.quit_confirmation {
            return self.shortcuts();
        }
        if wizard.search_available() && wizard.search.focused {
            let mut keys = vec!["[↑↓] Move", "[ESC] Clear search"];
            if wizard.list_count() > 0 {
                keys.push("[ENTER] Select");
            }
            return keys;
        }
        match wizard.view {
            View::Devices => {
                let mut keys = vec!["[ESC] USB devices"];
                if wizard.selected_target().is_some() {
                    keys.extend(["[↑↓] Select", "[ENTER] Firmware", "[R] Search"]);
                } else if !wizard.search.has_filter() {
                    keys.push("[ENTER/R] Search");
                }
                if wizard.can_enter_uuid() {
                    keys.push("[U] UUID");
                }
                keys.extend([
                    "[I] Install Katapult",
                    "[H] SSH host",
                    "[A] Adapter",
                    "[B] Bitrate",
                    "[M] Maintenance",
                ]);
                keys
            }
            View::Maintenance => vec!["[ESC] Back", "[ENTER] Confirm maintenance"],
            View::InstallBoard => vec!["[ESC] Back", "[↑↓] Board", "[ENTER] Choose firmware"],
            View::Review => {
                let mut keys = vec!["[ESC] Back"];
                if wizard.preview.is_some()
                    && wizard.request.is_some()
                    && !wizard.needs_maintenance()
                {
                    keys.push(if wizard.install {
                        "[ENTER] Install and flash"
                    } else {
                        "[ENTER] Flash Klipper"
                    });
                }
                if wizard.install {
                    keys.push("[G] Katapult .config");
                }
                keys
            }
            View::Working if self.can_stop_waiting() => vec!["[ESC] Stop waiting"],
            View::Working => Vec::new(),
            View::Result => {
                let mut keys = vec!["[ESC] Back", "[ENTER] Devices"];
                if wizard.report.is_some() {
                    keys.push("[S] Save report");
                }
                keys
            }
            View::Edit(_) => vec!["[ESC] Back", "[ENTER] Apply"],
            View::ApplicationFile | View::BootloaderFile => vec!["[ESC] Back"],
        }
    }

    pub(super) fn render_can(&self, frame: &mut Frame<'_>) {
        let Some(wizard) = &self.can_wizard else {
            return;
        };
        let shortcuts = shortcut_lines(
            &self.can_shortcuts(wizard),
            frame.area().width,
            self.quit_shortcut(),
            self.help_available(),
        );
        let area = self.render_operation_header(frame, frame.area(), Some("Klipper CAN"), None);
        let [body, status, footer] = Layout::vertical([
            Constraint::Min(1),
            Constraint::Length(3),
            Constraint::Length(shortcuts.len() as u16),
        ])
        .areas(area);
        frame.render_widget(shortcut_bar(shortcuts), footer);
        if self.quit_confirmation {
            self.render_quit_confirmation(frame, body);
            return;
        }
        let body = if wizard.search_available() {
            let [search, list] = Layout::vertical([
                Constraint::Length(ListSearch::height(body.height)),
                Constraint::Min(1),
            ])
            .areas(body);
            wizard.search.render(frame, search);
            list
        } else {
            body
        };
        match wizard.view {
            View::Devices => {
                let mut lines = vec![format!(
                    "Connection · {}",
                    wizard
                        .host
                        .as_deref()
                        .unwrap_or(if cfg!(target_os = "linux") {
                            "Local SocketCAN"
                        } else {
                            "Local USB-CAN"
                        })
                )];
                if let Some(inventory) = &wizard.inventory {
                    let visible = usize::from(body.height).saturating_sub(5).max(1);
                    let start =
                        wizard
                            .viewport
                            .start(wizard.position, wizard.list_count(), visible);
                    for (index, target) in wizard
                        .search
                        .items(&inventory.targets)
                        .enumerate()
                        .skip(start)
                        .take(visible)
                    {
                        lines.push(format!(
                            "{}{}",
                            if index == wizard.position {
                                "› "
                            } else {
                                "  "
                            },
                            target.label()
                        ));
                    }
                    if !inventory.interfaces.is_empty() {
                        lines.push(format!(
                            "Adapter IDs · {}",
                            inventory
                                .interfaces
                                .iter()
                                .map(|a| a.id.as_str())
                                .collect::<Vec<_>>()
                                .join(", ")
                        ));
                    }
                    if let Some(warning) = inventory.warnings.first() {
                        lines.push(warning.clone());
                    }
                }
                render_text(frame, body, "CAN devices", &lines.join("\n"));
            }
            View::Maintenance => {
                render_text(
                    frame,
                    body,
                    "CAN maintenance",
                    "For direct desktop CAN, stop Klipper on the printer host before searching or flashing. Confirm once Klipper is stopped.",
                );
            }
            View::InstallBoard => {
                let lines = wizard
                    .search
                    .items(&INSTALL_BOARDS)
                    .enumerate()
                    .map(|(index, (_, name))| {
                        format!(
                            "{} {name}",
                            if index == wizard.position { "›" } else { " " }
                        )
                    })
                    .collect::<Vec<_>>();
                render_text(
                    frame,
                    body,
                    "Select the exact board revision",
                    &lines.join("\n"),
                );
            }
            View::Review => {
                let mut lines = Vec::new();
                if let Some(target) = &wizard.target {
                    lines.push(target.label());
                }
                if let Some(board) = wizard.board {
                    lines.push(board.name.clone());
                }
                if let Some(path) = &wizard.firmware {
                    lines.push(path.display().to_string());
                }
                if let Some(plan) = &wizard.preview {
                    lines.push(format!(
                        "{} bytes at 0x{:08x}",
                        plan.application_bytes, plan.application_start
                    ));
                    if let Some(rate) = plan.can_bitrate {
                        lines.push(format!("CAN bitrate · {rate} bit/s"));
                    }
                    lines.extend(plan.warnings.iter().cloned());
                    if !wizard.units.is_empty() {
                        lines.push(format!("Stop and restore · {}", wizard.units.join(", ")));
                    }
                    if wizard.install {
                        lines.push("Replaces the original bootloader. Disconnect heaters and motors before entering ROM DFU.".into());
                    }
                }
                render_text(frame, body, "Review Klipper update", &lines.join("\n"));
            }
            View::Working => {
                let [message, bar] =
                    Layout::vertical([Constraint::Min(1), Constraint::Length(3)]).areas(body);
                render_text(frame, message, "Updating Klipper", &self.status);
                let fraction = self
                    .progress
                    .as_ref()
                    .and_then(|update| update.fraction)
                    .unwrap_or_default();
                frame.render_widget(
                    ratatui::widgets::Gauge::default()
                        .block(panel("Progress"))
                        .ratio(fraction.clamp(0.0, 1.0)),
                    bar,
                );
            }
            View::Result => {
                render_text(frame, body, "Klipper update result", &wizard.status);
            }
            View::Edit(field) => {
                render_text(frame, body, field.label(), &wizard.input.value);
            }
            View::ApplicationFile | View::BootloaderFile => {}
        }
        if !matches!(wizard.view, View::Working | View::Result) {
            let message = if wizard.search_available()
                && wizard.search.has_filter()
                && wizard.list_count() == 0
            {
                "No matches. Edit the search or press [ESC] to clear it."
            } else {
                &wizard.status
            };
            frame.render_widget(
                Paragraph::new(message)
                    .style(Style::new().fg(MUTED))
                    .wrap(Wrap { trim: true }),
                status,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[test]
    fn can_wizard_keeps_red_margins_on_both_bars() -> Result<()> {
        let (sender, _) = mpsc::channel();
        let mut app = App::new(sender);
        app.set_screen(Screen::Devices);
        app.can_wizard = Some(Wizard::default());
        let width = 80;
        let height = 20;
        let mut terminal = Terminal::new(ratatui::backend::TestBackend::new(width, height))?;
        terminal.draw(|frame| app.render(frame))?;
        let buffer = terminal.backend().buffer();
        for row in [0, height - 2, height - 1] {
            for column in [0, width - 1] {
                let cell = &buffer[(column, row)];
                assert_eq!(cell.symbol(), " ");
                assert_eq!(cell.bg, BAR_BACKGROUND);
            }
        }
        assert_eq!(buffer[(1, 0)].symbol(), "F");
        let last_row = buffer.content[(height as usize - 1) * width as usize..]
            .iter()
            .map(|cell| cell.symbol())
            .collect::<String>();
        assert!(last_row.contains("[Q] Quit"));
        Ok(())
    }

    #[test]
    fn filtering_install_profiles_keeps_the_board_selection_mapped() {
        let mut app = App::new(mpsc::channel().0);
        app.set_screen(Screen::Devices);
        app.can_wizard = Some(Wizard {
            view: View::InstallBoard,
            ..Wizard::default()
        });
        app.key(key(KeyCode::Char('/')));
        for ch in "STM32F446".chars() {
            app.key(key(KeyCode::Char(ch)));
        }
        assert_eq!(app.can_wizard.as_ref().unwrap().list_count(), 1);
        app.key(key(KeyCode::Enter));
        assert_eq!(app.board.unwrap().id, katapult::OCTOPUS);
        assert!(app.screen == Screen::Files);
    }

    #[test]
    fn narrow_can_menus_show_available_keys_and_help_returns_to_the_file_list() -> Result<()> {
        let mut app = App::new(mpsc::channel().0);
        app.set_screen(Screen::Devices);
        app.can_wizard = Some(Wizard::default());
        let mut terminal = Terminal::new(ratatui::backend::TestBackend::new(40, 15))?;
        terminal.draw(|frame| app.render(frame))?;
        let screen = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect::<String>();
        for label in [
            "[ESC] USB devices",
            "[ENTER/R] Search",
            "[H] SSH host",
            "[A] Adapter",
            "[B] Bitrate",
            "[M] Maintenance",
            "[I] Install Katapult",
            "[?] Help",
        ] {
            assert!(screen.contains(label), "Missing {label}");
        }
        assert!(!screen.contains("[U] UUID"));
        app.key(key(KeyCode::Char('u')));
        assert!(app.can_wizard.as_ref().unwrap().view == View::Devices);
        app.key(key(KeyCode::Char('h')));
        assert!(app.can_wizard.as_ref().unwrap().view == View::Edit(Field::Host));
        app.key(key(KeyCode::Esc));
        app.key(key(KeyCode::Char('m')));
        assert!(app.can_wizard.as_ref().unwrap().view == View::Maintenance);
        app.key(key(KeyCode::Esc));

        app.can_file_browser(false);
        app.index = 3;
        app.key(key(KeyCode::Char('?')));
        assert!(app.screen == Screen::Help);
        app.key(key(KeyCode::Down));
        app.key(key(KeyCode::Esc));
        assert!(app.screen == Screen::Files);
        assert!(app.can_wizard.as_ref().unwrap().view == View::ApplicationFile);
        assert_eq!(app.index, 3);
        Ok(())
    }

    #[test]
    fn can_actions_reflect_the_current_update_stage_and_result() {
        let mut app = App::new(mpsc::channel().0);
        app.set_screen(Screen::Devices);
        app.can_wizard = Some(Wizard {
            view: View::Review,
            install: true,
            ..Wizard::default()
        });
        assert!(
            app.can_shortcuts(app.can_wizard.as_ref().unwrap())
                .contains(&"[G] Katapult .config")
        );
        app.key(key(KeyCode::Char('g')));
        assert!(app.can_wizard.as_ref().unwrap().view == View::Edit(Field::Config));
        app.key(key(KeyCode::Esc));
        app.can_wizard.as_mut().unwrap().view = View::Working;
        app.begin_operation();
        app.progress = Some(Progress {
            stage: flash::Stage::Writing,
            message: String::new(),
            fraction: None,
        });
        assert!(
            app.can_shortcuts(app.can_wizard.as_ref().unwrap())
                .is_empty()
        );
        app.key(key(KeyCode::Esc));
        assert!(!app.cancel.requested());
        app.progress.as_mut().unwrap().stage = flash::Stage::WaitingForBootloader;
        assert!(
            app.can_shortcuts(app.can_wizard.as_ref().unwrap())
                .contains(&"[ESC] Stop waiting")
        );
        app.key(key(KeyCode::Esc));
        assert!(app.cancel.requested());
        app.can_finished(Err(anyhow!("No report")));
        assert!(
            !app.can_shortcuts(app.can_wizard.as_ref().unwrap())
                .contains(&"[S] Save report")
        );
    }

    #[test]
    fn choosing_can_opens_the_existing_file_browser_and_keeps_review_explicit() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let image = directory.path().join("klipper.bin");
        let mut bytes = 0x2001_0000u32.to_le_bytes().to_vec();
        bytes.extend_from_slice(&0x0800_2021u32.to_le_bytes());
        bytes.resize(64, 0xff);
        fs::write(&image, bytes)?;
        let (sender, receiver) = mpsc::channel();
        let mut app = App::new(sender);
        app.set_screen(Screen::Devices);
        app.can_wizard = Some(Wizard {
            inventory: Some(Inventory {
                interfaces: Vec::new(),
                warnings: Vec::new(),
                targets: vec![Target {
                    uuid: "112233445566".parse()?,
                    interface: "can0".into(),
                    name: Some("mcu toolhead".into()),
                    application: katapult::Application::Configured,
                    bridge: false,
                }],
            }),
            ..Wizard::default()
        });
        app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(app.screen == Screen::Files);
        assert_eq!(
            app.device_context().map(|(device, _)| device),
            Some("112233445566".into())
        );
        app.select_file(image);
        app.message(receiver.recv_timeout(Duration::from_secs(5))?);
        let wizard = app.can_wizard.as_ref().unwrap();
        assert!(wizard.view == View::Review && wizard.preview.is_some());
        assert!(!app.operation_active());
        let mut terminal = Terminal::new(ratatui::backend::TestBackend::new(100, 24))?;
        terminal.draw(|frame| app.render(frame))?;
        let rendered = terminal.backend().to_string();
        assert!(
            rendered
                .lines()
                .nth(1)
                .unwrap()
                .contains("Device: 112233445566 (")
        );
        Ok(())
    }
}
