use super::bridge::Route;
use super::*;
use crate::flash::{Stage, Verification};
use ratatui::{
    text::Text,
    widgets::{Cell, Gauge, Row, Table, TableState},
};

const SUCCESS: Color = Color::Green;
const WARNING: Color = Color::Yellow;

impl App {
    fn render_details(
        &self,
        frame: &mut Frame<'_>,
        area: Rect,
        title: &str,
        values: Vec<(&str, String)>,
    ) {
        self.render_detail_rows(
            frame,
            area,
            title,
            values.into_iter().map(detail_field).collect(),
        );
    }

    pub(super) fn render_detail_rows(
        &self,
        frame: &mut Frame<'_>,
        area: Rect,
        title: &str,
        rows: Vec<DetailRow>,
    ) {
        let border = panel(title);
        let body = border.inner(area);
        frame.render_widget(border, area);
        let body = self.render_enter_hint(frame, body);
        let scrollable = !self.quit_confirmation && self.can_scroll_details();
        let index = if scrollable { self.index } else { 0 };
        let max_scroll = DetailPanel { rows, footer: None }.render(frame, body, index);
        if scrollable {
            self.detail_max_scroll.set(max_scroll);
        }
    }

    fn interleaved_upload(&self) -> bool {
        self.purpose == Purpose::Flash
            && self.settings.protocol.is_some_and(|protocol| {
                flash::progress::interleaved(
                    protocol,
                    self.board.map_or("", |board| board.mcu.as_str()),
                )
            })
    }

    fn progress_phase(&self) -> (&'static str, usize) {
        let Some(progress) = &self.progress else {
            return stage_name(Stage::Connecting);
        };
        // Some transports erase, program and verify each sector before the next.
        // Keep the gauge and the highlighted step on the same overall phase.
        if self.interleaved_upload() {
            match progress.stage {
                Stage::Erasing | Stage::Writing | Stage::Verifying => return ("Flashing", 1),
                Stage::Restarting | Stage::WaitingForReconnect => {
                    return (stage_name(progress.stage).0, 2);
                }
                _ => {}
            }
        }
        stage_name(progress.stage)
    }

    fn render_progress_bar(&self, frame: &mut Frame<'_>, area: Rect) -> Rect {
        let fraction = self
            .progress
            .as_ref()
            .and_then(|progress| progress.fraction)
            .filter(|fraction| fraction.is_finite())
            .map(|fraction| fraction.clamp(0.0, 1.0));
        if fraction.is_none()
            && !matches!(
                self.purpose,
                Purpose::Flash | Purpose::Erase | Purpose::Extract
            )
        {
            return area;
        }
        let [body, gauge] = Layout::vertical([
            Constraint::Min(1),
            Constraint::Length(if area.height >= 6 { 3 } else { 1 }),
        ])
        .areas(area);
        let phase = self.progress_phase().0;
        let (label, style) = match fraction {
            Some(fraction) => (
                format!("{phase}  {:.0}%", fraction * 100.0),
                Style::new().fg(ACCENT),
            ),
            None => {
                let tick = self
                    .upload_started
                    .map_or(0, |started| (started.elapsed().as_millis() / 160) as usize);
                let spinner = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧"][tick % 8];
                (
                    format!("{spinner}  {phase}"),
                    Style::new().fg(Color::White).bg(Color::DarkGray),
                )
            }
        };
        let mut widget = Gauge::default()
            .ratio(fraction.unwrap_or_default())
            .label(label)
            .gauge_style(style);
        if gauge.height >= 3 {
            widget = widget.block(panel("Progress"));
        }
        frame.render_widget(widget, gauge);
        body
    }

    pub(super) fn render_erase(&self, frame: &mut Frame<'_>, area: Rect) {
        let area = if self.screen == Screen::Upload {
            self.render_progress_bar(frame, area)
        } else {
            area
        };
        let mut rows = Vec::new();
        if self.screen == Screen::EraseReview {
            rows.push(("Before erase", "Isolate any connected loads".into()));
            if self.settings.allow_inactive_firmware {
                rows.push(("Strategy", "Deactivation firmware stays installed".into()));
            }
        }
        rows.extend(self.target_details());
        let title = match self.screen {
            Screen::EraseReview => {
                match self.erase_plan(false).and_then(|plan| plan.check()) {
                    Ok(check) => {
                        rows.push((
                            "Range",
                            check
                                .ranges
                                .iter()
                                .map(|r| format!("0x{:08x}..0x{:08x}", r.start, r.end))
                                .collect::<Vec<_>>()
                                .join(", "),
                        ));
                        rows.push(("Bootloader", check.bootloader));
                        if matches!(
                            check.protocol,
                            Protocol::AvrProgrammer | Protocol::Jtag2Updi
                        ) {
                            rows.push(("EEPROM", "May be erased by existing fuses".into()));
                            rows.push(("Lock bits", "May be cleared by chip erase".into()));
                        }
                        if check.protocol == Protocol::Esp {
                            rows.push(("Capacity", "Confirmed on connection".into()));
                        }
                    }
                    Err(error) => rows.push(("Status", error.to_string())),
                }
                "Review erase"
            }
            Screen::Result => {
                if let Some(report) = &self.erase_report {
                    rows.push(("Readback", format!("{:?}", report.verification)));
                    rows.push(("Verified", byte_count(report.evidence.bytes_verified)));
                    rows.push(("Bootloader", report.bootloader.clone()));
                    rows.push(("Boot state", report.boot_state.replace('_', " ")));
                } else {
                    rows.push(("Status", "Erase failed".into()));
                }
                "Erase result"
            }
            _ => {
                rows.push((
                    "Elapsed",
                    elapsed(self.upload_started.map(|start| start.elapsed())),
                ));
                "Erasing"
            }
        };
        if self.screen != Screen::EraseReview {
            self.render_details(frame, area, title, rows);
            return;
        }
        let mut controls = vec![DetailRow::Heading("Erase scope")];
        for (mode, key, caption) in [
            (flash::EraseMode::Application, "[A]", "Application only"),
            (flash::EraseMode::Full, "[F]", "Full flash"),
        ] {
            let selected = self.erase_mode == mode;
            let label = Line::from(vec![
                Span::styled(
                    if selected { "● " } else { "○ " },
                    Style::new().fg(if selected { Color::Cyan } else { MUTED }),
                ),
                Span::styled(
                    key,
                    Style::new().fg(if selected { Color::Cyan } else { MUTED }),
                ),
                Span::styled(
                    format!(" {caption}"),
                    if selected {
                        Style::new().bold()
                    } else {
                        Style::new()
                    },
                ),
            ]);
            controls.push(DetailRow::Message(Text::from(label)));
        }
        controls.push(DetailRow::Heading("Target and effect"));
        controls.extend(rows.into_iter().map(detail_field));
        self.render_detail_rows(frame, area, title, controls);
    }

