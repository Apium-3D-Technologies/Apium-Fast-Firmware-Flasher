use super::*;

const FRAME_HEIGHT: u16 = 3; // Header and one blank row on each side of the content.
pub(super) const MIN_HEIGHT: u16 = FRAME_HEIGHT + 3 + 1; // One bordered menu item and a footer.

pub(super) const RENAME_USB_DEVICE: &str = "Rename USB Device";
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
    RENAME_USB_DEVICE,
    "MCU Info",
    "Settings",
];

pub(super) const COMPACT_ITEMS: &[&str] = &[
    "Flash", "Reset", "Erase", "Extract", "Monitor", "BLoader", "Rename", "Info", "Settings",
];

fn item_enabled(index: usize) -> bool {
    index < ITEMS.len() && !matches!(index, BOOTLOADER | SETTINGS)
}

pub(super) fn visible_items() -> impl DoubleEndedIterator<Item = usize> {
    (0..ITEMS.len()).filter(|&index| item_enabled(index))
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
            KeyCode::Up => visible_items().rev().find(|&index| index < self.index),
            KeyCode::Down => visible_items().find(|&index| index > self.index),
            KeyCode::Home => visible_items().next(),
            KeyCode::End => visible_items().next_back(),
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
            let identity = crate::usb_name::Identity::inspect(&device);
            let product = crate::usb_name::Field::Product;
            self.rename_field = if identity.writable.contains(&product) {
                product
            } else {
                identity.writable.first().copied().unwrap_or(product)
            };
            let name = identity
                .values
                .field(self.rename_field)
                .unwrap_or_default()
                .to_owned();
            self.rename_edits = Default::default();
            self.rename_pending = false;
            self.rename_identity = Some(identity);
            self.board = self.detected_board(&device);
            self.device = Some(device);
            self.start_input(Edit::UsbName, name);
        }
    }

    pub(super) fn editable_usb_field(&self) -> bool {
        self.rename_identity
            .as_ref()
            .is_some_and(|id| id.writable.contains(&self.rename_field))
    }

    pub(super) fn save_usb_input(&mut self) {
        if let Some(identity) = &self.rename_identity
            && identity.writable.contains(&self.rename_field)
        {
            let before = identity.values.field(self.rename_field).unwrap_or_default();
            let edited = (self.input.value != before).then(|| self.input.value.clone());
            self.rename_edits.set(self.rename_field, edited);
        }
    }

    pub(super) fn next_usb_field(&mut self) {
        use crate::usb_name::FIELDS;
        self.save_usb_input();
        let Some(identity) = &self.rename_identity else {
            return;
        };
        let index = FIELDS.iter().position(|f| *f == self.rename_field).unwrap();
        for step in 1..=FIELDS.len() {
            let field = FIELDS[(index + step) % FIELDS.len()];
            if identity.writable.contains(&field) {
                self.rename_field = field;
                let value = self
                    .rename_edits
                    .field(field)
                    .or(identity.values.field(field))
                    .unwrap_or_default();
                self.input = PathInput::at_end(value.into());
                break;
            }
        }
    }

    pub(super) fn render_usb_editor(&self, frame: &mut Frame<'_>, area: Rect) {
        let Some(identity) = &self.rename_identity else {
            return;
        };
        let block = panel("USB descriptors");
        let inner = block.inner(area);
        frame.render_widget(block, area);
        let mut lines = Vec::new();
        if let Some(d) = &self.device {
            lines.push(Line::from(format!(
                "{}   {:04x}:{:04x}",
                d.id,
                d.vid.unwrap_or(0),
                d.pid.unwrap_or(0)
            )));
        }
        let mut cursor = None;
        for field in crate::usb_name::FIELDS {
            let editable = identity.writable.contains(&field);
            let active = editable && self.rename_field == field;
            let label = format!(
                "{} {}{}: ",
                if active { "›" } else { " " },
                field.label(),
                if editable { "" } else { " (read-only)" }
            );
            let (value, style) = if active {
                let offset = label.chars().count() as u16;
                let (visible, pos) = self.input.visible(inner.width.saturating_sub(offset));
                cursor = Some((
                    inner.x.saturating_add(offset + pos),
                    inner.y + lines.len() as u16,
                ));
                (
                    visible,
                    if self.input.selected {
                        Style::new().reversed()
                    } else {
                        Style::new().fg(ACCENT)
                    },
                )
            } else {
                (
                    self.rename_edits
                        .field(field)
                        .or(identity.values.field(field))
                        .unwrap_or("(unavailable)"),
                    Style::new(),
                )
            };
            lines.push(Line::from(vec![
                Span::raw(label),
                Span::styled(value, style),
            ]));
        }
        let [fields, details] =
            Layout::vertical([Constraint::Length(lines.len() as u16), Constraint::Fill(1)])
                .areas(inner);
        frame.render_widget(Paragraph::new(lines), fields);
        frame.render_widget(
            Paragraph::new(identity.reason.as_str()).wrap(Wrap { trim: false }),
            details,
        );
        if let Some((x, y)) = cursor
            && x < inner.right()
            && y < inner.bottom()
        {
            frame.set_cursor_position((x, y));
        }
    }

    pub(super) fn start_device_rename(&mut self) {
        let (Some(target), Some(identity)) = (self.device.clone(), self.rename_identity.clone())
        else {
            return;
        };
        let edits = self.rename_edits.clone();
        let operation = self.begin_operation();
        let cancel = self.cancel.clone();
        let sender = self.sender.clone();
        self.spawn_operation(
            operation,
            move || {
                identity.apply(&target, &edits, &cancel, None, |progress| {
                    let _ = sender.send(Message::Progress(operation, progress));
                })
            },
            Message::RenameFinished,
        );
    }

    pub(super) fn render_home_screen(&self, frame: &mut Frame<'_>, area: Rect) {
        let mut shortcuts = shortcut_lines(
            &self.shortcuts(),
            area.width,
            self.quit_shortcut(),
            self.help_available(),
        );
        let full_menu_height = visible_items().count() as u16 + 2;
        if shortcuts.len() > 1
            && area.height < FRAME_HEIGHT + full_menu_height + shortcuts.len() as u16
        {
            shortcuts = shortcut_lines(&["↑↓ [ENTER]"], area.width, "[Q]", false);
        }
        let footer_height = shortcuts.len() as u16;
        let content_height = area.height.saturating_sub(FRAME_HEIGHT + footer_height);
        let menu_height = full_menu_height.min(content_height);
        let free_height = content_height - menu_height;
        let status = self.status_text();
        let hint_height = if status.is_empty() {
            0
        } else {
            free_height.saturating_sub(1).min(2)
        };
        let hint_gap = u16::from(hint_height > 0);
        // An odd-width column gives the logo and the box the same center cell.
        let menu_width = area.width.saturating_sub(3).min(43);
        let column_width = menu_width.saturating_sub(u16::from(menu_width.is_multiple_of(2)));
        let column_x = area.x + (area.width - column_width) / 2;
        let logo_height = logo::height(
            column_width,
            free_height.saturating_sub(hint_height + hint_gap + 1),
        );
        let logo_gap = u16::from(logo_height > 0);
        let [header, _, _, logo, _, menu, _, hint, _, _, footer] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Fill(1),
            Constraint::Length(logo_height),
            Constraint::Length(logo_gap),
            Constraint::Length(menu_height),
            Constraint::Length(1),
            Constraint::Length(hint_height),
            Constraint::Fill(1),
            Constraint::Length(hint_gap),
            Constraint::Length(footer_height),
        ])
        .areas(area);
        render_header(frame, header, None);
        logo::render(
            frame,
            Rect::new(column_x, logo.y, column_width, logo.height),
            self.logo_corners,
        );
        self.render_home_menu(
            frame,
            Rect::new(column_x, menu.y, column_width, menu.height),
        );
        frame.render_widget(
            Paragraph::new(status)
                .alignment(Alignment::Center)
                .wrap(Wrap { trim: true })
                .style(Style::new().fg(MUTED)),
            hint,
        );
        frame.render_widget(shortcut_bar(shortcuts), footer);
    }

    pub(super) fn render_home_menu(&self, frame: &mut Frame<'_>, area: Rect) {
        // Leave room for the panel border and selection marker.
        let compact = area.width < 36;
        let labels = if compact { COMPACT_ITEMS } else { ITEMS };
        let items = visible_items().map(|index| ListItem::new(format!(" {}", labels[index])));
        let selected = visible_items().position(|index| index == self.index);
        let list = List::new(items)
            .block(panel("Operations"))
            .highlight_symbol(" › ")
            .highlight_style(Style::new().fg(ON_ACCENT).bg(ACCENT).bold());
        self.viewport.render_list(frame, area, list, selected);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::TestBackend;

    #[test]
    fn home_logo_uses_linux_console_fallback_and_honors_overrides() -> Result<()> {
        let mut app = App::new(mpsc::channel().0);
        app.status.clear();
        for (term, preference, top, second) in [
            (
                "linux",
                "",
                "┌─────┐ ┌─────┐ ┌─────┐",
                "│ ┌───┘ └───┐ │ │ ┌───┘",
            ),
            (
                "linux-16color",
                "",
                "┌─────┐ ┌─────┐ ┌─────┐",
                "│ ┌───┘ └───┐ │ │ ┌───┘",
            ),
            (
                "xterm-256color",
                "",
                "╭─────╮ ╭─────╮ ╭─────╮",
                "│ ╭───╯ ╰───╮ │ │ ╭───╯",
            ),
            (
                "xterm-256color",
                "square",
                "┌─────┐ ┌─────┐ ┌─────┐",
                "│ ┌───┘ └───┐ │ │ ┌───┘",
            ),
            (
                "linux",
                "rounded",
                "╭─────╮ ╭─────╮ ╭─────╮",
                "│ ╭───╯ ╰───╮ │ │ ╭───╯",
            ),
        ] {
            app.logo_corners = logo::Corners::for_terminal(term, preference);
            let mut terminal = Terminal::new(TestBackend::new(80, 25))?;
            terminal.draw(|frame| app.render(frame))?;
            let buffer = terminal.backend().buffer();
            let row = |y| (0..80).map(|x| buffer[(x, y)].symbol()).collect::<String>();
            let logo_y = (1..25)
                .find(|&y| !row(y).trim().is_empty())
                .expect("logo above the operations box");
            assert_eq!(row(logo_y).trim(), top, "{term} {preference}");
            assert_eq!(row(logo_y + 1).trim(), second, "{term} {preference}");
        }
        Ok(())
    }

    #[test]
    fn short_home_keeps_blank_rows_and_prioritizes_operations_over_the_logo() -> Result<()> {
        let (sender, _) = mpsc::channel();
        let mut app = App::new(sender);
        app.status.clear();
        for (width, height, logo_height, menu_items) in [
            (80, 19, 5, 7),
            (80, 16, 1, 7),
            (80, 15, 1, 7),
            (80, 14, 0, 7),
            (40, 15, 0, 7),
            (18, 13, 0, 7),
            (18, 12, 0, 6),
            (18, MIN_HEIGHT, 0, 1),
        ] {
            let mut terminal = Terminal::new(TestBackend::new(width, height))?;
            terminal.draw(|frame| app.render(frame))?;
            let buffer = terminal.backend().buffer();
            let row = |y| {
                (0..width)
                    .map(|x| buffer[(x, y)].symbol())
                    .collect::<String>()
            };
            let menu_top = (1..height)
                .find(|&y| row(y).contains("Operations"))
                .unwrap();
            let menu_bottom = (menu_top + 1..height)
                .find(|&y| row(y).contains('╰'))
                .unwrap();
            let footer = (1..height)
                .find(|&y| buffer[(0, y)].bg == BAR_BACKGROUND)
                .unwrap();
            assert_eq!(menu_bottom - menu_top - 1, menu_items, "{width}×{height}");
            for y in [1, menu_top - 1, menu_bottom + 1, footer - 1] {
                assert!(row(y).trim().is_empty(), "row {y} in {width}×{height}");
            }
            let logo: Vec<_> = (1..menu_top)
                .map(row)
                .filter(|line| !line.trim().is_empty())
                .collect();
            assert_eq!(logo.len(), logo_height, "{width}×{height}");
            if logo_height == 1 {
                assert_eq!(logo[0].trim(), DISPLAY_NAME);
            }
        }
        Ok(())
    }

    #[test]
    fn shortest_home_scrolls_each_selected_operation_into_view() -> Result<()> {
        let (sender, _) = mpsc::channel();
        let mut app = App::new(sender);
        let width = 18;
        let mut terminal = Terminal::new(TestBackend::new(width, MIN_HEIGHT))?;
        for index in visible_items() {
            terminal.draw(|frame| app.render(frame))?;
            let buffer = terminal.backend().buffer();
            let selected: String = (0..width).map(|x| buffer[(x, 3)].symbol()).collect();
            assert!(selected.contains('›') && selected.contains(COMPACT_ITEMS[index]));
            let footer: String = (0..width)
                .map(|x| buffer[(x, MIN_HEIGHT - 1)].symbol())
                .collect();
            assert!(footer.contains("↑↓ [ENTER]") && footer.contains("[Q]"));
            app.key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        }
        app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(app.screen == Screen::Devices);
        assert!(app.purpose == Purpose::McuInfo);
        Ok(())
    }

    #[test]
    fn both_logo_variants_share_the_center_of_the_operations_box() -> Result<()> {
        let (sender, _) = mpsc::channel();
        let app = App::new(sender);
        for width in [18, 19, 25, 26, 27, 28, 40, 41, 120, 121] {
            let mut terminal = Terminal::new(TestBackend::new(width, 25))?;
            terminal.draw(|frame| app.render_home_screen(frame, frame.area()))?;
            let buffer = terminal.backend().buffer();
            let row = |y| {
                (0..width)
                    .map(|x| buffer[(x, y)].symbol())
                    .collect::<String>()
            };
            let menu_y = (1..25)
                .find(|&y| row(y).contains("Operations"))
                .expect("operations box");
            let logo_y = (1..menu_y)
                .find(|&y| !row(y).trim().is_empty())
                .expect("logo above the operations box");
            let logo_left = (0..width)
                .find(|&x| buffer[(x, logo_y)].symbol() != " ")
                .unwrap();
            let logo_right = (0..width)
                .rfind(|&x| buffer[(x, logo_y)].symbol() != " ")
                .unwrap();
            let menu_left = (0..width)
                .find(|&x| buffer[(x, menu_y)].symbol() == "╭")
                .unwrap();
            let menu_right = (0..width)
                .find(|&x| buffer[(x, menu_y)].symbol() == "╮")
                .unwrap();
            assert_eq!(
                logo_left + logo_right,
                menu_left + menu_right,
                "width {width}"
            );
            assert!(logo_left >= menu_left && logo_right <= menu_right);
            assert_eq!(row(logo_y).trim() == DISPLAY_NAME, width < 26);
        }
        Ok(())
    }
}
