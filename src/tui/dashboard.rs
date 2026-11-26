use super::*;
use crate::flash::{Stage, Verification};
use ratatui::widgets::{Cell, Gauge, Row, Table, TableState};

const SUCCESS: Color = Color::Green;
const WARNING: Color = Color::Yellow;

impl App {
    pub(super) fn render_navigation(&self, frame: &mut Frame<'_>, area: Rect) {
        let screen = if matches!(self.screen, Screen::Input | Screen::Help) {
            self.return_to
        } else {
            self.screen
        };
        let current = match screen {
            Screen::Devices | Screen::Identify | Screen::Ports | Screen::Profiles => 0,
            Screen::Files => 1,
            Screen::Review | Screen::Advanced | Screen::Input | Screen::Help => 2,
            Screen::Upload | Screen::Result => 3,
        };
        let mut spans = Vec::new();
        for (index, name) in ["Board", "Firmware", "Review", "Flash"]
            .into_iter()
            .enumerate()
        {
            if index > 0 {
                spans.push(Span::styled("  ›  ", Style::new().fg(MUTED)));
            }
            let style = if index == current {
                Style::new().fg(ACCENT).bold()
            } else {
                Style::new().fg(MUTED)
            };
            spans.push(Span::styled(name, style));
        }
        frame.render_widget(Line::from(spans), area);
    }

