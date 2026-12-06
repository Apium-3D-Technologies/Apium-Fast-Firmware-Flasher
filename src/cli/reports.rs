use crate::{
    aliases::Aliases,
    boards::Board,
    devices::Device,
    firmware::Range,
    flash::{
        EraseCheck, FlashCheck, IdentityReport,
        mcu_info::{Reading, Report, display_value, field_label},
    },
};
use std::{
    fmt::Write,
    io::{self, IsTerminal},
    path::{Path, PathBuf},
};

use super::terminal::{self, TITLE};

const DEVICE_COLUMNS: [&str; 4] = ["Device ID", "Device", "Endpoint", "Board profile"];

pub(super) fn devices(
    devices: &[&Device],
    aliases: &Aliases,
    concise: bool,
    separate_tty: bool,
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
        (
            device,
            device.id.clone(),
            display_cell(name),
            display_cell(device.board_candidates.join(", ")),
        )
    });
    let mut text = if separate_tty {
        table(
            ["Device ID", "Device", "TTY", "Endpoint", "Board profile"],
            rows.map(|(device, id, name, profile)| {
                let (tty, endpoint) = linux_listed_endpoints(device);
                [id, name, tty, endpoint, profile]
            })
            .collect(),
        )
    } else {
        table(
            DEVICE_COLUMNS,
            rows.map(|(device, id, name, profile)| [id, name, listed_endpoints(device), profile])
                .collect(),
        )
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
    text
}

fn listed_endpoints(device: &Device) -> String {
    let mut paths = endpoints(device);
    for path in &device.serial_by_id {
        if !device.ports.contains(path) {
            let _ = write!(paths, "\n{}", clean_cell(&path.to_string_lossy()));
        }
    }
    paths
}

