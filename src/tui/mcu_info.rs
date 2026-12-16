use super::*;
use crate::flash::mcu_info::{Reading, Report, display_value, field_label};
use ratatui::text::Text;

impl DetailPanel {
    fn from_report(report: &Report) -> Self {
        let mut rows = vec![DetailRow::Heading("Connection")];
        rows.extend(
            report
                .connection_fields()
                .map(|(label, value)| DetailRow::Field(label.into(), Text::raw(value.to_owned()))),
        );
        rows.push(DetailRow::Heading("Chip readings"));
        rows.extend(
            report
                .readings()
                .map(|(key, reading)| DetailRow::Field(field_label(key), reading_text(reading))),
        );
        let mut notices = report.notices().peekable();
        if notices.peek().is_some() {
            rows.push(DetailRow::Heading("Notes"));
            rows.extend(notices.map(|notice| {
                DetailRow::Message(Text::styled(
                    notice.to_owned(),
                    Style::new().fg(Color::Yellow),
                ))
            }));
        }
        Self {
            rows,
            footer: report.restart_hint(),
        }
    }
}

fn reading_text(reading: &Reading) -> Text<'static> {
    let secondary = Style::new().add_modifier(Modifier::DIM);
    match reading {
        Reading::Read { value, source } => {
            let mut text = Text::raw(display_value(value));
            let source = Span::styled(format!("  [{}]", source.replace('_', " ")), secondary);
            if let Some(line) = text.lines.last_mut() {
                line.spans.push(source);
            } else {
                text.lines.push(Line::from(source));
            }
            text
        }
        Reading::Unavailable { reason } => {
            let mut text = Text::raw(format!(" — {reason}"));
            for line in &mut text.lines {
                for span in &mut line.spans {
                    span.style = secondary;
                }
            }
            text.lines[0].spans.insert(
                0,
                Span::styled("Unavailable", Style::new().fg(Color::Yellow)),
            );
            text
        }
    }
}

fn due_rows(target: &Device) -> Option<Vec<DetailRow>> {
    let (mode, hint) = cli::due::details(target)?;
    let mut rows = vec![
        DetailRow::Heading("USB connection"),
        DetailRow::Field("Mode".into(), Text::raw(mode)),
        DetailRow::Field("Device".into(), Text::raw(target.id.clone())),
        DetailRow::Field("Product".into(), Text::raw(target.name.clone())),
    ];
    if let Some(port) = target.ports.first() {
        rows.push(DetailRow::Field(
            "Port".into(),
            Text::raw(port.display().to_string()),
        ));
    }
    rows.push(DetailRow::Message(Text::raw(hint)));
    rows.push(DetailRow::Heading("Programming Port · ATmega16U2"));
    rows.push(DetailRow::Message(Text::raw("Flash Bootloader installs the bundled bridge. DFU updates the application. Wired ISP also installs FFF Loader. Use Rename USB Device for FFF Bridge EEPROM settings.")));
    if !crate::usb_name::due_dfu(target) {
        rows.push(DetailRow::Heading("Native USB recovery"));
        rows.push(DetailRow::Message(Text::raw("Flash Firmware → B → Arduino Due (Native USB Port). ERASE deletes the current application. Release ERASE, then press RESET.")));
    }
    Some(rows)
}

impl App {
    pub(super) fn select_mcu_info_target(&mut self) {
        let Some(target) = &self.device else { return };
        self.board = self.detected_board(target);
        if let Some(rows) = due_rows(target) {
            self.set_screen(Screen::McuInfo);
            self.mcu_info_result = Some(Ok(DetailPanel { rows, footer: None }));
            return;
        }
        if self.settings.programmer.is_some()
            || (flash::mcu_info::transport(target, self.board).is_none()
                && !target.board_candidates.is_empty())
        {
            self.choose_profile(true);
        } else if target.boot_ready(Protocol::Avr109) && self.board.is_none() {
            self.choose_profile(false);
        } else {
            self.start_mcu_info();
        }
    }

    pub(super) fn can_read_due_mcu(&self) -> bool {
        self.device.as_ref().is_some_and(|d| {
            cli::due::guidance(d).is_some()
                && self.mcu_info_protocol().is_some()
                && !crate::usb_name::due_dfu(d)
        })
    }

    fn mcu_info_protocol(&self) -> Option<Protocol> {
        self.settings
            .protocol
            .or_else(|| flash::mcu_info::transport(self.device.as_ref()?, self.board))
    }

    pub(super) fn can_choose_mcu_serial(&self) -> bool {
        self.board.is_none()
            && self.device.as_ref().is_some_and(|target| {
                target.ports.len() == 1
                    && target.boot_protocol.is_none()
                    && target.board_candidates.is_empty()
            })
    }

