use crate::{
    access::{PortUsage, PortUsageMap},
    aliases::Aliases,
    boards::{Board, Protocol},
    devices::{AccessTransport, Device},
    firmware::Range,
    flash::{
        EraseCheck, FlashCheck, IdentityReport,
        mcu_info::{Reading, Report, display_value, field_label},
    },
};
use std::{
    fmt::Write,
    io::{self, IsTerminal},
    path::Path,
};

use clap::builder::styling::{AnsiColor, Style};

use super::terminal::{self, TITLE};

const DEVICE_COLUMNS: [&str; 4] = ["Device ID", "Device", "Endpoint", "Board profile"];

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum DeviceTable {
    List,
    Verbose,
    Detect,
}

pub(super) fn stdout_columns() -> Option<usize> {
    if io::stdout().is_terminal() {
        crossterm::terminal::size()
            .ok()
            .map(|(columns, _)| usize::from(columns))
    } else {
        None
    }
}

pub(super) fn devices(
    devices: &[&Device],
    aliases: &Aliases,
    concise: bool,
    layout: DeviceTable,
    rich: bool,
    usage: &PortUsageMap<'_>,
    columns: Option<usize>,
) -> String {
    if devices.is_empty() {
        return "No firmware targets detected.".into();
    }
    if concise {
        return devices
            .iter()
            .map(|device| {
                [
                    clean_cell(&device.id),
                    clean_cell(&display_cell(device.board_candidates.join(", "))),
                    clean_cell(&endpoints(device)),
                ]
                .join("\t")
            })
            .collect::<Vec<_>>()
            .join("\n");
    }
    let separate_tty = cfg!(target_os = "linux") && layout != DeviceTable::Detect;
    let rows = devices.iter().map(|&device| {
        let aliases = aliases
            .labels(device)
            .map(|(name, kind)| {
                if kind == "device" {
                    name.to_owned()
                } else {
                    format!("{name} ({kind})")
                }
            })
            .collect::<Vec<_>>()
            .join(", ");
        let name = if aliases.is_empty() {
            device.name.clone()
        } else {
            format!("{} ({aliases})", device.name)
        };
        let style = |path: &Path| {
            if rich {
                let in_use = usage.get(path).and_then(PortUsage::in_use);
                endpoint_style(device, path, in_use)
            } else {
                None
            }
        };
        let endpoint = listed_endpoints(device, separate_tty, style);
        (
            device,
            device.id.clone().into(),
            display_cell(name).into(),
            endpoint,
            style,
        )
    });
    let profile = |device: &Device| Cell::from(display_cell(device.board_candidates.join(", ")));
    let mut text = match layout {
        DeviceTable::List => styled_table(
            ["Device ID", "Device", "Endpoint"],
            rows.map(|(_, id, name, endpoint, _)| [id, name, endpoint])
                .collect(),
            rich,
            columns,
        ),
        DeviceTable::Verbose if separate_tty => styled_table(
            [
                "Device ID",
                "Device",
                "Endpoint",
                "TTY path",
                "Owner Process",
                "Board profile",
            ],
            rows.map(|(device, id, name, endpoint, style)| {
                [
                    id,
                    name,
                    endpoint,
                    tty_paths(device, style),
                    owner_processes(device, usage),
                    profile(device),
                ]
            })
            .collect(),
            rich,
            columns,
        ),
        DeviceTable::Verbose => styled_table(
            [
                "Device ID",
                "Device",
                "Endpoint",
                "Owner Process",
                "Board profile",
            ],
            rows.map(|(device, id, name, endpoint, _)| {
                [
                    id,
                    name,
                    endpoint,
                    owner_processes(device, usage),
                    profile(device),
                ]
            })
            .collect(),
            rich,
            columns,
        ),
        DeviceTable::Detect => styled_table(
            DEVICE_COLUMNS,
            rows.map(|(device, id, name, endpoint, _)| [id, name, endpoint, profile(device)])
                .collect(),
            rich,
            columns,
        ),
    };
    for device in devices {
        for issue in &device.access {
            let _ = write!(
                text,
                "\nAccess ({})  {}",
                clean_cell(&device.id),
                clean_cell(&issue.message)
            );
        }
    }
    #[cfg(target_os = "linux")]
    if layout == DeviceTable::Verbose && usage.values().any(|port| !port.complete) {
        text.push_str("\nOwner Process lookup was incomplete because some Linux processes could not be inspected.");
        if unsafe { libc::geteuid() } != 0 {
            text.push_str(
                " Run the same command with sudo to check ports held by services or other users.",
            );
        }
    }
    text
}