    pub(super) fn workflow_navigation(&self, width: u16) -> Option<Line<'static>> {
        let screen = self.context_screen();
        if matches!(screen, Screen::Home | Screen::Settings) {
            return None;
        }
        let purpose = if matches!(screen, Screen::Monitor | Screen::Plotter) {
            Purpose::Monitor
        } else {
            self.purpose
        };
        let (steps, current): (&[&'static str], usize) = match purpose {
            Purpose::Flash | Purpose::Extract => (
                if purpose == Purpose::Extract {
                    &["Board", "Destination", "Review", "Extract", "Result"]
                } else {
                    &["Board", "Firmware", "Review", "Flash", "Result"]
                },
                match screen {
                    Screen::Files => 1,
                    Screen::Review | Screen::Advanced => 2,
                    Screen::Upload => 3,
                    Screen::Result => 4,
                    _ => 0,
                },
            ),
            Purpose::Bootloader
                if matches!(screen, Screen::Review | Screen::Upload)
                    && self.bridge_route().is_some_and(Route::needs_setup) =>
            {
                (&["Board", "Prepare", "Review", "Install", "Result"], 1)
            }
            Purpose::Erase | Purpose::Reset | Purpose::Bootloader => {
                let steps = match purpose {
                    Purpose::Erase => &["Board", "Scope", "Erase", "Result"],
                    Purpose::Reset => &["Board", "Review", "Reset", "Result"],
                    _ => &["Board", "Review", "Install", "Result"],
                };
                (
                    steps,
                    match screen {
                        Screen::Review | Screen::EraseReview => 1,
                        Screen::Upload => 2,
                        Screen::Result => 3,
                        _ => 0,
                    },
                )
            }
            Purpose::Rename => (
                &["Board", "Name", "Review", "Update", "Result"],
                match screen {
                    _ if self.screen == Screen::Input
                        && matches!(self.edit, Some(Edit::UsbName)) =>
                    {
                        1
                    }
                    Screen::Review => 2,
                    Screen::Upload => 3,
                    Screen::Result => 4,
                    _ => 0,
                },
            ),
            Purpose::Monitor => (
                if screen == Screen::Plotter {
                    &["Board", "Connect", "Plotter"]
                } else {
                    &["Board", "Connect", "Monitor"]
                },
                match screen {
                    Screen::Review => 1,
                    Screen::Monitor | Screen::Plotter => 2,
                    _ => 0,
                },
            ),
            Purpose::McuInfo => (
                &["Board", "Read", "Result"],
                match screen {
                    Screen::Upload => 1,
                    Screen::McuInfo if self.mcu_info_result.is_some() => 2,
                    _ => 0,
                },
            ),
        };
        let outcome = if screen == Screen::Result {
            self.operation_succeeded
        } else if screen == Screen::McuInfo {
            self.mcu_info_result.as_ref().map(Result::is_ok)
        } else {
            None
        };
        let gaps = steps.len().saturating_sub(1);
        let width = usize::from(width);
        let compact = steps.iter().map(|step| step.len()).sum::<usize>() + 3 * gaps > width;
        let labels = steps.iter().copied().map(|name| match (compact, name) {
            (true, "Firmware") => "Image",
            (true, "Destination") => "Save to",
            _ => name,
        });
        let separator = if labels.clone().map(str::len).sum::<usize>() + 3 * gaps <= width {
            " › "
        } else {
            "›"
        };
        let mut spans = Vec::with_capacity(steps.len() * 2);
        for (index, name) in labels.enumerate() {
            if index > 0 {
                spans.push(Span::styled(separator, Style::new().fg(MUTED)));
            }
            let style = if index == current {
                let color = match outcome {
                    Some(true) => SUCCESS,
                    Some(false) => Color::LightRed,
                    None => Color::Cyan,
                };
                Style::new()
                    .fg(color)
                    .bold()
                    .add_modifier(Modifier::UNDERLINED)
            } else if index < current {
                let color = if outcome == Some(false) && index + 1 == current {
                    Color::LightRed
                } else {
                    SUCCESS
                };
                Style::new().fg(color)
            } else {
                Style::new().fg(MUTED)
            };
            spans.push(Span::styled(name, style));
        }
        Some(Line::from(spans))
    }