fn linux_listed_endpoints(device: &Device) -> (String, String) {
    let (tty, mut other): (Vec<_>, Vec<_>) = device.ports.iter().partition(|path| {
        path.parent() == Some(Path::new("/dev"))
            && path
                .file_name()
                .is_some_and(|name| name.as_encoded_bytes().starts_with(b"tty"))
    });
    other.extend(device.volume.iter());
    other.extend(
        device
            .serial_by_id
            .iter()
            .filter(|path| !device.ports.contains(path)),
    );
    let cell = |paths: Vec<&PathBuf>| {
        display_cell(
            paths
                .into_iter()
                .map(|path| clean_cell(&path.to_string_lossy()))
                .collect::<Vec<_>>()
                .join("\n"),
        )
    };
    (cell(tty), cell(other))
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

pub(super) fn table<const COLUMNS: usize>(
    headers: [&str; COLUMNS],
    rows: Vec<[String; COLUMNS]>,
) -> String {
    let rows: Vec<_> = rows
        .into_iter()
        .map(|row| {
            row.map(|cell| {
                cell.split('\n')
                    .map(clean_cell)
                    .collect::<Vec<_>>()
                    .join("\n")
            })
        })
        .collect();
    let minimum = headers.map(width);
    let mut widths: [usize; COLUMNS] = std::array::from_fn(|column| {
        rows.iter()
            .flat_map(|row| row[column].split('\n').map(width))
            .fold(minimum[column], usize::max)
    });
    if io::stdout().is_terminal()
        && let Ok((columns, _)) = crossterm::terminal::size()
    {
        let available = usize::from(columns).saturating_sub(COLUMNS * 3 + 2);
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
    let rule = |left: char, joint: char, right: char| {
        let mut line = String::new();
        line.push(left);
        for (index, width) in widths.iter().enumerate() {
            if index > 0 {
                line.push(joint);
            }
            line.extend(std::iter::repeat_n('─', width + 2));
        }
        line.push(right);
        line
    };
    let format_row = |text: &mut String, cells: [&str; COLUMNS], bold: bool| {
        text.push_str("\n│");
        for (cell, column_width) in cells.into_iter().zip(widths) {
            let padding = column_width.saturating_sub(width(cell));
            let cell = terminal::highlight(cell, TITLE, bold);
            let _ = write!(text, " {cell}{:padding$} │", "");
        }
    };
    let rich = terminal::rich_output(false);
    let mut text = rule('╭', '┬', '╮');
    format_row(&mut text, headers, rich);
    let _ = write!(text, "\n{}", rule('├', '┼', '┤'));
    for row in rows {
        let mut columns = std::array::from_fn::<_, COLUMNS, _>(|i| {
            row[i]
                .split('\n')
                .flat_map(move |line| wrap_cell(line, widths[i]))
        });
        loop {
            let cells = std::array::from_fn(|i| columns[i].next());
            if cells.iter().all(Option::is_none) {
                break;
            }
            format_row(&mut text, cells.map(Option::unwrap_or_default), false);
        }
    }
    let _ = write!(text, "\n{}", rule('╰', '┴', '╯'));
    text
}

fn wrap_cell(mut text: &str, limit: usize) -> Vec<&str> {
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
        lines.push(&text[..split]);
        text = text[split..].trim_start_matches(' ');
    }
    lines.push(text);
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
    let rows = rows
        .iter()
        .map(|(label, value)| [label.as_ref().to_owned(), value.as_ref().to_owned()])
        .collect();
    table(["Field", title], rows)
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
    let rows: Vec<_> = lines.map(|line| [line.to_owned()]).collect();
    if !rows.is_empty() {
        let _ = write!(text, "\n\n{}", table([title], rows));
    }
}

pub(crate) fn info(report: &Report) -> String {
    let connection: Vec<_> = report.connection_fields().collect();
    let mut text = fields("Connection", &connection);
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
    text.push_str(&fields("Chip readings", &readings));
    notes(&mut text, "Notes", report.notices());
    notes(&mut text, "Restart", report.restart_hint().into_iter());
    text
}

pub(super) fn info_concise(report: &Report) -> String {
    let mut lines: Vec<_> = report
        .connection_fields()
        .filter(|(label, _)| matches!(*label, "Device" | "Transport" | "Selected profile"))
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
    fields(
        &board.name,
        &[
            ("Profile", board.id.to_string()),
            ("MCU", board.mcu.to_string()),
            ("Protocol", board.protocol.name().to_owned()),
            ("Default erase mode", format!("{:?}", board.erase_default)),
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
    ranges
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
        ("Protocol", check.protocol.name().to_owned()),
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
    use crate::boards::Protocol;

    #[test]
    fn narrow_tables_wrap_prose_at_words_and_keep_long_identifiers() {
        assert_eq!(wrap_cell("Isolate the loads", 10), ["Isolate", "the loads"]);
        assert_eq!(wrap_cell("serial:COM30", 8).concat(), "serial:COM30");
    }

    #[test]
    fn empty_device_list_shows_only_the_status_message() {
        let aliases = Aliases::default();
        for concise in [false, true] {
            assert_eq!(
                devices(&[], &aliases, concise, false),
                "No firmware targets detected."
            );
        }
    }

    #[test]
    fn linux_device_table_shows_tty_ports_in_their_own_column() {
        let mut device = Device::explicit_port(Path::new("/dev/ttyACM0"));
        let serial_id = "/dev/serial/by-id/usb-Klipper_sam3x8e_0123-if00";
        device.serial_by_id.push(serial_id.into());
        let aliases = Aliases::default();
        let tty_only = Device::explicit_port(Path::new("/dev/ttyUSB0"));
        let mass_storage = Device {
            volume: Some("/media/RPI-RP2".into()),
            ..Device::default()
        };
        let text = devices(&[&device, &tty_only, &mass_storage], &aliases, false, true);
        let cells = |line: usize| {
            text.lines()
                .nth(line)
                .unwrap()
                .trim_matches('│')
                .split('│')
                .map(str::trim)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            cells(1),
            ["Device ID", "Device", "TTY", "Endpoint", "Board profile"]
        );
        assert_eq!(cells(3)[2..4], ["/dev/ttyACM0", serial_id]);
        assert_eq!(cells(4)[2..4], ["/dev/ttyUSB0", "-"]);
        assert_eq!(cells(5)[2..4], ["-", "/media/RPI-RP2"]);
        device.ports.push(serial_id.into());
        assert_eq!(
            devices(&[&device], &aliases, false, true)
                .matches(serial_id)
                .count(),
            1
        );
        device.ports.pop();
        assert_eq!(
            devices(&[&device], &aliases, true, true),
            "explicit:/dev/ttyACM0\t-\t/dev/ttyACM0"
        );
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
        let text =
            clap::builder::StyledStr::from(devices(&[&mega, &other], &aliases, false, false))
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
        assert_eq!(cells(lines.next().unwrap()).last().unwrap(), "-");
        let bottom = lines.next().unwrap();
        assert!(bottom.starts_with('╰') && bottom.ends_with('╯'));
        assert_eq!(
            devices(&[&mega, &other], &aliases, true, false),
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