fn listed_endpoints(
    device: &Device,
    separate_tty: bool,
    style: impl Fn(&Path) -> Option<Style>,
) -> Cell {
    let mut cell = Cell::default();
    for path in device
        .ports
        .iter()
        .filter(|path| !separate_tty || !path.starts_with("/dev"))
        .chain(device.volume.iter())
    {
        cell.push_endpoint(path, ", ", style(path));
    }
    for path in device
        .serial_by_id
        .iter()
        .filter(|path| !device.ports.contains(path) || separate_tty && path.starts_with("/dev"))
    {
        cell.push_endpoint(path, "\n", style(path));
    }
    cell.or_dash()
}

fn tty_paths(device: &Device, style: impl Fn(&Path) -> Option<Style>) -> Cell {
    let mut cell = Cell::default();
    for port in device.ports.iter().filter(|path| path.starts_with("/dev")) {
        if device.serial_by_id.contains(port) {
            if let Ok(path) = std::fs::canonicalize(port) {
                cell.push_endpoint(&path, ", ", style(port));
            }
        } else {
            cell.push_endpoint(port, ", ", style(port));
        }
    }
    cell.or_dash()
}

fn owner_processes(device: &Device, usage: &PortUsageMap<'_>) -> Cell {
    let mut lines = Vec::new();
    for path in &device.ports {
        let port = usage.get(path.as_path());
        if port.and_then(PortUsage::in_use).is_none() {
            let endpoint = clean_cell(&path.to_string_lossy());
            lines.push(if device.ports.len() == 1 {
                "Unknown".into()
            } else {
                format!("Unknown ({endpoint})")
            });
        }
        for owner in port.into_iter().flat_map(|port| &port.owners) {
            let program = clean_cell(&owner.program);
            let pid = owner.pid;
            let label = if device.ports.len() == 1 {
                format!("{program} (PID {pid})")
            } else {
                let endpoint = clean_cell(&path.to_string_lossy());
                format!("{program} (PID {pid}, {endpoint})")
            };
            lines.push(label);
        }
    }
    display_cell(lines.join("\n")).into()
}

fn endpoint_style(device: &Device, path: &Path, in_use: Option<bool>) -> Option<Style> {
    if in_use == Some(true) {
        return Some(terminal::KEY);
    }
    let transport = if device.volume.as_deref() == Some(path) {
        AccessTransport::Uf2Drive
    } else {
        AccessTransport::Serial
    };
    if device.access.iter().any(|issue| {
        issue.transport == AccessTransport::Enumeration
            || (issue.transport == transport
                && issue.port.as_deref().is_none_or(|port| {
                    port == path
                        || (device.serial_by_id.iter().any(|alias| alias == path)
                            && std::fs::canonicalize(path).is_ok_and(|target| target == port))
                }))
    }) {
        return Some(AnsiColor::Red.on_default());
    }
    in_use.map(|_| AnsiColor::Green.on_default())
}

fn endpoints(device: &Device) -> String {
    display_cell(
        device
            .ports
            .iter()
            .chain(device.volume.iter())
            .map(|path| path.to_string_lossy())
            .collect::<Vec<_>>()
            .join(", "),
    )
}

fn display_cell(text: String) -> String {
    if text.is_empty() { "-".into() } else { text }
}

fn clean_cell(text: &str) -> String {
    text.chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect()
}

fn width(text: &str) -> usize {
    ratatui::text::Span::raw(text).width()
}

#[derive(Default)]
struct Cell {
    text: String,
    styles: Vec<(std::ops::Range<usize>, Style)>,
}

impl From<String> for Cell {
    fn from(text: String) -> Self {
        Self {
            text: text
                .split('\n')
                .map(clean_cell)
                .collect::<Vec<_>>()
                .join("\n"),
            styles: Vec::new(),
        }
    }
}

impl Cell {
    fn or_dash(self) -> Self {
        if self.text.is_empty() {
            "-".to_owned().into()
        } else {
            self
        }
    }

    fn push_endpoint(&mut self, path: &Path, separator: &str, style: Option<Style>) {
        if !self.text.is_empty() {
            self.text.push_str(separator);
        }
        let start = self.text.len();
        self.text.push_str(&clean_cell(&path.to_string_lossy()));
        if let Some(style) = style {
            self.styles.push((start..self.text.len(), style));
        }
    }