    pub(super) fn render_devices(&self, frame: &mut Frame<'_>, area: Rect) {
        let devices = self.visible_devices();
        if devices.is_empty() {
            render_text(
                frame,
                area,
                "Boards",
                if self.scan_ready {
                    "Connect a board via USB.\nBoard missing? Press [?] for connection help."
                } else {
                    "Scanning USB…"
                },
            );
            return;
        }
        let wide = area.width >= 100;
        let [list, detail] = if wide {
            Layout::horizontal([Constraint::Fill(1), Constraint::Length(35)]).areas(area)
        } else {
            Layout::vertical([Constraint::Min(3), Constraint::Length(1)]).areas(area)
        };
        let rows = devices
            .iter()
            .map(|device| {
                let name = self.device_name(device);
                let processor = self
                    .detected_board(device)
                    .map_or("Choose profile", |board| board.mcu.as_str());
                let port = endpoint(device);
                if wide {
                    vec![name, processor.into(), port]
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
                Constraint::Fill(2),
                Constraint::Length(13),
                Constraint::Fill(1),
            ]
        } else {
            vec![Constraint::Fill(3), Constraint::Fill(2)]
        };
        selection_table(
            frame,
            list,
            &format!("Boards · {}", devices.len()),
            &headers,
            rows,
            widths,
            self.index,
        );
        if !wide && let Some(device) = devices.get(self.index) {
            frame.render_widget(
                Paragraph::new(endpoint(device)).style(Style::new().fg(MUTED)),
                detail,
            );
        }
        if wide && let Some(device) = devices.get(self.index) {
            details(
                frame,
                detail,
                "Connection",
                vec![
                    ("Board", self.device_name(device)),
                    (
                        "Processor",
                        self.detected_board(device)
                            .map_or_else(|| "Select profile".into(), |board| board.mcu.clone()),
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
                ],
            );
        }
    }

    pub(super) fn render_identify(&self, frame: &mut Frame<'_>, area: Rect) {
        details(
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
                ("Verify", "Unplug → reconnect to the same USB port".into()),
                ("Manual", "Enter to confirm".into()),
            ],
        );
    }

    pub(super) fn render_profiles(&self, frame: &mut Frame<'_>, area: Rect) {
        let narrow = area.width < 65;
        selection_table(
            frame,
            area,
            "Choose board profile",
            if narrow {
                &["Board", "Upload"]
            } else {
                &["Board", "Processor", "Upload"]
            },
            self.profiles
                .iter()
                .map(|board| {
                    if narrow {
                        vec![board.name.clone(), board.protocol.name().into()]
                    } else {
                        vec![
                            board.name.clone(),
                            board.mcu.clone(),
                            board.protocol.name().into(),
                        ]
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
            self.index,
        );
    }

    pub(super) fn render_files(&self, frame: &mut Frame<'_>, area: Rect, title: &str) {
        let rows = self
            .files
            .iter()
            .map(|entry| {
                let name = if self.directory.is_none() {
                    clean_path_label(&entry.path.to_string_lossy())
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
        selection_table(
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
            self.index,
        );
    }

    fn target_details(&self) -> Vec<(&'static str, String)> {
        let mut rows = vec![
            (
                "Board",
                self.board
                    .map_or_else(|| "Choose profile".into(), |board| board.name.clone()),
            ),
            (
                "Connection",
                self.device
                    .as_ref()
                    .map_or_else(|| "Waiting for bootloader".into(), endpoint),
            ),
        ];
        if let Some(board) = self.board {
            rows.push(("Processor", board.mcu.clone()));
            rows.push(("Protocol", board.protocol.name().into()));
        }
        rows
    }

    pub(super) fn render_review(&self, frame: &mut Frame<'_>, area: Rect) {
        let mut rows = Vec::new();
        if self.settings.erase == Erase::Chip {
            rows.push(("Erase", "FULL CHIP · Enter confirms".into()));
        }
        if self
            .board
            .is_some_and(|board| board.protocol == Protocol::Uf2)
        {
            rows.push(("Readback", "Unverified · Enter accepts".into()));
        }
        rows.push((
            "Board",
            self.board
                .map_or_else(|| "Choose profile".into(), |board| board.name.clone()),
        ));
        if let Some(plan) = &self.prepared {
            rows.push(("Firmware", plan.firmware.name.clone()));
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
            if let Some(range) = plan.firmware.ranges().first() {
                rows.push(("Address", format!("0x{:08x}", range.start)));
            }
        }
        if area.height >= 12 {
            rows.extend(self.target_details().into_iter().skip(1));
        }
        details(frame, area, "Review upload", rows);
    }

    pub(super) fn render_upload(&self, frame: &mut Frame<'_>, area: Rect) {
        let [info, stages, gauge] = Layout::vertical([
            Constraint::Min(1),
            Constraint::Length(1),
            Constraint::Length(3),
        ])
        .areas(area);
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
        details(frame, info, "Flashing", rows);
        let stage = self
            .progress
            .as_ref()
            .map_or(Stage::Connecting, |progress| progress.stage);
        let (name, current) = stage_name(stage);
        let mut spans = Vec::new();
        let labels = if area.width < 50 {
            ["Link", "Erase", "Write", "Verify", "Run"]
        } else {
            ["Connect", "Erase", "Write", "Verify", "Restart"]
        };
        for (index, title) in labels.into_iter().enumerate() {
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
        let fraction = self
            .progress
            .as_ref()
            .and_then(|progress| progress.fraction)
            .filter(|value| value.is_finite());
        let label = if let Some(value) = fraction {
            format!("{name}  {:.0}%", value.clamp(0.0, 1.0) * 100.0)
        } else {
            let tick = self
                .upload_started
                .map_or(0, |started| (started.elapsed().as_millis() / 160) as usize);
            format!(
                "{}  {name}",
                ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧"][tick % 8]
            )
        };
        frame.render_widget(
            Gauge::default()
                .block(panel("Progress"))
                .ratio(fraction.unwrap_or(0.0).clamp(0.0, 1.0))
                .label(label)
                .gauge_style(Style::new().fg(ACCENT)),
            gauge,
        );
    }

    pub(super) fn render_result(&self, frame: &mut Frame<'_>, area: Rect) {
        let Some(report) = &self.report else {
            render_text(frame, area, "Upload failed", &self.status);
            return;
        };
        let verified = report.verification == Verification::Verified;
        let [banner, detail] =
            Layout::vertical([Constraint::Length(1), Constraint::Min(1)]).areas(area);
        frame.render_widget(
            Paragraph::new(if verified {
                "✓ Upload complete · verified"
            } else {
                "✓ Transfer complete · readback unavailable"
            })
            .style(
                Style::new()
                    .fg(if verified { SUCCESS } else { WARNING })
                    .bold(),
            ),
            banner,
        );
        details(
            frame,
            detail,
            "Upload summary",
            vec![
                (
                    "Board",
                    boards::get(report.board)
                        .map_or_else(|_| report.board.into(), |board| board.name.clone()),
                ),
                ("Firmware", report.firmware.clone()),
                ("Written", byte_count(report.bytes_written)),
                ("Elapsed", elapsed(self.upload_elapsed)),
                (
                    "Readback",
                    if verified { "Verified" } else { "Unverified" }.into(),
                ),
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

fn stage_name(stage: Stage) -> (&'static str, usize) {
    match stage {
        Stage::Connecting => ("Connecting", 0),
        Stage::WaitingForBootloader => ("Waiting for bootloader", 0),
        Stage::Erasing => ("Erasing", 1),
        Stage::Writing => ("Writing", 2),
        Stage::Verifying => ("Verifying", 3),
        Stage::Restarting => ("Restarting", 4),
    }
}

fn details(frame: &mut Frame<'_>, area: Rect, title: &str, values: Vec<(&str, String)>) {
    let area = Rect {
        height: area.height.min(values.len() as u16 + 2),
        ..area
    };
    let rows = values.into_iter().map(|(label, value)| {
        let style = if value.starts_with("FULL CHIP") || value.starts_with("Unverified") {
            Style::new().fg(WARNING).bold()
        } else {
            Style::new()
        };
        Row::new(vec![
            Cell::from(label.to_owned()).style(Style::new().fg(MUTED)),
            Cell::from(value).style(style),
        ])
    });
    frame.render_widget(
        Table::new(rows, [Constraint::Length(11), Constraint::Fill(1)])
            .column_spacing(1)
            .block(panel(title)),
        area,
    );
}

fn selection_table(
    frame: &mut Frame<'_>,
    area: Rect,
    title: &str,
    headers: &[&str],
    values: Vec<Vec<String>>,
    widths: Vec<Constraint>,
    index: usize,
) {
    if values.is_empty() {
        render_text(frame, area, title, "No entries");
        return;
    }
    let mut state = TableState::default().with_selected(Some(index.min(values.len() - 1)));
    let rows = values.into_iter().map(Row::new);
    frame.render_stateful_widget(
        Table::new(rows, widths)
            .header(
                Row::new(headers.iter().map(|value| value.to_string()))
                    .style(Style::new().fg(MUTED))
                    .bottom_margin(1),
            )
            .block(panel(title))
            .column_spacing(2)
            .highlight_symbol("› ")
            .row_highlight_style(Style::new().fg(Color::Black).bg(ACCENT).bold()),
        area,
        &mut state,
    );
}
