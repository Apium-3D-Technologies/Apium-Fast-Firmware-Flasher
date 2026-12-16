use super::*;

impl App {
    pub(super) fn can_scroll_details(&self) -> bool {
        matches!(
            self.screen,
            Screen::Review | Screen::Result | Screen::Diagnostics | Screen::EraseReview
        ) || (self.screen == Screen::McuInfo && self.mcu_info_result.is_some())
    }

    pub(super) fn scroll_details(&mut self, key: KeyCode) -> bool {
        let limit = usize::from(self.detail_max_scroll.get());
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

    pub(super) fn go_back(&mut self) {
        if self.path_input.take().is_some() {
            self.status = self.file_hint().into();
            return;
        }
        let screen = match self.screen {
            Screen::Plotter => {
                self.switch_serial_view(Screen::Monitor);
                return;
            }
            Screen::Help => {
                self.screen = self.return_to;
                self.detail_max_scroll.set(0);
                return;
            }
            Screen::Input => {
                self.edit = None;
                self.input = PathInput::default();
                if self.return_to == Screen::Review && self.purpose == Purpose::Flash {
                    self.show_review();
                    return;
                }
                self.return_to
            }
            Screen::Advanced => {
                self.show_review();
                return;
            }
            Screen::Profiles if self.profile_back != Screen::Devices => self.profile_back,
            Screen::Review if self.purpose == Purpose::Flash => {
                self.pending = self.pending.wrapping_add(1);
                self.prepared = None;
                Screen::Files
            }
            Screen::Review if self.purpose == Purpose::Rename => {
                self.edit = Some(Edit::UsbName);
                self.return_to = Screen::Devices;
                Screen::Input
            }
            Screen::Review if self.purpose == Purpose::Extract => {
                self.extract_output = None;
                Screen::Files
            }
            Screen::Review
            | Screen::EraseReview
            | Screen::Files
            | Screen::Ports
            | Screen::Profiles
            | Screen::Programmers
            | Screen::Diagnostics
            | Screen::McuInfo
            | Screen::Monitor
            | Screen::Identify => {
                self.monitor.take();
                self.round = None;
                self.device = None;
                self.settings.allow_klipper_takeover = false;
                if self.purpose == Purpose::McuInfo {
                    self.board = None;
                    self.settings.protocol = None;
                    self.settings.programmer = None;
                    self.mcu_info_result = None;
                }
                self.klipper_owns_target = false;
                Screen::Devices
            }
            _ => {
                self.open_home();
                return;
            }
        };
        self.set_screen(screen);
    }

    pub(super) fn spawn_operation<R: Send + 'static>(
        &self,
        id: u64,
        work: impl FnOnce() -> R + Send + 'static,
        finished: fn(u64, R) -> Message,
    ) {
        if self.is_showcase() {
            // The recorder supplies progress and completion messages in place of hardware workers.
            return;
        }
        let sender = self.sender.clone();
        let cancel = self.cancel.clone();
        let kill_process = self.kill_process;
        thread::spawn(move || {
            let prompts = sender.clone();
            let policy = crate::access::PortPolicy::Ask(Box::new(move |conflict| {
                if cancel.requested() {
                    return Ok(false);
                }
                if kill_process {
                    let _ = prompts.send(Message::Progress(
                        id,
                        Progress {
                            stage: flash::Stage::Connecting,
                            message: conflict.to_string(),
                            fraction: None,
                        },
                    ));
                    return Ok(true);
                }
                let (reply, answer) = mpsc::channel();
                if prompts
                    .send(Message::PortConsent(id, conflict.clone(), reply))
                    .is_err()
                {
                    return Ok(false);
                }
                Ok(answer.recv().unwrap_or(false) && !cancel.requested())
            }));
            let _guard = policy.install();
            let message = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)) {
                Ok(result) => finished(id, result),
                Err(_) => Message::OperationFailed(id),
            };
            let _ = sender.send(message);
        });
    }

    pub(super) fn operation_active(&self) -> bool {
        self.operation.is_some() || self.resetting || self.screen == Screen::Upload
    }

    pub(super) fn text_entry_active(&self) -> bool {
        self.path_input.is_some()
            || (self.list_search_available() && self.list_search.focused)
            || self.screen == Screen::Input
            || (self.screen == Screen::Monitor
                && !self.monitor_actions
                && self.monitor_baud_menu.is_none())
            || self
                .can_wizard
                .as_ref()
                .is_some_and(super::katapult::Wizard::text_entry)
    }

    pub(super) fn help_available(&self) -> bool {
        !self.operation_active()
            && !self.quit_confirmation
            && !self.text_entry_active()
            && self.screen != Screen::Help
    }

    pub(super) fn clear_workflow(&mut self) {
        self.can_wizard = None;
        self.pending = self.pending.wrapping_add(1);
        self.monitor.take();
        self.klipper_owns_target = false;
        self.monitor_resume = None;
        self.monitor_buffer = crate::monitor::Buffer::default();
        self.plotter = plotter::Plotter::default();
        self.monitor_input.clear();
        self.round = None;
        self.device = None;
        self.board = None;
        self.settings_board = None;
        self.profiles.clear();
        self.files.clear();
        self.source = None;
        self.segments.clear();
        self.prepared = None;
        self.offset = None;
        self.settings = Settings {
            wait: Some(Duration::from_secs(30)),
            ..Settings::default()
        };
        self.erase_mode = flash::EraseMode::Application;
        self.operation_succeeded = None;
        self.report = None;
        self.last_failure = None;
        self.mcu_info_result = None;
        self.detail_max_scroll.set(0);
        self.repeat_firmware = false;
        self.erase_report = None;
        self.extract_output = None;
        self.extract_report = None;
        self.progress = None;
        self.edit = None;
        self.input = PathInput::default();
        self.path_input = None;
        self.profile_back = Screen::Devices;
        self.return_to = Screen::Home;
        self.upload_started = None;
        self.upload_elapsed = None;
        self.upload_firmware.clear();
        self.upload_bytes = 0;
        self.quit_confirmation = false;
        self.quit_after_upload = false;
        self.cancel = Cancel::default();
    }

    pub(super) fn begin_operation(&mut self) -> u64 {
        self.pending = self.pending.wrapping_add(1);
        self.operation = Some(self.pending);
        self.round = None;
        self.prepared = None;
        self.operation_succeeded = None;
        self.report = None;
        self.last_failure = None;
        self.erase_report = None;
        self.extract_report = None;
        self.progress = None;
        self.quit_confirmation = false;
        self.quit_after_upload = false;
        self.cancel = Cancel::default();
        self.upload_started = Some(Instant::now());
        self.upload_elapsed = None;
        self.set_screen(Screen::Upload);
        self.pending
    }

    pub(super) fn finish_operation(&mut self) {
        self.operation = None;
        self.resetting = false;
        self.quit_confirmation = false;
        self.progress = None;
        self.upload_elapsed = self.upload_started.map(|started| started.elapsed());
        self.set_screen(Screen::Result);
    }

    pub(super) fn render_quit_confirmation(&self, frame: &mut Frame<'_>, area: Rect) {
        if self.waiting_for_reconnect() {
            self.render_detail_rows(
                frame,
                area,
                "Quit before verifying?",
                vec![DetailRow::Message(
                    "The USB changes are saved. You can verify them after reconnecting.".into(),
                )],
            );
            return;
        }
        let risk = match self.purpose {
            Purpose::Reset => "The reset request cannot be undone.",
            Purpose::McuInfo | Purpose::Extract => "The device may remain in its programming mode.",
            _ => "Firmware may be incomplete.",
        };
        self.render_detail_rows(
            frame,
            area,
            "Stop and quit?",
            vec![DetailRow::Message(ratatui::text::Text::raw(format!(
                "Warning: {risk}\nFFF waits for the current transfer before exiting."
            )))],
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::TestBackend;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn app() -> App {
        App::new(mpsc::channel().0)
    }

    #[test]
    fn rename_waits_for_reconnection_and_can_be_verified_later() -> Result<()> {
        let mut app = app();
        app.purpose = Purpose::Rename;
        let id = app.begin_operation();
        app.message(Message::Progress(
            id,
            flash::Progress {
                stage: flash::Stage::WaitingForReconnect,
                message: "Unplug the controller and reconnect it to the same USB port.".into(),
                fraction: None,
            },
        ));
        let mut terminal = Terminal::new(TestBackend::new(80, 24))?;
        terminal.draw(|frame| app.render(frame))?;
        let screen = terminal.backend().to_string();
        assert!(screen.contains("Unplug the controller"));
        assert!(screen.contains("[ESC] Verify later"));
        assert!(app.operation_active());
        app.key(key(KeyCode::Esc));
        assert!(app.cancel.requested());
        app.message(Message::RenameFinished(
            id,
            Err(crate::usb_name::PendingVerification {
                location: "usb:001:2".into(),
                backup: "original.bin".into(),
                expected: Default::default(),
            }
            .into()),
        ));
        assert!(app.screen == Screen::Result && app.rename_pending);
        assert_eq!(app.operation_succeeded, None);
        Ok(())
    }

    #[test]
    fn tui_monitor_uses_restore_identity_and_dtr_by_default() {
        let mut app = app();
        let options = app.monitor_start_options();
        assert_eq!(options.reconnect, crate::monitor::Reconnect::Device);
        assert!(options.dtr);
        assert!(options.detect_baud);
    }

    #[test]
    fn monitor_baud_menu_shows_auto_rates_and_custom_input() -> Result<()> {
        let mut app = app();
        app.screen = Screen::Monitor;
        app.key(KeyEvent::new(KeyCode::Char('b'), KeyModifiers::CONTROL));
        assert_eq!(app.monitor_baud_menu, Some(0));

        let mut terminal = Terminal::new(TestBackend::new(80, 30))?;
        terminal.draw(|frame| app.render(frame))?;
        let buffer = terminal.backend().buffer();
        let text = (0..30)
            .map(|y| (0..80).map(|x| buffer[(x, y)].symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("Auto [115200 baud]"));
        assert!(text.contains("Custom…"));

        app.key(key(KeyCode::End));
        let mut compact = Terminal::new(TestBackend::new(40, 15))?;
        compact.draw(|frame| app.render(frame))?;
        let buffer = compact.backend().buffer();
        let compact_text = (0..15)
            .map(|y| (0..40).map(|x| buffer[(x, y)].symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(compact_text.contains("Custom…"));
        app.key(key(KeyCode::Enter));
        assert!(app.screen == Screen::Input);
        assert!(matches!(app.edit, Some(Edit::MonitorBaud)));
        app.input = PathInput::at_end("123456".into());
        app.key(key(KeyCode::Enter));
        assert!(app.screen == Screen::Monitor);
        assert_eq!(app.monitor_options.baud, 123456);
        assert!(!app.monitor_options.detect_baud);

        app.monitor_options.detect_baud = false;
        app.monitor_options.baud = 38400;
        app.key(key(KeyCode::Down));
        app.key(key(KeyCode::Char('b')));
        assert_eq!(app.monitor_baud_menu, Some(4));
        app.key(key(KeyCode::Esc));
        assert_eq!(app.monitor_baud_menu, None);
        assert!(app.screen == Screen::Monitor);
        Ok(())
    }

    #[test]
    fn monitor_shortcuts_leave_the_serial_draft_intact() {
        let mut app = app();
        app.screen = Screen::Monitor;
        for letter in "bxlf".chars() {
            app.key(key(KeyCode::Char(letter)));
        }
        assert_eq!(app.monitor_input, "bxlf");
        assert!(!app.monitor_options.hex);

        app.key(key(KeyCode::Down));
        assert!(app.shortcuts().contains(&"[X] Text/Hex"));
        app.key(key(KeyCode::Char('x')));
        assert!(app.monitor_options.hex);
        assert!(!app.monitor_actions);
        app.key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::CONTROL));
        assert!(!app.monitor_options.hex);

        app.key(key(KeyCode::Down));
        app.key(key(KeyCode::Esc));
        assert!(app.screen == Screen::Monitor);
        assert!(!app.monitor_actions);
        app.key(key(KeyCode::Down));
        app.key(key(KeyCode::Char('l')));
        assert!(app.screen == Screen::Input);
        assert!(matches!(app.edit, Some(Edit::MonitorLog)));
        app.key(key(KeyCode::Esc));
        assert!(app.screen == Screen::Monitor);
        assert_eq!(app.monitor_input, "bxlf");
    }

    #[test]
    fn monitor_menus_allow_help_and_quit_without_treating_altgr_as_control() {
        let mut app = app();
        app.set_screen(Screen::Monitor);
        let quit = KeyEvent::new(KeyCode::Char('q'), KeyModifiers::CONTROL);
        let altgr = KeyModifiers::CONTROL | KeyModifiers::ALT;
        assert!(!app.key(KeyEvent::new(KeyCode::Char('q'), altgr)));
        assert_eq!(app.monitor_input, "q");
        app.key(key(KeyCode::Char('?')));
        assert!(app.screen == Screen::Monitor);
        assert_eq!(app.monitor_input, "q?");

        app.key(key(KeyCode::Down));
        app.key(key(KeyCode::Char('b')));
        app.key(key(KeyCode::Down));
        let baud = app.monitor_baud_menu;
        app.key(key(KeyCode::Char('?')));
        assert!(app.screen == Screen::Help);
        app.key(key(KeyCode::Esc));
        assert!(app.screen == Screen::Monitor);
        assert_eq!(app.monitor_baud_menu, baud);
        assert!(app.key(quit));
    }

    #[test]
    fn modified_keys_do_not_trigger_menu_shortcuts_or_confirm_operations() {
        let mut app = app();
        for code in [KeyCode::Char('e'), KeyCode::Char('f'), KeyCode::Enter] {
            assert!(!app.key(KeyEvent::new(code, KeyModifiers::CONTROL)));
            assert!(app.screen == Screen::Home);
        }
        assert!(!app.key(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::ALT)));
        app.begin_operation();
        app.key(key(KeyCode::Char('q')));
        assert!(app.quit_confirmation);
        app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::ALT));
        assert!(app.quit_confirmation && !app.cancel.requested());
        app.key(key(KeyCode::Esc));
        assert!(!app.quit_confirmation && !app.cancel.requested());
    }

    #[test]
    fn escaping_profiles_returns_to_the_menu_that_opened_them() -> Result<()> {
        let mut app = app();
        let board = boards::get("pico")?;
        app.board = Some(board);
        app.set_screen(Screen::Advanced);
        app.key(key(KeyCode::Char('p')));
        assert!(app.screen == Screen::Profiles);
        app.key(key(KeyCode::Char('?')));
        app.key(key(KeyCode::Esc));
        assert!(app.screen == Screen::Profiles);
        app.key(key(KeyCode::Esc));
        assert!(app.screen == Screen::Advanced);
        assert_eq!(app.board.unwrap().id, board.id);

        app.purpose = Purpose::McuInfo;
        app.board = None;
        app.device = Some(Device {
            ports: vec!["serial".into()],
            ..Device::default()
        });
        app.settings.protocol = Some(Protocol::Stm32Uart);
        app.set_screen(Screen::McuInfo);
        app.key(key(KeyCode::Char('b')));
        assert!(app.screen == Screen::Profiles);
        app.key(key(KeyCode::Esc));
        assert!(app.screen == Screen::McuInfo);
        assert_eq!(app.settings.protocol, Some(Protocol::Stm32Uart));
        Ok(())
    }

    fn failure() -> flash::Failure {
        flash::Failure {
            remedy: None,
            kind: flash::FailureKind::Cancelled,
            message: "Operation stopped".into(),
            last_stage: None,
            flash_may_have_changed: true,
            evidence: Box::default(),
        }
    }

    #[test]
    fn escape_goes_back_without_losing_a_valid_firmware_selection() {
        let mut app = app();
        app.home_index = 2;
        app.screen = Screen::Review;
        app.source = Some(Source::File {
            path: "unused.bin".into(),
            offset: None,
        });
        let previous_generation = app.pending;
        assert!(!app.key(key(KeyCode::Esc)));
        assert!(app.screen == Screen::Files);
        assert!(app.source.is_some() && app.pending != previous_generation);
        assert!(!app.key(key(KeyCode::Esc)));
        assert!(app.screen == Screen::Devices);
        assert!(app.source.is_some());
        assert!(!app.key(key(KeyCode::Esc)));
        assert!(app.screen == Screen::Home);
        assert_eq!(app.index, 2);
        assert!(app.source.is_none());
    }

    #[test]
    fn active_operations_ignore_escape_and_quit_requires_explicit_consent() {
        for purpose in [
            Purpose::Flash,
            Purpose::Erase,
            Purpose::Bootloader,
            Purpose::Reset,
        ] {
            let mut app = app();
            app.purpose = purpose;
            let operation = app.begin_operation();
            for code in [
                KeyCode::Esc,
                KeyCode::Char('?'),
                KeyCode::Enter,
                KeyCode::Char('f'),
            ] {
                assert!(!app.key(key(code)));
                assert!(app.screen == Screen::Upload && app.operation == Some(operation));
                assert!(!app.cancel.requested());
            }
            assert!(app.shortcuts().is_empty() && !app.help_available());
            assert!(!app.key(key(KeyCode::Char('q'))));
            assert!(app.quit_confirmation && !app.cancel.requested());
            app.key(key(KeyCode::Esc));
            assert!(!app.quit_confirmation && !app.cancel.requested());
            app.key(key(KeyCode::Char('q')));
            app.key(key(KeyCode::Char('y')));
            assert!(app.quit_confirmation && !app.cancel.requested());
            let mut repeat = key(KeyCode::Enter);
            repeat.kind = KeyEventKind::Repeat;
            app.key(repeat);
            assert!(!app.cancel.requested());
            app.key(key(KeyCode::Enter));
            assert!(app.quit_after_upload && app.cancel.requested() && app.operation_active());
            app.message(match purpose {
                Purpose::Flash => Message::Finished(operation, Err(failure())),
                Purpose::Erase => Message::EraseFinished(operation, Err(failure())),
                Purpose::Bootloader => Message::BootFinished(operation, Err(anyhow!("Stopped"))),
                Purpose::Reset => Message::ResetFinished(operation, Err(anyhow!("Stopped"))),
                _ => unreachable!(),
            });
            assert!(
                !app.operation_active() && app.quit_after_upload && app.screen == Screen::Result
            );
        }
    }

    #[test]
    fn late_background_messages_cannot_reopen_or_replace_another_workflow() {
        let mut app = app();
        let old = app.begin_operation();
        app.message(Message::Finished(old, Err(failure())));
        app.key(key(KeyCode::Esc));
        app.message(Message::Finished(old, Err(failure())));
        app.message(Message::Prepared(old, Err(anyhow!("Stale preparation"))));
        assert!(app.screen == Screen::Home && app.status.is_empty());
        let current = app.begin_operation();
        app.message(Message::EraseFinished(old, Err(failure())));
        app.message(Message::Progress(
            old,
            Progress {
                stage: flash::Stage::Writing,
                message: "Stale".into(),
                fraction: None,
            },
        ));
        assert!(
            app.operation == Some(current)
                && app.screen == Screen::Upload
                && app.progress.is_none()
        );
    }

    #[test]
    fn a_failed_worker_releases_navigation_and_closes_its_quit_prompt() -> Result<()> {
        let (sender, receiver) = mpsc::channel();
        let mut app = App::new(sender);
        let operation = app.begin_operation();
        app.spawn_operation(
            operation,
            || panic!("simulated worker failure"),
            Message::ResetFinished,
        );
        app.key(key(KeyCode::Char('q')));
        app.message(receiver.recv_timeout(Duration::from_secs(5))?);
        assert!(!app.operation_active() && !app.quit_confirmation);
        assert!(app.screen == Screen::Result && app.operation_succeeded == Some(false));
        assert!(app.status.contains("Device state is unknown"));
        app.key(key(KeyCode::Esc));
        assert!(app.screen == Screen::Home);
        Ok(())
    }

    #[test]
    fn q_is_text_in_editors_and_repeated_enter_never_starts_an_operation() {
        for screen in [Screen::Input, Screen::Monitor, Screen::Files] {
            let mut app = app();
            app.screen = screen;
            if screen == Screen::Files {
                app.path_input = Some(PathInput::new(String::new()));
            }
            assert_eq!(app.quit_shortcut(), "[CTRL+Q] Quit");
            assert!(!app.help_available());
            assert!(!app.key(key(KeyCode::Char('Q'))));
            let text = match screen {
                Screen::Input => &app.input.value,
                Screen::Monitor => &app.monitor_input,
                _ => &app.path_input.as_ref().unwrap().value,
            };
            assert_eq!(text, "Q");
            assert!(app.key(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::CONTROL)));
        }
        let mut app = app();
        app.screen = Screen::Review;
        let mut repeat = key(KeyCode::Enter);
        repeat.kind = KeyEventKind::Repeat;
        app.key(repeat);
        assert!(!app.operation_active());
    }

    #[test]
    fn due_can_be_prepared_after_erase_even_when_the_profile_did_not_change() -> Result<()> {
        let (sender, receiver) = mpsc::channel();
        let mut app = App::new(sender);
        let board = boards::get("arduino-due-programming")?;
        app.device = Some(Device {
            ports: vec!["unused-port".into()],
            board_candidates: vec![board.id.clone()],
            ..Device::default()
        });
        app.purpose = Purpose::Erase;
        app.select_board(board);
        assert!(!app.settings.confirmed_erase);
        app.purpose = Purpose::Flash;
        app.select_board(board);
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("blink.bin");
        fs::write(
            &path,
            [
                0x2008_8000u32.to_le_bytes(),
                0x0008_0009u32.to_le_bytes(),
                [0x42; 4],
            ]
            .concat(),
        )?;
        app.source = Some(Source::File { path, offset: None });
        app.show_review();
        app.message(receiver.recv_timeout(Duration::from_secs(5))?);
        assert!(app.prepared.is_some(), "{}", app.status);
        assert_eq!(app.enter_hint(), Some(ENTER_CONFIRM));
        assert!(!app.operation_active());
        app.key(key(KeyCode::Esc));
        assert!(app.screen == Screen::Files && app.prepared.is_none());
        Ok(())
    }

    #[test]
    fn erase_and_quit_have_one_centered_gold_confirmation_inside_the_panel() -> Result<()> {
        for (width, height) in [(120, 30), (40, 24), (40, 15)] {
            let mut app = app();
            app.purpose = Purpose::Erase;
            app.board = Some(boards::get("arduino-due-programming")?);
            app.screen = Screen::EraseReview;
            let mut terminal = Terminal::new(TestBackend::new(width, height))?;
            for confirm in [false, true] {
                app.quit_confirmation = confirm;
                terminal.draw(|frame| app.render(frame))?;
                let buffer = terminal.backend().buffer();
                let lines = (0..height)
                    .map(|y| {
                        (0..width)
                            .map(|x| buffer[(x, y)].symbol())
                            .collect::<String>()
                    })
                    .collect::<Vec<_>>();
                let border = lines
                    .iter()
                    .rposition(|line| line.starts_with('╰'))
                    .unwrap();
                let hint = &lines[border - 1];
                let start = hint[..hint.find(ENTER_CONFIRM).unwrap()].chars().count();
                assert!((2 * start + ENTER_CONFIRM.len()).abs_diff(width.into()) <= 1);
                assert_eq!(buffer[(start as u16, border as u16 - 1)].fg, ACTION_KEY);
                assert_eq!(lines.join("\n").matches("[ENTER]").count(), 1);
                assert!(!lines.join("\n").contains("[E] Confirm"));
            }
        }
        Ok(())
    }

    #[test]
    fn quit_warning_remains_visible_when_an_active_terminal_becomes_too_small() -> Result<()> {
        for (width, height) in [(30, 10), (22, 8)] {
            let mut app = app();
            app.begin_operation();
            app.key(key(KeyCode::Char('q')));
            let mut terminal = Terminal::new(TestBackend::new(width, height))?;
            terminal.draw(|frame| app.render(frame))?;
            let buffer = terminal.backend().buffer();
            let text = (0..height)
                .map(|y| {
                    (0..width)
                        .map(|x| buffer[(x, y)].symbol())
                        .collect::<String>()
                })
                .collect::<Vec<_>>()
                .join("\n");
            assert!(
                text.contains("Warning")
                    && text.contains("Stop and quit?")
                    && text.contains("[ENTER]")
                    && text.contains("[ESC] Continue")
            );
            assert!(!app.cancel.requested());
        }
        Ok(())
    }

    #[test]
    fn input_and_result_show_a_single_gold_continue_hint_inside_the_box() -> Result<()> {
        let mut app = app();
        app.purpose = Purpose::Reset;
        let mut terminal = Terminal::new(TestBackend::new(60, 20))?;
        app.start_input(Edit::Baud, "115200".into());
        for screen in [Screen::Input, Screen::Result] {
            app.set_screen(screen);
            terminal.draw(|frame| app.render(frame))?;
            let buffer = terminal.backend().buffer();
            let lines: Vec<String> = (0..20)
                .map(|y| (0..60).map(|x| buffer[(x, y)].symbol()).collect())
                .collect();
            let border = lines.iter().position(|line| line.starts_with('╰')).unwrap();
            let hint = &lines[border - 1];
            let column = hint[..hint.find(ENTER_CONTINUE).unwrap()].chars().count();
            assert_eq!(buffer[(column as u16, border as u16 - 1)].fg, ACTION_KEY);
            assert_eq!(lines.join("\n").matches("[ENTER]").count(), 1);
        }
        Ok(())
    }
}