    fn render(&self, start: usize, line: &str) -> String {
        let mut rendered = String::new();
        let end = start + line.len();
        let mut cursor = start;
        // Apply color after wrapping so escape codes never count toward column widths.
        for (span, style) in &self.styles {
            let from = span.start.max(start);
            let to = span.end.min(end);
            if from < to {
                rendered.push_str(&self.text[cursor..from]);
                rendered.push_str(&terminal::highlight(&self.text[from..to], *style, true));
                cursor = to;
            }
        }
        rendered.push_str(&self.text[cursor..end]);
        rendered
    }
}

pub(super) fn table<const COLUMNS: usize>(
    headers: [&str; COLUMNS],
    rows: Vec<[String; COLUMNS]>,
) -> String {
    table_with_width(headers, rows, stdout_columns())
}

fn table_with_width<const COLUMNS: usize>(
    headers: [&str; COLUMNS],
    rows: Vec<[String; COLUMNS]>,
    columns: Option<usize>,
) -> String {
    styled_table(
        headers,
        rows.into_iter().map(|row| row.map(Cell::from)).collect(),
        terminal::rich_output(false),
        columns,
    )
}

fn styled_table<const COLUMNS: usize>(
    headers: [&str; COLUMNS],
    rows: Vec<[Cell; COLUMNS]>,
    rich: bool,
    columns: Option<usize>,
) -> String {
    let minimum = headers.map(width);
    let mut widths: [usize; COLUMNS] = std::array::from_fn(|column| {
        rows.iter()
            .flat_map(|row| row[column].text.split('\n').map(width))
            .fold(minimum[column], usize::max)
    });
    if let Some(columns) = columns {
        let available = columns.saturating_sub(COLUMNS * 3 + 2);
        while widths.iter().sum::<usize>() > available {
            let Some(column) = (0..COLUMNS)
                .filter(|&i| widths[i] > minimum[i])
                .max_by_key(|&i| widths[i])
            else {
                break;
            };
            widths[column] -= 1;
        }
    }
    let separator_style = AnsiColor::BrightBlack.on_default();
    let rule = |left: char, joint: char, right: char, gray_horizontal: bool| {
        let mut line = String::new();
        line.push(left);
        for (index, width) in widths.iter().enumerate() {
            if index > 0 {
                line.push(joint);
            }
            let horizontal = "─".repeat(width + 2);
            line.push_str(&terminal::highlight(
                &horizontal,
                separator_style,
                gray_horizontal,
            ));
        }
        line.push(right);
        line
    };
    let format_row = |text: &mut String, cells: [(&str, String); COLUMNS]| {
        text.push_str("\n│");
        for ((cell, rendered), column_width) in cells.into_iter().zip(widths) {
            let padding = column_width.saturating_sub(width(cell));
            let _ = write!(text, " {rendered}{:padding$} │", "");
        }
    };
    let mut text = rule('╭', '┬', '╮', false);
    format_row(
        &mut text,
        headers.map(|header| (header, terminal::highlight(header, TITLE, rich))),
    );
    let horizontal_only = cfg!(target_os = "linux");
    let separator = terminal::highlight(
        &rule('├', '┼', '┤', rich && horizontal_only),
        separator_style,
        rich && !horizontal_only,
    );
    let _ = write!(text, "\n{separator}");
    for (index, row) in rows.into_iter().enumerate() {
        if index > 0 {
            let _ = write!(text, "\n{separator}");
        }
        let mut columns = std::array::from_fn::<_, COLUMNS, _>(|i| {
            let cell = &row[i];
            cell.text
                .split('\n')
                .scan(0, |offset, line| {
                    let start = *offset;
                    *offset += line.len() + 1;
                    Some((start, line))
                })
                .flat_map(move |(start, line)| {
                    wrap_cell(line, widths[i])
                        .into_iter()
                        .map(move |(offset, line)| (line, cell.render(start + offset, line)))
                })
        });
        loop {
            let cells = std::array::from_fn(|i| columns[i].next());
            if cells.iter().all(Option::is_none) {
                break;
            }
            format_row(&mut text, cells.map(Option::unwrap_or_default));
        }
    }
    let _ = write!(text, "\n{}", rule('╰', '┴', '╯', false));
    text
}