    pub(super) fn render_devices(&self, frame: &mut Frame<'_>, area: Rect) {
        let devices = self.visible_devices();
        if devices.is_empty() {
            frame.render_widget(panel("Boards"), area);
            return;
        }
        let wide = area.width >= 100;
        let has_serial_ids = devices.iter().any(|device| !device.serial_by_id.is_empty());
        let selected = devices.get(self.index).copied();
        let connection = |device: &Device| {
            let port = board_connection(device);
            if self.purpose == Purpose::Bootloader {
                if let Some(route) = Route::for_device(device) {
                    return format!("{port} · {}", route.label());
                }
            } else if wide && let Err(reason) = self.device_availability(device) {
                return format!("{port} · {reason}");
            }
            port
        };
        let compact_connection = if wide { None } else { selected.map(connection) };
        let [list, detail] = if wide {
            Layout::horizontal([Constraint::Fill(1), Constraint::Length(35)]).areas(area)
        } else {
            let connection_height = compact_connection.as_ref().map_or(1, |connection| {
                Paragraph::new(connection.as_str())
                    .wrap(Wrap { trim: true })
                    .line_count(area.width)
                    .max(1)
                    .min(usize::from(area.height.saturating_sub(3))) as u16
            });
            Layout::vertical([Constraint::Min(3), Constraint::Length(connection_height)])
                .areas(area)
        };
        let rows = devices
            .iter()
            .map(|device| {
                let name = if self.purpose == Purpose::Rename {
                    device.name.clone()
                } else {
                    self.device_name(device)
                };
                let processor = self
                    .device_processor(device)
                    .map_or("Unknown", |(mcu, _)| mcu);
                if wide {
                    vec![name, processor.into(), connection(device)]
                } else {
                    vec![name, processor.into()]
                }
            })
            .collect();
        let headers = if wide {
            vec!["Board", "Processor", "Connection"]
        } else {
            vec!["Board", "Processor"]
        };
        let widths = if wide {
            vec![
                Constraint::Fill(if has_serial_ids { 1 } else { 2 }),
                Constraint::Length(13),
                Constraint::Fill(1),
            ]
        } else {
            vec![Constraint::Fill(3), Constraint::Fill(2)]
        };
        self.device_table(
            frame,
            list,
            &format!("Boards · {}", devices.len()),
            &headers,
            rows,
            widths,
            devices
                .iter()
                .map(|d| self.device_availability(d).is_err())
                .collect(),
        );
        if !wide && let Some(connection) = compact_connection {
            frame.render_widget(
                Paragraph::new(connection)
                    .wrap(Wrap { trim: true })
                    .style(Style::new().fg(MUTED)),
                detail,
            );
        }
        if wide && let Some(device) = selected {
            let mut rows = vec![
                (
                    if self.purpose == Purpose::Bootloader {
                        "Next step"
                    } else {
                        "Availability"
                    },
                    self.device_availability(device).map_or_else(
                        |reason| reason,
                        |()| {
                            if self.purpose == Purpose::Bootloader {
                                Route::for_device(device)
                                    .map_or("Unavailable", Route::label)
                                    .into()
                            } else {
                                "Available".into()
                            }
                        },
                    ),
                ),
                ("Board", self.device_name(device)),
                (
                    "Processor",
                    self.device_processor(device).map_or_else(
                        || "Unknown".into(),
                        |(mcu, source)| format!("{mcu} · {source}"),
                    ),
                ),
                (
                    "USB",
                    match (device.vid, device.pid) {
                        (Some(vid), Some(pid)) => format!("{vid:04x}:{pid:04x}"),
                        _ => "—".into(),
                    },
                ),
                (
                    "Serial",
                    device.serial.clone().unwrap_or_else(|| "—".into()),
                ),
                (
                    "Mode",
                    if device.boot_protocol.is_some() {
                        "Bootloader"
                    } else {
                        "Connected"
                    }
                    .into(),
                ),
            ];
            if let Some(serial_id) = serial_by_id_label(device) {
                rows.insert(1, ("Serial by ID", serial_id));
            }
            self.render_details(frame, detail, "Connection", rows);
        }
    }

    pub(super) fn render_identify(&self, frame: &mut Frame<'_>, area: Rect) {
        self.render_details(
            frame,
            area,
            "Confirm board",
            vec![
                (
                    "Board",
                    self.device
                        .as_ref()
                        .map_or_else(|| "—".into(), |device| self.device_name(device)),
                ),
                (
                    "Connection",
                    self.device.as_ref().map_or_else(|| "—".into(), endpoint),
                ),
            ],
        );
    }

    pub(super) fn render_profiles(&self, frame: &mut Frame<'_>, area: Rect) {
        let narrow = area.width < 65;
        self.selection_table(
            frame,
            area,
            if self.purpose == Purpose::Bootloader {
                "FFF Bridge firmware"
            } else {
                "Board profiles"
            },
            if narrow {
                &["Board", "Transport"]
            } else {
                &["Board", "Processor", "Transport"]
            },
            self.list_search
                .items(&self.profiles)
                .map(|board| {
                    let protocol = self.profile_protocol(board);
                    if self.purpose == Purpose::Bootloader {
                        let link = if self.bridge_wired() { "ISP" } else { "DFU" };
                        let name = crate::usb_name::fff::MODELS
                            .iter()
                            .find(|m| m.board == board.id)
                            .map_or(board.name.as_str(), |m| m.name);
                        return if narrow {
                            vec![name.into(), link.into()]
                        } else {
                            vec![name.into(), "ATmega16U2".into(), link.into()]
                        };
                    }
                    let name = self.operation_board_name(board, protocol);
                    let name = match board.id.as_str() {
                        "pico" | "pico-w" if area.width < 80 => name
                            .trim_start_matches("Raspberry Pi ")
                            .replace(" (RP2040)", ""),
                        "pico-2" if area.width < 104 => "Pico 2 (no WiFi)".into(),
                        "pico-2-w" if area.width < 104 => "Pico 2 W (WiFi)".into(),
                        _ => name.to_owned(),
                    };
                    if narrow {
                        vec![name, protocol.name().into()]
                    } else {
                        vec![name, board.mcu.clone(), protocol.name().into()]
                    }
                })
                .collect(),
            if narrow {
                vec![Constraint::Fill(1), Constraint::Length(10)]
            } else {
                vec![
                    Constraint::Fill(3),
                    Constraint::Fill(1),
                    Constraint::Length(11),
                ]
            },
        );
    }

