use super::*;

pub(super) const RENAME_KLIPPER_DEVICE: &str = "Rename Klipper Device";
pub(super) const FLASH: usize = 0;
pub(super) const RESET: usize = 1;
pub(super) const ERASE: usize = 2;
pub(super) const EXTRACT: usize = 3;
pub(super) const MONITOR: usize = 4;
pub(super) const BOOTLOADER: usize = 5;
pub(super) const RENAME: usize = 6;
pub(super) const MCU_INFO: usize = 7;
pub(super) const SETTINGS: usize = 8;

pub(super) const ITEMS: &[&str] = &[
    "Flash Firmware",
    "Reset Controller",
    "Erase Flash",
    "Extract Firmware",
    "Serial Monitor",
    "Flash Bootloader",
    RENAME_KLIPPER_DEVICE,
    "MCU Info",
    "Settings",
];

pub(super) const COMPACT_ITEMS: &[&str] = &[
    "Flash", "Reset", "Erase", "Extract", "Monitor", "BLoader", "Rename", "Info", "Settings",
];

fn item_enabled(index: usize) -> bool {
    index < ITEMS.len() && !matches!(index, BOOTLOADER | SETTINGS)
}

impl App {
    pub(super) fn open_home(&mut self) {
        if self.operation_active() {
            return;
        }
        self.clear_workflow();
        self.set_screen(Screen::Home);
    }

    pub(super) fn open_home_item(&mut self, index: usize) {
        if !item_enabled(index) || self.operation_active() {
            return;
        }
        self.clear_workflow();
        self.home_index = index;
        self.monitor.take();
        self.monitor_resume = None;
        match index {
            FLASH => {
                self.purpose = Purpose::Flash;
                self.set_screen(Screen::Devices);
            }
            RESET => {
                self.purpose = Purpose::Reset;
                self.set_screen(Screen::Devices);
            }
            ERASE => {
                self.purpose = Purpose::Erase;
                self.device = None;
                self.erase_report = None;
                self.set_screen(Screen::Devices);
            }
            EXTRACT => {
                self.purpose = Purpose::Extract;
                self.set_screen(Screen::Devices);
            }
            MONITOR => {
                self.purpose = Purpose::Monitor;
                self.set_screen(Screen::Devices);
            }
            BOOTLOADER => {
                self.purpose = Purpose::Bootloader;
                self.set_screen(Screen::Devices);
            }
            RENAME => {
                self.purpose = Purpose::Rename;
                self.set_screen(Screen::Devices);
            }
            MCU_INFO => {
                self.purpose = Purpose::McuInfo;
                self.set_screen(Screen::Devices);
            }
            SETTINGS => self.set_screen(Screen::Settings),
            _ => {}
        }
    }

    pub(super) fn navigate_home(&mut self, key: KeyCode) -> bool {
        let next = match key {
            KeyCode::Up => (0..self.index).rev().find(|&index| item_enabled(index)),
            KeyCode::Down => (self.index + 1..ITEMS.len()).find(|&index| item_enabled(index)),
            KeyCode::Home => (0..ITEMS.len()).find(|&index| item_enabled(index)),
            KeyCode::End => (0..ITEMS.len()).rev().find(|&index| item_enabled(index)),
            _ => return false,
        };
        if let Some(index) = next {
            self.index = index;
        }
        true
    }

    pub(super) fn rename_device(&mut self) {
        let selected = self
            .visible_devices()
            .get(self.index)
            .map(|device| (*device).clone());
        if let Some(device) = selected {
            let name = flash::klipper_board_name(&device.name).to_owned();
            self.board = self.detected_board(&device);
            self.device = Some(device);
            self.start_input(Edit::UsbName, name);
        }
    }

    pub(super) fn start_device_rename(&mut self) {
        let Some(target) = self.device.clone() else {
            return;
        };
        let name = self.input.value.trim().to_owned();
        let operation = self.begin_operation();
        let cancel = self.cancel.clone();
        let sender = self.sender.clone();
        self.spawn_operation(
            operation,
            move || {
                flash::rename_klipper(&target, &name, &cancel, |progress| {
                    let _ = sender.send(Message::Progress(operation, progress));
                })
            },
            Message::RenameFinished,
        );
    }

    pub(super) fn render_home_screen(&self, frame: &mut Frame<'_>, area: Rect) {
        let shortcuts = shortcut_lines(
            &self.shortcuts(),
            area.width,
            self.quit_shortcut(),
            self.help_available(),
        );
        let menu_height = ITEMS.len() as u16 + 2;
        let footer_height = shortcuts.len() as u16;
        let reserved = menu_height + 1 + footer_height;
        let footer_gap = u16::from(area.height > reserved);
        let remaining = area.height.saturating_sub(reserved + footer_gap);
        let logo_gap = u16::from(remaining > 1);
        let hint_height = remaining.saturating_sub(logo_gap).min(2);
        let available = remaining.saturating_sub(logo_gap + hint_height);
        let logo_height = logo::height(area.width, available);
        let [header, _, logo, _, menu, hint, _, _, footer] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Fill(1),
            Constraint::Length(logo_height),
            Constraint::Length(logo_gap),
            Constraint::Length(menu_height),
            Constraint::Length(hint_height),
            Constraint::Fill(1),
            Constraint::Length(footer_gap),
            Constraint::Length(footer_height),
        ])
        .areas(area);
        render_header(frame, header, None);
        logo::render(frame, logo);
        let width = menu.width.saturating_sub(4).min(44);
        self.render_home_menu(
            frame,
            Rect::new(
                menu.x + (menu.width - width) / 2,
                menu.y,
                width,
                menu.height,
            ),
        );
        frame.render_widget(
            Paragraph::new(self.status_text())
                .alignment(Alignment::Center)
                .wrap(Wrap { trim: true })
                .style(Style::new().fg(MUTED)),
            hint,
        );
        frame.render_widget(shortcut_bar(shortcuts), footer);
    }

    pub(super) fn render_home_menu(&self, frame: &mut Frame<'_>, area: Rect) {
        // Leave room for the panel border, selection marker and status text.
        let compact = area.width < 36;
        let labels = if compact { COMPACT_ITEMS } else { ITEMS };
        let items = labels.iter().enumerate().map(|(index, label)| {
            if item_enabled(index) {
                ListItem::new(format!(" {label}"))
            } else {
                let status = if compact { "" } else { " (Coming soon)" };
                ListItem::new(format!(" {label}{status}")).style(Style::new().fg(MUTED))
            }
        });
        let list = List::new(items)
            .block(panel("Operations"))
            .highlight_symbol(" › ")
            .highlight_style(Style::new().fg(ON_ACCENT).bg(ACCENT).bold());
        frame.render_stateful_widget(
            list,
            area,
            &mut ListState::default().with_selected(item_enabled(self.index).then_some(self.index)),
        );
    }
}