fn wrap_cell(mut text: &str, limit: usize) -> Vec<(usize, &str)> {
    let len = text.len();
    let mut lines = Vec::new();
    while width(text) > limit {
        let mut used = 0;
        let mut end = 0;
        let mut space = None;
        for (index, character) in text.char_indices() {
            if character == ' ' && index > 0 {
                space = Some(index);
            }
            used += width(character.encode_utf8(&mut [0; 4]));
            if used > limit {
                break;
            }
            end = index + character.len_utf8();
        }
        let split = space.unwrap_or(end);
        if split == 0 {
            break;
        }
        lines.push((len - text.len(), &text[..split]));
        text = text[split..].trim_start_matches(' ');
    }
    lines.push((len - text.len(), text));
    lines
}

pub(super) fn identity(
    report: &IdentityReport,
    device: &Device,
    board: Option<&Board>,
    concise: bool,
) -> String {
    let (profiles, evidence) = if !report.board_candidates.is_empty() {
        (report.board_candidates.join(", "), "Controller match")
    } else if let Some(board) = board {
        (board.id.clone(), "Requested profile")
    } else {
        (device.board_candidates.join(", "), "USB match")
    };
    let evidence = (!profiles.is_empty()).then_some(evidence);
    let profiles = display_cell(profiles);
    let silicon = display_cell(report.silicon_id.clone().unwrap_or_default());
    if concise {
        return [
            clean_cell(&report.device),
            profiles,
            report.protocol.name().into(),
            silicon,
        ]
        .join("\t");
    }
    let endpoint = if report.device == device.id {
        endpoints(device)
    } else {
        "-".into()
    };
    let mut text = table(
        DEVICE_COLUMNS,
        vec![[
            report.device.clone(),
            display_cell(device.name.clone()),
            endpoint,
            profiles,
        ]],
    );
    let capacity = display_cell(
        report
            .flash_capacity
            .map(|bytes| bytes.to_string())
            .unwrap_or_default(),
    );
    let mut readings = vec![
        ("Protocol", report.protocol.name()),
        ("Silicon ID", silicon.as_str()),
        ("Flash bytes", capacity.as_str()),
        ("Source", report.source),
    ];
    if let Some(evidence) = evidence {
        readings.push(("Board profile evidence", evidence));
    }
    let controllers = display_cell(report.controller_candidates.join(", "));
    readings.push(("Controller candidates", &controllers));
    let details = fields("Identification", &readings);
    let _ = write!(text, "\n\n{details}");
    text
}

pub(super) fn fields<L: AsRef<str>, V: AsRef<str>>(title: &str, rows: &[(L, V)]) -> String {
    fields_with_width(title, rows, stdout_columns())
}

fn fields_with_width<L: AsRef<str>, V: AsRef<str>>(
    title: &str,
    rows: &[(L, V)],
    columns: Option<usize>,
) -> String {
    let rows = rows
        .iter()
        .map(|(label, value)| [label.as_ref().to_owned(), value.as_ref().to_owned()])
        .collect();
    table_with_width(["Field", title], rows, columns)
}

pub(super) fn panel(text: &str) -> String {
    let (title, body) = text
        .trim_end()
        .split_once('\n')
        .unwrap_or((text.trim_end(), ""));
    let title = title.strip_prefix("# ").unwrap_or(title);
    let rows = body
        .trim_start_matches('\n')
        .lines()
        .map(|line| [line.to_owned()])
        .collect();
    table([title], rows)
}

fn notes<'a>(text: &mut String, title: &str, lines: impl Iterator<Item = &'a str>) {
    notes_with_width(text, title, lines, stdout_columns());
}

fn notes_with_width<'a>(
    text: &mut String,
    title: &str,
    lines: impl Iterator<Item = &'a str>,
    columns: Option<usize>,
) {
    let rows: Vec<_> = lines.map(|line| [line.to_owned()]).collect();
    if !rows.is_empty() {
        let _ = write!(text, "\n\n{}", table_with_width([title], rows, columns));
    }
}