    pub(super) fn render_files(&self, frame: &mut Frame<'_>, area: Rect, title: &str) {
        let rows = self
            .list_search
            .items(&self.files)
            .map(|entry| {
                let name = if self.directory.is_none() {
                    clean_path_label(&entry.path.to_string_lossy())
                } else if self.purpose == Purpose::Extract
                    && self.directory.as_ref() == Some(&entry.path)
                {
                    ".".into()
                } else {
                    file_label(&entry.path)
                };
                if entry.directory {
                    vec![
                        format!("{name}{MAIN_SEPARATOR}"),
                        "Folder".into(),
                        String::new(),
                    ]
                } else {
                    let format = entry
                        .path
                        .extension()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .to_ascii_uppercase();
                    let size = entry.size.map_or_else(
                        || "—".into(),
                        |bytes| {
                            if bytes >= 1024 {
                                format!("{:.1} KiB", bytes as f64 / 1024.0)
                            } else {
                                format!("{bytes} B")
                            }
                        },
                    );
                    vec![name, format, size]
                }
            })
            .collect();
        self.selection_table(
            frame,
            area,
            title,
            &["Name", "Type", "Size"],
            rows,
            vec![
                Constraint::Fill(1),
                Constraint::Length(6),
                Constraint::Length(12),
            ],
        );
    }

    pub(super) fn advanced_options(&self) -> Vec<(KeyCode, &'static str, String)> {
        let mut options = vec![(KeyCode::Enter, "Review upload", String::new())];
        if self.can_edit_offset() {
            options.push((
                KeyCode::Char('o'),
                "Flash address",
                self.offset
                    .map_or_else(|| "Automatic".into(), |offset| format!("0x{offset:08x}")),
            ));
        }
        if self.can_edit_baud() {
            options.push((
                KeyCode::Char('b'),
                "Baud rate",
                self.settings
                    .baud
                    .map_or_else(|| "Automatic".into(), |baud| baud.to_string()),
            ));
        }
        if self.can_toggle_erase() {
            options.push((
                KeyCode::Char('c'),
                "Erase mode",
                if self.settings.erase == Erase::Chip {
                    "Full chip"
                } else {
                    "Pages or sectors"
                }
                .into(),
            ));
        }
        if self.flash_transport_options().len() > 1 {
            options.push((
                KeyCode::Char('t'),
                "Transport",
                self.settings
                    .protocol
                    .or_else(|| self.board.map(|board| board.protocol))
                    .map_or("Automatic", Protocol::name)
                    .into(),
            ));
        }
        if self.can_use_uf2() {
            options.push((
                KeyCode::Char('u'),
                "UF2 drive upload",
                if !self.explicit_transport {
                    "Automatic"
                } else if self.settings.allow_unverified {
                    "Unverified UF2"
                } else {
                    "Direct Picoboot"
                }
                .into(),
            ));
        }
        options.push((
            KeyCode::Char('p'),
            "Board profile",
            self.board
                .map_or_else(|| "Not selected".into(), |board| board.id.clone()),
        ));
        options
    }

    pub(super) fn render_advanced(&self, frame: &mut Frame<'_>, area: Rect) {
        let rows = self
            .advanced_options()
            .into_iter()
            .map(|(key, label, value)| {
                let shortcut = match key {
                    KeyCode::Char(key) => format!("[{}]", key.to_ascii_uppercase()),
                    _ => String::new(),
                };
                vec![label.into(), value, shortcut]
            })
            .collect();
        self.selection_table(
            frame,
            area,
            "Advanced settings",
            &["Setting", "Value", "Key"],
            rows,
            vec![
                Constraint::Min(14),
                Constraint::Fill(1),
                Constraint::Length(3),
            ],
        );
    }

