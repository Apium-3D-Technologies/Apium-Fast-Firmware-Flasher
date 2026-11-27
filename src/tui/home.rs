use super::*;

pub(super) const ITEMS: &[&str] = &[
    "Flash",
    "Reset",
    "Erase",
    "Monitor",
    "Bootloader",
    "Rename Device",
    "Settings",
];

impl App {
    pub(super) fn open_home(&mut self) {
        if self.operation_active() {
            return;
        }
        self.clear_workflow();
        self.set_screen(Screen::Home);
    }

    pub(super) fn open_home_item(&mut self, index: usize) {
        if index >= ITEMS.len() || self.operation_active() {
            return;
        }
        self.clear_workflow();
        self.home_index = index;
        self.monitor.take();
        self.monitor_resume = None;
        match index {
            0 => {
                self.purpose = Purpose::Flash;
                self.set_screen(Screen::Devices);
            }
            1 => {
                self.purpose = Purpose::Reset;
                self.set_screen(Screen::Devices);
            }
            2 => {
                self.purpose = Purpose::Erase;
                self.device = None;
                self.erase_report = None;
                self.set_screen(Screen::Devices);
            }
            3 => {
                self.purpose = Purpose::Monitor;
                self.set_screen(Screen::Devices);
            }
            4 => {
                self.purpose = Purpose::Bootloader;
                self.set_screen(Screen::Devices);
            }
            5 => {
                self.purpose = Purpose::Rename;
                self.set_screen(Screen::Devices);
            }
            6 => self.set_screen(Screen::Settings),
            _ => {}
        }
    }

    pub(super) fn rename_device(&mut self) {
        let selected = self
            .visible_devices()
            .get(self.index)
            .map(|device| (*device).clone());
        if let Some(device) = selected {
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

    pub(super) fn render_home_screen(&self, frame: &mut Frame<'_>, area: Rect) {
        let shortcuts = shortcut_lines(
            &self.shortcuts(),
            area.width,
            self.quit_shortcut(),
            self.help_available(),
        );
        let menu_height = ITEMS.len() as u16 + 2;
        let footer_height = shortcuts.len() as u16;
        let hint_height = area
            .height
            .saturating_sub(menu_height + 3 + footer_height)
            .clamp(1, 2);
        let available = area
            .height
            .saturating_sub(menu_height + 3 + hint_height + footer_height);
        let logo_height = logo::height(area.width, available);
        let [header, _, logo, _, menu, hint, _, _, footer] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Fill(1),
            Constraint::Length(logo_height),
            Constraint::Length(1),
            Constraint::Length(menu_height),
            Constraint::Length(hint_height),
            Constraint::Fill(1),
            Constraint::Length(1),
            Constraint::Length(footer_height),
        ])
        .areas(area);
        render_header(frame, header, self.mode_title());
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
        let items = ITEMS.iter().map(|label| ListItem::new(format!(" {label}")));
        let list = List::new(items)
            .block(panel("Operations"))
            .highlight_symbol(" › ")
            .highlight_style(Style::new().fg(ON_ACCENT).bg(ACCENT).bold());
        frame.render_stateful_widget(
            list,
            area,
            &mut ListState::default().with_selected(Some(self.index.min(ITEMS.len() - 1))),
        );
    }
}