pub(crate) fn info(report: &Report, columns: Option<usize>) -> String {
    let connection: Vec<_> = report.connection_fields().collect();
    let mut text = fields_with_width("Connection", &connection, columns);
    let readings: Vec<_> = report
        .readings()
        .map(|(key, reading)| {
            let value = match reading {
                Reading::Read { value, source } => {
                    format!("{}  [{}]", display_value(value), source.replace('_', " "))
                }
                Reading::Unavailable { reason } => format!("Unavailable  {reason}"),
            };
            (field_label(key), value)
        })
        .collect();
    text.push_str("\n\n");
    text.push_str(&fields_with_width("Chip readings", &readings, columns));
    notes_with_width(&mut text, "Notes", report.notices(), columns);
    notes_with_width(
        &mut text,
        "Restart",
        report.restart_hint().into_iter(),
        columns,
    );
    text
}

pub(super) fn info_concise(report: &Report) -> String {
    let mut lines: Vec<_> = report
        .connection_fields()
        .filter(|(label, _)| {
            matches!(
                *label,
                "Device" | "Transport" | "USB-Bridge s/n" | "Selected profile"
            )
        })
        .map(|(label, value)| format!("{label}: {value}"))
        .collect();
    lines.extend(
        report
            .readings()
            .filter_map(|(key, reading)| match reading {
                Reading::Read { value, .. } => {
                    Some(format!("{}: {}", field_label(key), display_value(value)))
                }
                Reading::Unavailable { .. } => None,
            }),
    );
    lines.join("\n")
}

pub(super) fn board(board: &Board, offset: &str) -> String {
    let protocol = crate::detection::transport(board, None, None);
    let erase = if crate::flash::erase_supported(board, protocol, board.erase_default).is_ok() {
        format!("{:?}", board.erase_default)
    } else {
        format!("Unavailable over {}", protocol.name())
    };
    fields(
        &board.name,
        &[
            ("Profile", board.id.to_string()),
            ("MCU", board.mcu.to_string()),
            ("Default protocol", protocol.name().to_owned()),
            (
                "Supported protocols",
                board
                    .available_protocols()
                    .into_iter()
                    .map(Protocol::name)
                    .collect::<Vec<_>>()
                    .join(", "),
            ),
            ("Standalone erase", erase),
            ("Default address", offset.to_owned()),
            (
                "Writable range",
                format!(
                    "0x{:08x}..0x{:08x} (end exclusive)",
                    board.flash_start, board.flash_end
                ),
            ),
            ("Bootloader", board.instructions.to_string()),
            ("Reference", board.reference.to_string()),
        ],
    )
}

