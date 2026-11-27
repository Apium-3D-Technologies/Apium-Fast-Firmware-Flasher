use super::*;

impl App {
    pub(super) fn select_mcu_info_target(&mut self) {
        let Some(target) = &self.device else { return };
        self.board = self.detected_board(target);
        if self.settings.programmer.is_some()
            || (flash::mcu_info::transport(target, self.board).is_none()
                && !target.board_candidates.is_empty())
        {
            self.choose_profile(true);
        } else if target.boot_ready(Protocol::Avr109) && self.board.is_none() {
            self.choose_profile(false);
        } else {
            self.show_mcu_info_review();
        }
    }

    fn mcu_info_protocol(&self) -> Option<Protocol> {
        self.settings
            .protocol
            .or_else(|| flash::mcu_info::transport(self.device.as_ref()?, self.board))
    }

    pub(super) fn show_mcu_info_review(&mut self) {
        self.mcu_info_result = None;
        self.set_screen(Screen::McuInfo);
        self.status = if self.mcu_info_protocol().is_some() {
            "Press [ENTER] to read the selected MCU."
        } else {
            "Choose a ROM transport or a board profile for this connection."
        }
        .into();
    }

    pub(super) fn can_read_mcu_info(&self) -> bool {
        self.device.is_some()
            && self.mcu_info_result.is_none()
            && self.mcu_info_protocol().is_some()
    }

    pub(super) fn can_choose_mcu_serial(&self) -> bool {
        self.mcu_info_result.is_none()
            && self.board.is_none()
            && self.device.as_ref().is_some_and(|target| {
                target.ports.len() == 1
                    && target.boot_protocol.is_none()
                    && target.board_candidates.is_empty()
            })
    }

    pub(super) fn can_choose_mcu_debug(&self) -> bool {
        self.mcu_info_result.is_none()
            && self
                .device
                .as_ref()
                .is_some_and(|target| target.id.starts_with("probe:"))
    }

    pub(super) fn can_choose_mcu_profile(&self) -> bool {
        self.can_choose_mcu_debug() || self.can_choose_mcu_serial()
    }

    pub(super) fn read_mcu_info(&mut self) {
        let Some(target) = self.device.clone() else {
            return;
        };
        let board = self.board;
        let protocol = self.mcu_info_protocol();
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
                    protocol,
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

    pub(super) fn finish_mcu_info(&mut self, result: Result<flash::mcu_info::Report>) {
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
                report.text()
            }
            Err(_) if cancelled => {
                "MCU information read cancelled. The device may still be in its programming mode."
                    .into()
            }
            Err(error) => format!("{error:#}"),
        });
    }

    pub(super) fn scroll_mcu_info(&mut self, key: KeyCode) -> bool {
        let limit = usize::from(self.mcu_info_max_scroll.get());
        let index = self.index.min(limit);
        self.index = match key {
            KeyCode::Up => index.saturating_sub(1),
            KeyCode::Down => (index + 1).min(limit),
            KeyCode::PageUp => index.saturating_sub(8),
            KeyCode::PageDown => (index + 8).min(limit),
            KeyCode::Home => 0,
            KeyCode::End => limit,
            _ => return false,
        };
        true
    }

    pub(super) fn render_mcu_info(&self, frame: &mut Frame<'_>, area: Rect) {
        if let Some(result) = &self.mcu_info_result {
            let border = panel("MCU Info");
            let inner = border.inner(area);
            let content = Paragraph::new(result.as_str()).wrap(Wrap { trim: true });
            let max_scroll = content
                .line_count(inner.width)
                .saturating_sub(usize::from(inner.height))
                .min(usize::from(u16::MAX)) as u16;
            self.mcu_info_max_scroll.set(max_scroll);
            frame.render_widget(border, area);
            frame.render_widget(
                content.scroll((self.index.min(usize::from(max_scroll)) as u16, 0)),
                inner,
            );
        } else if let Some(target) = &self.device {
            let mut text = format!("{}\n{}", self.device_name(target), target.id);
            if let Ok(port) = target.serial_path() {
                text.push_str(&format!("\nSerial port: {}", port.display()));
            }
            if let Some(board) = self.board {
                text.push_str(&format!("\nSelected profile: {}", board.name));
            }
            if let Some(protocol) = self.mcu_info_protocol() {
                text.push_str(&format!("\nTransport: {}", protocol.name()));
                if protocol == Protocol::SamBa {
                    text.push_str("\n\nThis read requires an active SAM-BA connection.");
                }
                if protocol != Protocol::Stm32Dfu {
                    text.push_str("\n\nThe read may interrupt the application or leave the board in its bootloader.");
                }
            }
            render_text(frame, area, "Review MCU read", &text);
        }
    }

    pub(super) fn mcu_info_shortcuts(&self) -> Vec<&'static str> {
        let mut keys = vec!["[ESC] Devices"];
        if self.mcu_info_result.is_some() {
            keys.push("[UP/DOWN] Scroll");
            return keys;
        }
        if self.can_choose_mcu_serial() {
            keys.extend(["[E] ESP ROM", "[S] STM32 ROM UART"]);
        }
        if self.can_choose_mcu_debug() {
            keys.push("[J] SWD/JTAG");
        }
        if self.can_choose_mcu_profile() {
            keys.push("[B] Board profile");
        }
        if self.can_read_mcu_info() {
            keys.push("[ENTER] Read MCU");
        }
        keys
    }
}