    fn operation_board_name<'a>(&self, board: &'a Board, protocol: Protocol) -> &'a str {
        if self.purpose == Purpose::Bootloader && board.id == "arduino-due-programming" {
            "Arduino Due"
        } else if self.purpose == Purpose::Extract
            && board.mcu == "sam3x8e"
            && protocol == Protocol::Swd
        {
            "Arduino Due (SWD)"
        } else {
            &board.name
        }
    }

    fn target_details(&self) -> Vec<(&'static str, String)> {
        if self.purpose == Purpose::Rename
            && let Some(device) = &self.device
        {
            return vec![
                ("Device", device.name.clone()),
                ("USB port", device.id.clone()),
                ("Connection", endpoint(device)),
            ];
        }
        let mut rows = vec![
            (
                "Board",
                self.board.map_or_else(
                    || "Not selected".into(),
                    |board| {
                        self.operation_board_name(
                            board,
                            self.settings.protocol.unwrap_or(board.protocol),
                        )
                        .into()
                    },
                ),
            ),
            (
                "Connection",
                self.device
                    .as_ref()
                    .map_or_else(|| "Waiting for bootloader".into(), endpoint),
            ),
        ];
        if self.purpose == Purpose::Bootloader {
            rows.push(("Target", "ATmega16U2 USB bridge".into()));
            if let Some(route) = self.bridge_route().filter(|route| !route.needs_setup()) {
                rows.push(("Connection mode", route.label().into()));
            }
            return rows;
        }
        if let Some(board) = self.board {
            rows.push(("Processor", board.mcu.clone()));
            rows.push((
                "Protocol",
                self.settings
                    .protocol
                    .unwrap_or(board.protocol)
                    .name()
                    .into(),
            ));
        }
        rows
    }

    pub(super) fn render_review(&self, frame: &mut Frame<'_>, area: Rect) {
        if self.purpose == Purpose::Extract {
            let mut rows = Vec::new();
            if let Some(path) = &self.extract_output {
                rows.push(("Save to", clean_path_label(&path.to_string_lossy())));
            }
            rows.extend(self.target_details());
            if let Some(board) = self.board {
                rows.push(("Start address", format!("0x{:08x}", board.flash_start)));
            }
            if self.settings.protocol == Some(Protocol::SamBa) {
                rows.push(("SAM-BA", "Requires an already active bootloader. For a running Due, select an external SWD probe.".into()));
            } else {
                rows.push(("Reset or halt", "Depending on the connection".into()));
            }
            self.render_details(frame, area, "Review extraction", rows);
            return;
        }
        if self.purpose == Purpose::Rename {
            let mut rows = self.target_details();
            if let Some(identity) = &self.rename_identity
                && let Ok(next) = identity.validate(&self.rename_edits)
            {
                rows.extend(identity.review(&next));
            }
            self.render_details(frame, area, "Review USB name", rows);
            return;
        }
        if matches!(self.purpose, Purpose::Monitor | Purpose::Reset) {
            let mut rows = self.target_details();
            if self.purpose == Purpose::Monitor {
                rows.push(("Klipper", "Free the port or approve USB disconnect".into()));
            } else {
                rows.push(("Before reset", "Isolate any connected loads".into()));
            }
            self.render_details(
                frame,
                area,
                if self.purpose == Purpose::Reset {
                    "Review reset"
                } else {
                    "Review serial connection"
                },
                rows,
            );
            return;
        }
        if self.purpose == Purpose::Bootloader {
            let mut rows = self.target_details();
            match self.bridge_route() {
                Some(Route::Native) => {
                    rows.push((
                        "Adapter",
                        "Full installation needs a level-shifted ISP link from the Due SPI header and D10 to the 16U2 ICSP header.".into(),
                    ));
                    let next = if self.native_touch() {
                        "Start SAM-BA to prepare the Due as an ISP programmer. The sketch stops. No flash is erased in this step."
                    } else {
                        "Enter SAM-BA on this Native USB port, then check the connection. Using ERASE deletes the sketch."
                    };
                    rows.push(("Next", next.into()));
                    self.render_details(frame, area, "Prepare Due Native USB", rows);
                    return;
                }
                Some(Route::Programming) => {
                    rows.push((
                        "Why",
                        "The stock Programming Port can flash the SAM3X. It cannot start DFU on its own ATmega16U2.".into(),
                    ));
                    rows.push((
                        "1. Connect",
                        "Move this cable to Native USB on the same board. Keep the computer end in the same socket.".into(),
                    ));
                    rows.push((
                        "2. Prepare",
                        "Check the connection. Installing FFF Loader requires a level-shifted ISP adapter between the Due SPI header, D10 and 16U2 ICSP.".into(),
                    ));
                    rows.push((
                        "Alternative",
                        "If the 16U2 is already in DFU, select that endpoint to update only the bridge application.".into(),
                    ));
                    self.render_details(frame, area, "Prepare Due Programming Port", rows);
                    return;
                }
                Some(Route::ManualDfu) => {
                    rows.push((
                        "Next",
                        "Enter DFU on the ATmega16U2 by briefly connecting RESET to GND on the USB interface ICSP header. Keep the USB cable connected.".into(),
                    ));
                    rows.push((
                        "Scope",
                        "DFU updates the bridge application only. Replacing the loader requires wired ISP.".into(),
                    ));
                    self.render_details(frame, area, "Prepare ATmega16U2 DFU", rows);
                    return;
                }
                None => {
                    self.render_details(frame, area, "No supported connection", rows);
                    return;
                }
                Some(Route::Dfu | Route::Running | Route::Wired) => {}
            }
            if self.bridge_wired() {
                rows.push(("Install", "FFF Bridge + FFF Loader · 16 KiB".into()));
                rows.push((
                        "Warning",
                        "Full 16U2 erase. Confirm level-shifted SPI and D10 to 16U2 RESET. Never connect 5 V directly to the Due.".into(),
                    ));
                rows.push((
                    "Exit",
                    "To resume a preserved sketch, use Reset Controller on the Native SAM-BA port."
                        .into(),
                ));
            } else {
                rows.push(("Install", "FFF Bridge application · 12 KiB".into()));
                rows.push((
                    "Bootloader",
                    "Existing loader retained. Replacing it requires wired ISP.".into(),
                ));
            }
            rows.push((
                "Checks",
                "Verify board image, save backup and verify written flash".into(),
            ));
            self.render_details(frame, area, "Review · experimental 16U2 installation", rows);
            return;
        }
        let mut rows = Vec::new();
        if self.settings.erase == Erase::Chip {
            rows.push(("Erase", "FULL CHIP".into()));
            if self.settings.protocol == Some(Protocol::AvrProgrammer) {
                rows.push(("EEPROM", "May be erased by existing fuse settings".into()));
            }
        }
        if let Some(plan) = &self.prepared
            && !plan.protocol.verifies_upload()
        {
            rows.push(("Verification", "No flash readback".into()));
            if plan.protocol == Protocol::Uf2 && plan.board.supports(Protocol::Picoboot) {
                rows.push((
                    "Erase",
                    "Unwritten pages in affected 4 KiB sectors will be lost".into(),
                ));
            }
        }
        rows.push((
            "Board",
            self.board
                .map_or_else(|| "Not selected".into(), |board| board.name.clone()),
        ));
        rows.push((
            "Connection",
            self.device
                .as_ref()
                .map_or_else(|| "Waiting for bootloader".into(), endpoint),
        ));
        if let Some(source) = &self.source {
            rows.push((
                "Firmware",
                match source {
                    Source::File { path, .. } => file_label(path),
                    Source::Backup(backup) => file_label(&backup.path),
                    Source::Segments(segments) => format!("{} image segments", segments.len()),
                },
            ));
        }
        if let Some(plan) = &self.prepared {
            rows.push(("Protocol", plan.protocol.name().into()));
            if plan.protocol == Protocol::Bossac {
                rows.push((
                    "Erase",
                    format!(
                        "Entire application (0x{:x}..0x{:x})",
                        plan.board.flash_start, plan.board.flash_end
                    ),
                ));
            } else if self.settings.erase != Erase::Chip && plan.protocol.verifies_upload() {
                let sectors = plan.upload_erase_sectors().map_or(0, |v| v.len());
                rows.push(("Erase", format!("{sectors} units · preserve other bytes")));
            }
            if plan.protocol.verifies_upload() {
                rows.push(("Verification", "Check target and written flash".into()));
            }
            if let Some(hash) = &plan.firmware.source_sha256 {
                rows.push(("SHA-256", format!("{}…", &hash[..16])));
            }
            rows.push((
                "Payload",
                byte_count(
                    plan.firmware
                        .segments
                        .iter()
                        .map(|segment| segment.data.len() as u64)
                        .sum(),
                ),
            ));
            let segments = &plan.firmware.segments;
            for segment in segments.iter().take(8) {
                let file = match &self.source {
                    Some(Source::Segments(paths)) => paths
                        .iter()
                        .find(|(address, _)| *address == segment.address)
                        .map(|(_, path)| format!(" · {}", file_label(path)))
                        .unwrap_or_default(),
                    _ => String::new(),
                };
                rows.push((
                    "Write",
                    format!(
                        "0x{:08x} · {} bytes{file}",
                        segment.address,
                        segment.data.len()
                    ),
                ));
            }
            if segments.len() > 8 {
                rows.push((
                    "More ranges",
                    format!(
                        "{} more. See fff flash --dry-run for all ranges.",
                        segments.len() - 8
                    ),
                ));
            }
        }
        if area.height >= 12
            && let Some(board) = self.board
        {
            rows.push(("Processor", board.mcu.clone()));
        }
        self.render_details(frame, area, "Review upload", rows);
    }

    pub(super) fn render_upload(&self, frame: &mut Frame<'_>, area: Rect) {
        if self.waiting_for_reconnect() {
            let mut rows = vec![DetailRow::Message(self.status.clone().into())];
            rows.extend(self.target_details().into_iter().map(detail_field));
            self.render_detail_rows(
                frame,
                area,
                "USB changes saved — reconnect controller",
                rows,
            );
            return;
        }
        let area = self.render_progress_bar(frame, area);
        if self.purpose == Purpose::Extract {
            self.render_details(frame, area, "Extracting firmware", self.target_details());
            return;
        }
        if self.purpose == Purpose::McuInfo {
            let mut rows = self.target_details();
            let action = self
                .progress
                .as_ref()
                .map_or("Connecting", |progress| progress.message.as_str());
            rows.push(("Phase", action.into()));
            self.render_details(frame, area, "Reading MCU info", rows);
            return;
        }
        if self.purpose == Purpose::Rename {
            let mut rows = self.target_details();
            if let Some(progress) = &self.progress {
                rows.insert(0, ("Phase", progress.message.clone()));
            }
            self.render_details(frame, area, "Updating USB name", rows);
            return;
        }
        if self.purpose == Purpose::Reset {
            let mut rows = self.target_details();
            rows.push(("Phase", "Resetting controller".into()));
            rows.push((
                "Elapsed",
                elapsed(self.upload_started.map(|started| started.elapsed())),
            ));
            self.render_details(frame, area, "Resetting board", rows);
            return;
        }
        if self.purpose == Purpose::Bootloader {
            let mut rows = self.target_details();
            if self.bridge_route().is_some_and(Route::needs_setup) {
                rows.push(("Action", self.status.clone()));
                self.render_details(frame, area, "Preparing connection", rows);
                return;
            }
            rows.push((
                "Action",
                self.progress
                    .as_ref()
                    .map_or("Backing up and verifying bridge", |p| stage_name(p.stage).0)
                    .into(),
            ));
            self.render_details(frame, area, "Installing FFF Bridge", rows);
            return;
        }
        let [info, stages] =
            Layout::vertical([Constraint::Min(1), Constraint::Length(1)]).areas(area);
        let mut rows = vec![
            (
                "Board",
                self.board
                    .map_or_else(|| "—".into(), |board| board.name.clone()),
            ),
            ("Firmware", self.upload_firmware.clone()),
            ("Payload", byte_count(self.upload_bytes)),
            (
                "Elapsed",
                elapsed(self.upload_started.map(|started| started.elapsed())),
            ),
        ];
        if info.height >= 8 {
            rows.push((
                "Connection",
                self.device
                    .as_ref()
                    .map_or_else(|| "Bootloader".into(), endpoint),
            ));
        }
        self.render_details(frame, info, "Flashing", rows);
        let (_, current) = self.progress_phase();
        let mut spans = Vec::new();
        let labels: &[&str] = if self.interleaved_upload() {
            &["Prepare", "Flash & verify", "Restart"]
        } else if area.width < 50 {
            &["Link", "Erase", "Write", "Verify", "Run"]
        } else {
            &["Connect", "Erase", "Write", "Verify", "Restart"]
        };
        for (index, &title) in labels.iter().enumerate() {
            if index == 3 && self.settings.protocol.is_some_and(|p| !p.verifies_upload()) {
                continue;
            }
            if index > 0 {
                spans.push(Span::raw(" · "));
            }
            spans.push(Span::styled(
                title,
                if index == current {
                    Style::new().fg(ACCENT).bold()
                } else {
                    Style::new().fg(MUTED)
                },
            ));
        }
        frame.render_widget(Line::from(spans), stages);
    }

    pub(super) fn render_result(&self, frame: &mut Frame<'_>, area: Rect) {
        if self.purpose == Purpose::Extract {
            let mut rows = Vec::new();
            let title = if let Some(report) = &self.extract_report {
                rows.extend([
                    (
                        "Saved to",
                        clean_path_label(&report.output.to_string_lossy()),
                    ),
                    ("Payload", byte_count(report.bytes)),
                    ("Start address", format!("0x{:08x}", report.address)),
                    ("SHA-256", report.sha256.clone()),
                ]);
                "Extracted firmware"
            } else {
                "Extraction failed"
            };
            rows.extend(self.target_details());
            self.render_details(frame, area, title, rows);
            return;
        }
        if matches!(self.purpose, Purpose::Reset | Purpose::Rename) {
            let mut rows = self.target_details();
            if self.purpose == Purpose::Rename
                && self.operation_succeeded == Some(true)
                && let Some(identity) = &self.rename_identity
                && let Ok(next) = identity.validate(&self.rename_edits)
            {
                for field in crate::usb_name::FIELDS {
                    rows.push((
                        field.label(),
                        next.field(field).unwrap_or("(absent)").to_owned(),
                    ));
                }
            }
            self.render_details(
                frame,
                area,
                if self.purpose == Purpose::Reset {
                    "Reset result"
                } else {
                    "Device name"
                },
                rows,
            );
            return;
        }
        if self.purpose == Purpose::Bootloader {
            let mut rows = self.target_details();
            rows.push(("Result", self.status.clone()));
            self.render_details(frame, area, "FFF Bridge result", rows);
            return;
        }
        let Some(report) = &self.report else {
            self.render_details(frame, area, "Upload failed", self.target_details());
            return;
        };
        let verified = report.verification == Verification::Verified;
        self.render_details(
            frame,
            area,
            "Upload summary",
            vec![
                (
                    "Readback",
                    if verified { "Verified" } else { "Unverified" }.into(),
                ),
                ("Written", byte_count(report.bytes_written)),
                (
                    "Board",
                    boards::get(report.board)
                        .map_or_else(|_| report.board.into(), |board| board.name.clone()),
                ),
                ("Firmware", report.firmware.clone()),
                ("Protocol", report.protocol.name().into()),
                ("Device", report.device.clone()),
                ("Elapsed", elapsed(self.upload_elapsed)),
            ],
        );
    }
}