fn ranges(ranges: &[Range]) -> String {
    if ranges.is_empty() {
        return "None".into();
    }
    // Keep sector boundaries in JSON, but show one line per contiguous span in the terminal.
    let mut spans: Vec<Range> = Vec::new();
    for range in ranges {
        if let Some(last) = spans.last_mut()
            && last.end == range.start
        {
            last.end = range.end;
        } else {
            spans.push(range.clone());
        }
    }
    spans
        .iter()
        .map(|r| {
            format!(
                "0x{:08x}..0x{:08x} ({} bytes)",
                r.start,
                r.end,
                u64::from(r.end) - u64::from(r.start)
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub(super) fn flash_preview(check: &FlashCheck, concise: bool) -> String {
    if concise {
        return format!(
            "{} ({})\nWrite: {}\nErase: {}",
            check.board,
            check.protocol.name(),
            ranges(&check.write_ranges),
            ranges(&check.erase_ranges)
        );
    }
    let mut rows = vec![
        ("Board", check.board.clone()),
        ("Controller", check.controller.clone()),
        (
            "Target",
            check.plan.endpoint.clone().unwrap_or_else(|| {
                if check.plan.identity_source == "firmware" {
                    "Offline profile from firmware".into()
                } else {
                    "Offline profile".into()
                }
            }),
        ),
        ("Backend", check.plan.backend.into()),
        ("Protocol", check.protocol.name().to_owned()),
        (
            "Verification",
            if check.protocol.verifies_upload() {
                "Read back after writing"
            } else {
                "No flash readback"
            }
            .into(),
        ),
        ("Hardware validation", check.hardware_validation.to_owned()),
        ("Write ranges [start, end)", ranges(&check.write_ranges)),
        ("Erase ranges [start, end)", ranges(&check.erase_ranges)),
        (
            "Addressed image SHA-256",
            check.addressed_image_sha256.clone(),
        ),
    ];
    if let Some(hash) = &check.source_sha256 {
        rows.push(("Source SHA-256", hash.clone()));
    }
    let mut text = fields("Flash preview", &rows);
    notes(
        &mut text,
        "Pending checks",
        check.checks_pending.iter().map(String::as_str),
    );
    notes(
        &mut text,
        "Warnings",
        check.warnings.iter().map(String::as_str),
    );
    text
}

pub(super) fn erase_preview(check: &EraseCheck, concise: bool) -> String {
    if concise {
        return format!(
            "{} ({}, {:?})\nErase: {}",
            check.board,
            check.protocol.name(),
            check.mode,
            ranges(&check.ranges)
        );
    }
    let mut rows = vec![
        ("Board", check.board.to_owned()),
        ("Protocol", check.protocol.name().to_owned()),
        ("Backend", check.plan.backend.into()),
        ("Mode", format!("{:?}", check.mode)),
        ("Strategy", check.strategy.to_owned()),
        ("Erase ranges [start, end)", ranges(&check.ranges)),
        (
            "Capacity confirmed",
            if check.capacity_confirmed {
                "Yes"
            } else {
                "No"
            }
            .into(),
        ),
        ("Bootloader", check.bootloader.clone()),
    ];
    if let Some(hash) = &check.inactive_image_sha256 {
        rows.push(("Deactivation image SHA-256", hash.clone()));
    }
    let mut text = fields("Erase preview", &rows);
    notes(&mut text, "Notes", check.notes.iter().map(String::as_str));
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::access::Owner;
    use crate::boards::Protocol;
    use std::path::PathBuf;

    #[test]
    fn narrow_tables_wrap_prose_at_words_and_keep_long_identifiers() {
        assert_eq!(
            wrap_cell("Isolate the loads", 10),
            [(0, "Isolate"), (8, "the loads")]
        );
        assert_eq!(wrap_cell("serial:COM30", 8), [(0, "serial:C"), (8, "OM30")]);
        let text = styled_table(
            ["Endpoint"],
            vec![["serial:COM30".to_owned().into()]],
            false,
            Some(13),
        );
        assert!(text.contains("│ serial:C │\n│ OM30     │"));
        assert!(text.lines().all(|line| width(line) < 13));
    }

    #[test]
    fn empty_device_list_shows_only_the_status_message() {
        let aliases = Aliases::default();
        for concise in [false, true] {
            assert_eq!(
                devices(
                    &[],
                    &aliases,
                    concise,
                    DeviceTable::List,
                    false,
                    &PortUsageMap::new(),
                    None,
                ),
                "No firmware targets detected."
            );
        }
    }

    #[test]
    fn compact_list_shows_platform_endpoints() {
        let mut device = Device::explicit_port(Path::new("/dev/ttyACM0"));
        device.id = "usb:001:1.2".into();
        device.name = "Arduino Due".into();
        let serial_id = "/dev/serial/by-id/usb-Klipper_sam3x8e_0123-if00";
        device.serial_by_id.push(serial_id.into());
        let aliases = Aliases::default();
        let tty_only = Device {
            id: "usb:001:1.3".into(),
            name: "USB Serial".into(),
            ports: vec!["/dev/ttyUSB0".into()],
            ..Device::default()
        };
        let mass_storage = Device {
            volume: Some("/media/RPI-RP2".into()),
            ..Device::default()
        };
        let programmer = Device::explicit_port(Path::new("usb:001:002"));
        let text = devices(
            &[&device, &tty_only, &mass_storage, &programmer],
            &aliases,
            false,
            DeviceTable::List,
            false,
            &PortUsageMap::new(),
            None,
        );
        let cells = |line: usize| {
            text.lines()
                .filter(|line| line.starts_with('│'))
                .nth(line)
                .unwrap()
                .trim_matches('│')
                .split('│')
                .map(str::trim)
                .collect::<Vec<_>>()
        };
        assert_eq!(cells(0), ["Device ID", "Device", "Endpoint"]);
        if cfg!(target_os = "linux") {
            assert!(!text.contains("/dev/tty"));
            assert_eq!(cells(1)[2], serial_id);
            assert_eq!(cells(2)[2], "-");
            assert_eq!(cells(3)[2], "/media/RPI-RP2");
            assert_eq!(cells(4)[2], "usb:001:002");
        } else {
            assert_eq!(cells(1)[2], "/dev/ttyACM0");
            assert_eq!(cells(2)[2], serial_id);
            assert_eq!(cells(3)[2], "/dev/ttyUSB0");
            assert_eq!(cells(4)[2], "/media/RPI-RP2");
            assert_eq!(cells(5)[2], "usb:001:002");
        }
        device.ports.push(serial_id.into());
        assert_eq!(
            devices(
                &[&device],
                &aliases,
                false,
                DeviceTable::List,
                false,
                &PortUsageMap::new(),
                None,
            )
            .matches(serial_id)
            .count(),
            1
        );
        device.ports.pop();
        assert_eq!(
            devices(
                &[&device],
                &aliases,
                true,
                DeviceTable::List,
                false,
                &PortUsageMap::new(),
                None,
            ),
            "usb:001:1.2\t-\t/dev/ttyACM0"
        );
    }

    #[test]
    fn verbose_list_groups_processes_with_their_serial_ports() {
        let serial_id = "/dev/serial/by-id/usb-Arduino_Due_0123-if00";
        let device = Device {
            ports: vec!["/dev/ttyACM0".into(), "/dev/ttyACM1".into()],
            serial_by_id: vec![serial_id.into()],
            board_candidates: vec!["arduino-due".into()],
            ..Device::default()
        };
        let aliases = Aliases::default();
        let text = devices(
            &[&device],
            &aliases,
            false,
            DeviceTable::Verbose,
            false,
            &PortUsageMap::new(),
            None,
        );
        let columns: Vec<_> = text
            .lines()
            .nth(1)
            .unwrap()
            .trim_matches('│')
            .split('│')
            .map(str::trim)
            .collect();
        let mut expected = vec![
            "Device ID",
            "Device",
            "Endpoint",
            "Owner Process",
            "Board profile",
        ];
        if cfg!(target_os = "linux") {
            expected.insert(3, "TTY path");
            let first_row: Vec<_> = text
                .lines()
                .nth(3)
                .unwrap()
                .trim_matches('│')
                .split('│')
                .map(str::trim)
                .collect();
            assert_eq!(first_row[2], serial_id);
            assert_eq!(first_row[3], "/dev/ttyACM0, /dev/ttyACM1");
        }
        assert_eq!(columns, expected);
        assert!(text.contains("arduino-due"));

        let owners = PortUsageMap::from([
            (
                device.ports[0].as_path(),
                PortUsage {
                    owners: vec![Owner {
                        pid: 19,
                        program: "python".into(),
                        klipper: true,
                    }],
                    complete: false,
                },
            ),
            (
                device.ports[1].as_path(),
                PortUsage {
                    owners: vec![Owner {
                        pid: 32,
                        program: "monitor".into(),
                        klipper: false,
                    }],
                    complete: true,
                },
            ),
        ]);
        assert_eq!(
            owner_processes(&device, &owners).text,
            "python (PID 19, /dev/ttyACM0)\nmonitor (PID 32, /dev/ttyACM1)"
        );
        assert_eq!(
            owner_processes(&device, &PortUsageMap::new()).text,
            "Unknown (/dev/ttyACM0)\nUnknown (/dev/ttyACM1)"
        );
        let partial = devices(
            &[&device],
            &aliases,
            false,
            DeviceTable::Verbose,
            false,
            &owners,
            None,
        );
        assert!(partial.contains("python (PID 19"));
        assert_eq!(
            partial.contains("Owner Process lookup was incomplete"),
            cfg!(target_os = "linux")
        );
    }

    #[test]
    fn endpoint_colors_follow_each_port_and_preserve_column_widths() {
        let device = Device {
            ports: ["COM30", "COM31", "COM32", "COM33"]
                .map(PathBuf::from)
                .to_vec(),
            access: vec![crate::devices::AccessIssue {
                transport: AccessTransport::Serial,
                reason: crate::devices::AccessReason::PermissionDenied,
                os_code: None,
                interface: None,
                port: Some("COM32".into()),
                message: String::new(),
                windows_instance: None,
            }],
            ..Device::default()
        };
        let usage = [Some(true), Some(false), None, None];
        let cell = listed_endpoints(&device, false, |path| {
            let index = device.ports.iter().position(|port| port == path).unwrap();
            endpoint_style(&device, path, usage[index])
        });
        let text = styled_table(["Endpoint"], vec![[cell]], true, None);
        assert!(text.contains("\x1b[33mCOM30\x1b[0m, \x1b[32mCOM31\x1b[0m"));
        assert!(text.contains("\x1b[31mCOM32\x1b[0m, COM33"));
        let plain = clap::builder::StyledStr::from(text).to_string();
        let line_width = width(plain.lines().next().unwrap());
        assert!(plain.lines().all(|line| width(line) == line_width));

        let cell = listed_endpoints(&device, false, |_| Some(terminal::KEY));
        let wrapped: Vec<_> = wrap_cell(&cell.text, 4)
            .into_iter()
            .map(|(offset, line)| cell.render(offset, line))
            .collect();
        assert_eq!(&wrapped[..2], ["\x1b[33mCOM3\x1b[0m", "\x1b[33m0\x1b[0m,"]);
    }

    #[test]
    fn table_draws_gray_rules_between_logical_rows() {
        let text = styled_table(
            ["Device", "Port"],
            vec![
                [
                    "First\ncontinued".to_owned().into(),
                    "ACM0".to_owned().into(),
                ],
                ["Second".to_owned().into(), "USB0".to_owned().into()],
            ],
            true,
            None,
        );
        let lines: Vec<_> = text.lines().collect();
        let device_rule = "─".repeat(11);
        let port_rule = "─".repeat(6);
        let expected = if cfg!(target_os = "linux") {
            format!("├\x1b[90m{device_rule}\x1b[0m┼\x1b[90m{port_rule}\x1b[0m┤")
        } else {
            format!("\x1b[90m├{device_rule}┼{port_rule}┤\x1b[0m")
        };
        assert_eq!(lines[2], expected);
        assert!(lines[3].contains("First"));
        assert!(lines[4].contains("continued"));
        assert_eq!(lines[5], lines[2]);
        assert!(lines[6].contains("Second"));
        assert!(lines[7].starts_with('╰'));
    }

    #[test]
    fn device_tables_show_board_profile_ids_and_keep_unknown_profiles_visible() {
        let mega = Device {
            id: "serial:COM30".into(),
            name: "USB Serial Device".into(),
            board_candidates: vec!["arduino-mega-2560".into()],
            ports: vec!["COM30".into()],
            ..Device::default()
        };
        let other = Device::explicit_port(std::path::Path::new("COM31"));
        let aliases = Aliases::default();
        let text = clap::builder::StyledStr::from(devices(
            &[&mega, &other],
            &aliases,
            false,
            DeviceTable::Detect,
            false,
            &PortUsageMap::new(),
            None,
        ))
        .to_string();
        let cells = |line: &str| {
            line.trim_matches('│')
                .split('│')
                .map(|cell| cell.trim().to_owned())
                .collect::<Vec<_>>()
        };
        let mut lines = text.lines();
        let top = lines.next().unwrap();
        assert!(top.starts_with('╭') && top.ends_with('╮'));
        assert_eq!(
            cells(lines.next().unwrap()),
            ["Device ID", "Device", "Endpoint", "Board profile"]
        );
        assert!(lines.next().unwrap().contains('┼'));
        let mega_row = lines.next().unwrap();
        assert_eq!(
            cells(mega_row),
            [
                "serial:COM30",
                "USB Serial Device",
                "COM30",
                "arduino-mega-2560"
            ]
        );
        assert_eq!(width(mega_row), width(top));
        assert!(lines.next().unwrap().contains('┼'));
        assert_eq!(cells(lines.next().unwrap()).last().unwrap(), "-");
        let bottom = lines.next().unwrap();
        assert!(bottom.starts_with('╰') && bottom.ends_with('╯'));
        assert_eq!(
            devices(
                &[&mega, &other],
                &aliases,
                true,
                DeviceTable::Detect,
                false,
                &PortUsageMap::new(),
                None,
            ),
            "serial:COM30\tarduino-mega-2560\tCOM30\nexplicit:COM31\t-\tCOM31"
        );

        let report = IdentityReport {
            device: mega.id.clone(),
            protocol: Protocol::Stk500v2,
            source: "silicon",
            silicon_id: Some("0x1e9801".into()),
            flash_capacity: Some(262144),
            controller_candidates: vec!["atmega2560".into()],
            board_candidates: Vec::new(),
        };
        let text =
            clap::builder::StyledStr::from(identity(&report, &mega, None, false)).to_string();
        assert_eq!(cells(text.lines().nth(1).unwrap()), DEVICE_COLUMNS);
        assert_eq!(cells(text.lines().nth(3).unwrap()), cells(mega_row));
        assert!(text.contains("Identification"));
        assert!(text.contains("0x1e9801"));
    }
}