    pub(super) fn can_choose_mcu_debug(&self) -> bool {
        self.device
            .as_ref()
            .is_some_and(|target| target.id.starts_with("probe:"))
    }

    pub(super) fn can_choose_mcu_profile(&self) -> bool {
        self.can_choose_mcu_debug() || self.can_choose_mcu_serial()
    }

    pub(super) fn start_mcu_info(&mut self) {
        let Some(target) = self.device.clone() else {
            return;
        };
        self.mcu_info_result = None;
        let Some(protocol) = self.mcu_info_protocol() else {
            self.set_screen(Screen::McuInfo);
            self.status = "Choose a ROM transport or a board profile for this connection.".into();
            let owners = crate::access::owners(&target);
            if !owners.is_empty() {
                let mut rows = vec![
                    DetailRow::Heading("Connection"),
                    DetailRow::Field("Device".into(), Text::raw(self.device_name(&target))),
                ];
                if let Ok(port) = target.serial_path() {
                    rows.push(DetailRow::Field(
                        "Serial port".into(),
                        Text::raw(port.display().to_string()),
                    ));
                }
                rows.push(DetailRow::Field(
                    "Owner Process".into(),
                    Text::from(
                        owners
                            .iter()
                            .map(|owner| Line::raw(owner.to_string()))
                            .collect::<Vec<_>>(),
                    ),
                ));
                self.mcu_info_result = Some(Ok(DetailPanel { rows, footer: None }));
            }
            return;
        };
        let board = self.board;
        let programmer = self.settings.programmer.clone();
        let operation = self.begin_operation();
        let sender = self.sender.clone();
        let cancel = self.cancel.clone();
        self.spawn_operation(
            operation,
            move || {
                flash::mcu_info::inspect(
                    target,
                    board,
                    Some(protocol),
                    programmer.as_deref(),
                    true,
                    &cancel,
                    |progress| {
                        let _ = sender.send(Message::Progress(operation, progress));
                    },
                )
            },
            Message::Inspected,
        );
    }

    pub(super) fn finish_mcu_info(&mut self, result: Result<Report>) {
        let cancelled = self.cancel.requested();
        self.finish_operation();
        self.set_screen(Screen::McuInfo);
        self.mcu_info_result = Some(match result {
            Ok(report) => {
                if let Some(processor) = report.observed_controller()
                    && let Some(target) = self.device.clone()
                {
                    self.inspected_processor = Some((target, processor.to_owned()));
                }
                Ok(DetailPanel::from_report(&report))
            }
            Err(_) if cancelled => Err(
                "MCU information read cancelled. The device may still be in its programming mode."
                    .into(),
            ),
            Err(error) => Err(format!("{error:#}")),
        });
        if let Some(mut rows) = self.device.as_ref().and_then(due_rows) {
            match self.mcu_info_result.take().unwrap() {
                Ok(mut panel) => {
                    panel.rows.append(&mut rows);
                    self.mcu_info_result = Some(Ok(panel));
                }
                Err(error) => {
                    rows.insert(0, DetailRow::Message(Text::raw(error)));
                    self.mcu_info_result = Some(Ok(DetailPanel { rows, footer: None }));
                }
            }
        }
    }

    pub(super) fn render_mcu_info(&self, frame: &mut Frame<'_>, area: Rect) {
        if let Some(result) = &self.mcu_info_result {
            let border = panel("MCU Info");
            let inner = border.inner(area);
            frame.render_widget(border, area);
            let max_scroll = match result {
                Ok(panel) => panel.render(frame, inner, self.index),
                Err(error) => {
                    let content = Paragraph::new(error.as_str())
                        .style(Style::new().fg(Color::Yellow))
                        .wrap(Wrap { trim: true });
                    let max_scroll = content
                        .line_count(inner.width)
                        .saturating_sub(usize::from(inner.height))
                        .min(usize::from(u16::MAX)) as u16;
                    frame.render_widget(
                        content.scroll((self.index.min(usize::from(max_scroll)) as u16, 0)),
                        inner,
                    );
                    max_scroll
                }
            };
            self.detail_max_scroll.set(max_scroll);
        } else if let Some(target) = &self.device {
            let mut text = format!("{}\n{}", self.device_name(target), target.id);
            if let Ok(port) = target.serial_path() {
                text.push_str(&format!("\nSerial port: {}", port.display()));
            }
            render_text(frame, area, "Choose MCU transport", &text);
        }
    }