fn endpoint(device: &Device) -> String {
    device.ports.first().or(device.volume.as_ref()).map_or_else(
        || "USB".into(),
        |path| clean_path_label(&path.to_string_lossy()),
    )
}

fn board_connection(device: &Device) -> String {
    serial_by_id_label(device).unwrap_or_else(|| endpoint(device))
}

pub(super) fn device_path_name(device: &Device) -> String {
    serial_by_id_label(device).unwrap_or_else(|| {
        device
            .ports
            .first()
            .or(device.volume.as_ref())
            .map_or_else(|| clean_path_label(&device.id), |path| file_label(path))
    })
}

fn serial_by_id_label(device: &Device) -> Option<String> {
    device
        .serial_by_id
        .first()
        .and_then(|path| path.file_name())
        .map(|name| clean_path_label(&name.to_string_lossy()))
}

fn byte_count(bytes: u64) -> String {
    if bytes >= 1024 {
        format!("{:.1} KiB · {bytes} B", bytes as f64 / 1024.0)
    } else {
        format!("{bytes} B")
    }
}

fn elapsed(duration: Option<Duration>) -> String {
    let duration = duration.unwrap_or_default();
    format!(
        "{}m {:02}s",
        duration.as_secs() / 60,
        duration.as_secs() % 60
    )
}

