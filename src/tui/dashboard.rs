use super::*;
use crate::flash::{Stage, Verification};
use ratatui::widgets::{Cell, Gauge, Row, Table, TableState};

const SUCCESS: Color = Color::Green;
const WARNING: Color = Color::Yellow;

impl App {
    pub(super) fn render_erase(&self, frame: &mut Frame<'_>, area: Rect) {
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
                        rows.push(("Scope", format!("{:?}", check.mode)));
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
                    "Phase",
                    self.progress
                        .as_ref()
                        .map_or("Connecting", |p| stage_name(p.stage).0)
                        .into(),
                ));
                if let Some(fraction) = self.progress.as_ref().and_then(|p| p.fraction) {
                    rows.push((
                        "Progress",
                        format!("{:.0}%", fraction.clamp(0.0, 1.0) * 100.0),
                    ));
                }
                rows.push((
                    "Elapsed",
                    elapsed(self.upload_started.map(|start| start.elapsed())),
                ));
                "Erasing"
            }
        };
        details(frame, area, title, rows);
    }

    pub(super) fn render_navigation(&self, frame: &mut Frame<'_>, area: Rect) {
        if !self.has_flash_navigation() {
            return;
        }
        let screen = self.context_screen();
        let current = match screen {
            Screen::Home | Screen::Settings => {
                unreachable!("home screens have no upload navigation")
            }
            Screen::Monitor
            | Screen::Programmers
            | Screen::Diagnostics
            | Screen::McuInfo
            | Screen::Devices
            | Screen::Identify
            | Screen::Ports
            | Screen::Profiles => 0,
            Screen::Files => 1,
            Screen::EraseReview
            | Screen::Review
            | Screen::Advanced
            | Screen::Input
            | Screen::Help => 2,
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
                if screen == Screen::Result && self.report.is_some() {
                    Style::new().fg(SUCCESS).bold()
                } else {
                    Style::new().fg(Color::Cyan).bold()
                }
            } else if index < current {
                Style::new().fg(SUCCESS)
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
            frame.render_widget(panel("Boards"), area);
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
                let name = if self.purpose == Purpose::Rename {
                    device.name.clone()
                } else {
                    self.device_name(device)
                };
                let processor = self
                    .device_processor(device)
                    .map_or("Unknown", |(mcu, _)| mcu);
                let port = match self.device_availability(device) {
                    Ok(()) => endpoint(device),
                    Err(_) => format!("{} · Unavailable", endpoint(device)),
                };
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
        device_table(
            frame,
            list,
            &format!("Boards · {}", devices.len()),
            &headers,
            rows,
            widths,
            self.index,
            devices
                .iter()
                .map(|d| self.device_availability(d).is_err())
                .collect(),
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
                    (
                        "Availability",
                        if self.device_availability(device).is_ok() {
                            "Available"
                        } else {
                            "Unavailable"
                        }
                        .into(),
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
            ],
        );
    }

    pub(super) fn render_profiles(&self, frame: &mut Frame<'_>, area: Rect) {
        let narrow = area.width < 65;
        selection_table(
            frame,
            area,
            "Board profiles",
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
                    .map_or_else(|| "Not selected".into(), |board| board.name.clone()),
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
        if self.purpose == Purpose::Rename {
            let mut rows = self.target_details();
            if let Some(device) = &self.device {
                rows.push(("Old product", device.name.clone()));
            }
            if let Ok(product) = flash::klipper_product_name(self.input.value.trim()) {
                rows.push(("New product", product));
            }
            rows.push((
                "Action",
                "Restart into SAM-BA and update the installed firmware".into(),
            ));
            details(frame, area, "Review USB name", rows);
            return;
        }
        if matches!(self.purpose, Purpose::Monitor | Purpose::Reset) {
            let mut rows = self.target_details();
            if self.purpose == Purpose::Monitor {
                rows.push(("Klipper", "Free the port or approve USB disconnect".into()));
            } else {
                rows.push(("Before reset", "Isolate any connected loads".into()));
            }
            details(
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
            rows.push(("Action", "USB bootloader entry".into()));
            if self.board.is_some_and(|b| b.protocol == Protocol::SamBa) {
                rows.push(("Erase", "Due bootloader entry may erase firmware".into()));
            }
            details(frame, area, "Review bootloader entry", rows);
            return;
        }
        let mut rows = Vec::new();
        if self.settings.erase == Erase::Chip {
            rows.push(("Erase", "FULL CHIP".into()));
            if self.settings.protocol == Some(Protocol::AvrProgrammer) {
                rows.push(("EEPROM", "May be erased by existing fuse settings".into()));
            }
        }
        if self
            .board
            .is_some_and(|board| self.settings.protocol.unwrap_or(board.protocol) == Protocol::Uf2)
        {
            rows.push(("Readback", "Unverified".into()));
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
                    Source::Segments(segments) => format!("{} image segments", segments.len()),
                },
            ));
        }
        if let Some(plan) = &self.prepared {
            if self.settings.erase != Erase::Chip && plan.protocol != Protocol::Uf2 {
                let sectors = plan
                    .board
                    .controller()
                    .touched_sectors(
                        &plan.firmware.segments,
                        plan.board.flash_start,
                        plan.board.flash_end,
                    )
                    .map_or(0, |v| v.len());
                rows.push(("Erase", format!("{sectors} units · preserve other bytes")));
            }
            rows.push((
                "Verification",
                if plan.protocol == Protocol::Uf2 {
                    "No flash readback".into()
                } else {
                    "Check target and written flash".into()
                },
            ));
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
            if let Some(range) = plan.firmware.ranges().first() {
                rows.push(("Address", format!("0x{:08x}", range.start)));
            }
        }
        if area.height >= 12 {
            rows.extend(self.target_details().into_iter().skip(2));
        }
        details(frame, area, "Review upload", rows);
    }

    pub(super) fn render_upload(&self, frame: &mut Frame<'_>, area: Rect) {
        if self.purpose == Purpose::McuInfo {
            let mut rows = self.target_details();
            let action = self
                .progress
                .as_ref()
                .map_or("Connecting", |progress| progress.message.as_str());
            rows.push(("Phase", action.into()));
            details(frame, area, "Reading MCU info", rows);
            return;
        }
        if self.purpose == Purpose::Rename {
            let mut rows = self.target_details();
            if let Some(progress) = &self.progress {
                rows.push(("Phase", progress.message.clone()));
                if let Some(fraction) = progress.fraction {
                    rows.push(("Progress", format!("{:.0}%", fraction * 100.0)));
                }
            }
            details(frame, area, "Updating USB name", rows);
            return;
        }
        if self.purpose == Purpose::Reset {
            let mut rows = self.target_details();
            rows.push(("Phase", "Resetting controller".into()));
            rows.push((
                "Elapsed",
                elapsed(self.upload_started.map(|started| started.elapsed())),
            ));
            details(frame, area, "Resetting board", rows);
            return;
        }
        if self.purpose == Purpose::Bootloader {
            let mut rows = self.target_details();
            rows.push((
                "Action",
                self.progress
                    .as_ref()
                    .map_or("Preparing bootloader", |p| stage_name(p.stage).0)
                    .into(),
            ));
            details(frame, area, "Entering bootloader", rows);
            return;
        }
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
        if matches!(self.purpose, Purpose::Reset | Purpose::Rename) {
            let mut rows = self.target_details();
            if self.purpose == Purpose::Rename
                && self.operation_succeeded == Some(true)
                && let Some(device) = &self.device
            {
                rows.push(("USB product", device.name.clone()));
            }
            details(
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
            details(frame, area, "Bootloader result", self.target_details());
            return;
        }
        let Some(report) = &self.report else {
            details(frame, area, "Upload failed", self.target_details());
            return;
        };
        let verified = report.verification == Verification::Verified;
        details(
            frame,
            area,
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

pub(super) fn stage_name(stage: Stage) -> (&'static str, usize) {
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
        frame.render_widget(panel(title), area);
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
            .row_highlight_style(Style::new().fg(ON_ACCENT).bg(ACCENT).bold()),
        area,
        &mut state,
    );
}

#[allow(clippy::too_many_arguments)]
fn device_table(
    frame: &mut Frame<'_>,
    area: Rect,
    title: &str,
    headers: &[&str],
    values: Vec<Vec<String>>,
    widths: Vec<Constraint>,
    index: usize,
    disabled: Vec<bool>,
) {
    let rows = values.into_iter().enumerate().map(|(i, values)| {
        let style = if disabled[i] {
            Style::new().fg(MUTED)
        } else if i == index {
            Style::new().fg(ON_ACCENT).bg(ACCENT).bold()
        } else {
            Style::default()
        };
        Row::new(values).style(style)
    });
    frame.render_stateful_widget(
        Table::new(rows, widths)
            .header(
                Row::new(headers.iter().copied())
                    .style(Style::new().fg(MUTED))
                    .bottom_margin(1),
            )
            .block(panel(title))
            .column_spacing(2)
            .highlight_symbol("› "),
        area,
        &mut TableState::default().with_selected(Some(index)),
    );
}