    pub(super) fn mcu_info_shortcuts(&self) -> Vec<&'static str> {
        let mut keys = vec!["[ESC] Devices"];
        if self.mcu_info_result.is_some() {
            keys.push("[UP/DOWN] Scroll");
        }
        if self.can_read_due_mcu() {
            keys.push("[R] Read MCU (may reset)");
        }
        if self.can_choose_mcu_serial() {
            keys.extend(["[E] ESP ROM", "[S] STM32 ROM UART"]);
        }
        if self.can_choose_mcu_debug() {
            keys.push(if self.settings.protocol == Some(Protocol::Jtag) {
                "[J] Read via SWD"
            } else {
                "[J] Read via JTAG"
            });
        }
        if self.can_choose_mcu_profile() {
            keys.push("[B] Board profile");
        }
        keys
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{backend::TestBackend, buffer::Buffer};

    fn row(buffer: &Buffer, y: u16) -> String {
        (0..buffer.area.width)
            .map(|x| buffer[(x, y)].symbol())
            .collect()
    }

    #[test]
    fn busy_mcu_info_screen_shows_each_owner_process() -> Result<()> {
        let (sender, _) = mpsc::channel();
        let mut app = App::new(sender);
        app.purpose = Purpose::McuInfo;
        app.finish_mcu_info(Err(crate::access::PortBusy {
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
        }
        .into()));

        let mut terminal = Terminal::new(TestBackend::new(72, 10))?;
        terminal.draw(|frame| app.render_mcu_info(frame, frame.area()))?;
        let buffer = terminal.backend().buffer();
        assert!((0..10).any(|y| row(buffer, y).contains("Owner Process: python (PID 31)")));
        assert!((0..10).any(|y| row(buffer, y).contains("Owner Process: terminal (PID 42)")));
        Ok(())
    }

    #[test]
    fn values_share_a_column_and_sources_and_unavailable_fields_have_distinct_styles() -> Result<()>
    {
        let mut terminal = Terminal::new(TestBackend::new(72, 12))?;
        let panel = DetailPanel {
            rows: vec![
                DetailRow::Heading("Chip readings"),
                DetailRow::Field(
                    "Device ID".into(),
                    reading_text(&Reading::Read {
                        value: serde_json::json!("0x0431"),
                        source: "chip_register",
                    }),
                ),
                DetailRow::Field(
                    "Flash JEDEC ID".into(),
                    reading_text(&Reading::Unavailable {
                        reason: "The transport does not expose it".into(),
                    }),
                ),
            ],
            footer: Some("Reset the board to start the application."),
        };
        terminal.draw(|frame| {
            panel.render(frame, frame.area(), 0);
        })?;
        let buffer = terminal.backend().buffer();
        let x = row(buffer, 1).find("0x0431").unwrap();
        assert_eq!(row(buffer, 2).find("Unavailable"), Some(x));
        assert_eq!(buffer[(0, 1)].fg, Color::Cyan);
        assert_eq!(buffer[(x as u16, 2)].fg, Color::Yellow);
        let source = row(buffer, 1).find("[chip register]").unwrap();
        assert!(buffer[(source as u16, 1)].modifier.contains(Modifier::DIM));
        let hint = panel.footer.unwrap();
        let footer = row(buffer, 11);
        assert_eq!(footer.trim(), hint);
        let start = footer.find(hint).unwrap();
        assert!((2 * start + hint.len()).abs_diff(72) <= 1);
        Ok(())
    }

    #[test]
    fn wrapped_readings_scroll_independently_of_the_restart_hint() -> Result<()> {
        let (sender, _) = mpsc::channel();
        let mut app = App::new(sender);
        app.purpose = Purpose::McuInfo;
        app.set_screen(Screen::McuInfo);
        app.mcu_info_result = Some(Ok(DetailPanel {
            rows: (0..12)
                .map(|_| {
                    DetailRow::Field(
                        "Test reading".into(),
                        Text::raw("A long description that wraps within the column"),
                    )
                })
                .chain([DetailRow::Field(
                    "Final value".into(),
                    Text::raw("Last known reading"),
                )])
                .collect(),
            footer: Some("Reset the board to return to the application."),
        }));
        for width in [28, 72] {
            let mut terminal = Terminal::new(TestBackend::new(width, 15))?;
            app.index = 0;
            terminal.draw(|frame| app.render_mcu_info(frame, frame.area()))?;
            assert!(app.detail_max_scroll.get() > 0);
            let before = row(terminal.backend().buffer(), 13);
            assert!(before.contains("application."));
            app.key(KeyEvent::new(KeyCode::End, KeyModifiers::NONE));
            terminal.draw(|frame| app.render_mcu_info(frame, frame.area()))?;
            let buffer = terminal.backend().buffer();
            assert!((0..13).any(|y| row(buffer, y).contains("Last known reading")));
            assert_eq!(row(buffer, 13), before);
        }
        Ok(())
    }
}