pub(super) fn stage_name(stage: Stage) -> (&'static str, usize) {
    match stage {
        Stage::Connecting => ("Connecting", 0),
        Stage::WaitingForBootloader => ("Waiting for bootloader", 0),
        Stage::WaitingForReconnect => ("Waiting for reconnection", 4),
        Stage::Reading => ("Reading", 0),
        Stage::Erasing => ("Erasing", 1),
        Stage::Writing => ("Writing", 2),
        Stage::Verifying => ("Verifying", 3),
        Stage::Restarting => ("Restarting", 4),
    }
}

fn detail_field((label, value): (&str, String)) -> DetailRow {
    let style = match value.as_str() {
        "Verified" | "Available" => Style::new().fg(SUCCESS),
        "Unverified" | "Unavailable" | "No flash readback" => Style::new().fg(WARNING).bold(),
        _ if value.starts_with("FULL CHIP") => Style::new().fg(WARNING).bold(),
        _ => Style::new(),
    };
    DetailRow::Field(label.to_owned(), Text::styled(value, style))
}

impl App {
    fn table_state(&self, area: Rect, count: usize) -> TableState {
        // Data rows alternate with separators below the header and its margin.
        let rows = count.saturating_mul(2).saturating_sub(1);
        let selected = self.index.min(count.saturating_sub(1)) * 2;
        let height = panel("").inner(area).height.saturating_sub(2);
        let offset = self.viewport.start(selected, rows, usize::from(height));
        TableState::default()
            .with_offset(offset)
            .with_selected(Some(selected))
    }

    fn selection_table(
        &self,
        frame: &mut Frame<'_>,
        area: Rect,
        title: &str,
        headers: &[&str],
        values: Vec<Vec<String>>,
        widths: Vec<Constraint>,
    ) {
        let border = panel(title);
        if values.is_empty() {
            frame.render_widget(border, area);
            return;
        }
        let mut state = self.table_state(area, values.len());
        let rows = table_rows(values.into_iter().map(Row::new), area.width, headers.len());
        frame.render_stateful_widget(
            Table::new(rows, widths)
                .header(
                    Row::new(headers.iter().map(|value| value.to_string()))
                        .style(Style::new().fg(MUTED))
                        .bottom_margin(1),
                )
                .block(border)
                .column_spacing(2)
                .highlight_symbol("› ")
                .row_highlight_style(Style::new().fg(ON_ACCENT).bg(ACCENT).bold()),
            area,
            &mut state,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn device_table(
        &self,
        frame: &mut Frame<'_>,
        area: Rect,
        title: &str,
        headers: &[&str],
        values: Vec<Vec<String>>,
        widths: Vec<Constraint>,
        disabled: Vec<bool>,
    ) {
        let mut state = self.table_state(area, values.len());
        let rows = values.into_iter().enumerate().map(|(i, values)| {
            let style = if disabled[i] {
                Style::new().fg(MUTED)
            } else if i == self.index {
                Style::new().fg(ON_ACCENT).bg(ACCENT).bold()
            } else {
                Style::default()
            };
            Row::new(values).style(style)
        });
        frame.render_stateful_widget(
            Table::new(table_rows(rows, area.width, headers.len()), widths)
                .header(
                    Row::new(headers.iter().copied())
                        .style(Style::new().fg(MUTED))
                        .bottom_margin(1),
                )
                .block(panel(title))
                .column_spacing(2)
                .highlight_symbol("› "),
            area,
            &mut state,
        );
    }
}

fn table_rows<'a>(
    rows: impl Iterator<Item = Row<'a>>,
    width: u16,
    columns: usize,
) -> impl Iterator<Item = Row<'a>> {
    let rule = Cell::new("─".repeat(usize::from(width))).column_span(columns as u16);
    let separator = Row::new([rule]).style(Style::new().fg(MUTED));
    rows.enumerate().flat_map(move |(index, row)| {
        (index > 0)
            .then(|| separator.clone())
            .into_iter()
            .chain(std::iter::once(row))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{Terminal, backend::TestBackend};

    #[test]
    fn sector_steps_share_a_stable_gauge_and_highlight() -> Result<()> {
        let mut app = App::new(mpsc::channel().0);
        app.set_screen(Screen::Upload);
        for protocol in [
            Protocol::Picoboot,
            Protocol::Esp,
            Protocol::Swd,
            Protocol::Jtag,
        ] {
            app.settings.protocol = Some(protocol);
            for width in [40, 80] {
                let mut terminal = Terminal::new(TestBackend::new(width, 15))?;
                let mut previous = None;
                for stage in [Stage::Erasing, Stage::Writing, Stage::Verifying] {
                    app.progress = Some(Progress {
                        stage,
                        message: "Programming and verifying flash".into(),
                        fraction: Some(0.42),
                    });
                    terminal.draw(|frame| app.render_upload(frame, frame.area()))?;
                    let buffer = terminal.backend().buffer();
                    let contains = |text| {
                        (0..15).any(|y| {
                            (0..width)
                                .map(|x| buffer[(x, y)].symbol())
                                .collect::<String>()
                                .contains(text)
                        })
                    };
                    assert!(contains("Prepare · Flash & verify · Restart"));
                    assert!(contains("Flashing  42%"));
                    if let Some(ref previous) = previous {
                        assert_eq!(previous, buffer);
                    }
                    previous = Some(buffer.clone());
                }
            }
        }
        Ok(())
    }

    #[test]
    fn file_browser_scrolls_only_when_the_selection_leaves_the_view() -> Result<()> {
        let mut app = App::new(mpsc::channel().0);
        app.set_screen(Screen::Files);
        app.files = (0..6)
            .map(|i| Entry {
                path: PathBuf::from(format!("{i}.bin")),
                directory: false,
                size: Some(1),
            })
            .collect();
        let mut terminal = Terminal::new(TestBackend::new(44, 9))?;
        // Three files fit, with one separator between adjacent files.
        use KeyCode::{Down, End, Home, Up};
        for (key, first, selected_y) in [
            (Home, "0", 3),
            (Down, "0", 5),
            (Down, "0", 7),
            (Down, "1", 7),
            (Up, "1", 5),
            (Up, "1", 3),
            (Up, "0", 3),
            (Down, "0", 5),
            (End, "3", 7),
            (Down, "3", 7),
            (Up, "3", 5),
        ] {
            app.key(KeyEvent::new(key, KeyModifiers::NONE));
            terminal.draw(|frame| app.render_files(frame, frame.area(), "Firmware"))?;
            let buffer = terminal.backend().buffer();
            assert_eq!(buffer[(3, 3)].symbol(), first);
            assert_eq!(buffer[(3, selected_y)].bg, ACCENT);
        }
        Ok(())
    }

    #[test]
    fn table_separators_keep_the_selected_row_visible() -> Result<(), std::convert::Infallible> {
        let mut terminal = Terminal::new(TestBackend::new(32, 7))?;
        for devices in [false, true] {
            let mut app = App::new(mpsc::channel().0);
            app.index = 2;
            terminal.draw(|frame| {
                let area = frame.area();
                let rows = ["First", "Second", "Third"]
                    .map(|name| vec![name.to_owned()])
                    .to_vec();
                let widths = vec![Constraint::Fill(1)];
                if devices {
                    app.device_table(
                        frame,
                        area,
                        "Boards",
                        &["Name"],
                        rows,
                        widths,
                        vec![false; 3],
                    );
                } else {
                    app.selection_table(frame, area, "Boards", &["Name"], rows, widths);
                }
            })?;
            let buffer = terminal.backend().buffer();
            assert_eq!(buffer[(3, 3)].symbol(), "S");
            assert_eq!(buffer[(3, 4)].symbol(), "─");
            assert_eq!(buffer[(3, 4)].fg, MUTED);
            assert_eq!(buffer[(3, 5)].symbol(), "T");
            assert_eq!(buffer[(3, 5)].bg, ACCENT);
        }
        Ok(())
    }
}
