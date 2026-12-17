use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use anyhow::{Result, bail, ensure};

use crate::{
    aliases::Aliases,
    boards::{self, Board, Protocol},
    detection::{self, Operation},
    devices::Device,
    flash,
};

const EXACT: u8 = 104;
const FOLDED: u8 = 103;
const SUFFIX: u8 = 102;
const FOLDED_SUFFIX: u8 = 101;
const MIN_SIMILARITY: u8 = 75;
const MIN_LEAD: u8 = 8;

pub(super) fn board_by_id(query: &str) -> Option<&'static Board> {
    boards::get(query).ok()
}

pub(super) fn select_only(
    devices: &[Device],
    protocol: Option<Protocol>,
    allow_reset: bool,
) -> Result<Device> {
    let candidates: Vec<_> = devices
        .iter()
        .filter(|device| {
            let transport = protocol.or_else(|| flash::mcu_info::transport(device, None));
            detection::availability(device, Operation::McuInfo).is_ok()
                && transport.is_some_and(|transport| {
                    device.protocol_access_issue(transport).is_none()
                        && (allow_reset || flash::mcu_info::supports_no_reset(device, transport))
                        && (matches!(
                            transport,
                            Protocol::Picoboot
                                | Protocol::Stm32Dfu
                                | Protocol::ArduinoDfu
                                | Protocol::Swd
                                | Protocol::Jtag
                        ) || device.ports.len() == 1)
                })
        })
        .collect();
    match candidates.as_slice() {
        [device] => Ok((*device).clone()),
        [] => bail!(
            "No readable MCU was identified. Run `fff list` and select a device or board profile."
        ),
        _ => bail!(
            "Several devices can be read: {}. Select a board or native device path.",
            candidates
                .iter()
                .map(|device| describe(device))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

pub(super) fn select_for_operation(
    query: &str,
    devices: &[Device],
    aliases: &Aliases,
    board: Option<&Board>,
) -> Result<Device> {
    match select(query, devices, aliases, false, board, None) {
        Err(error) if error.is::<NoMatch>() => {
            if let Ok(candidate) = select(query, devices, aliases, true, board, None) {
                bail!(
                    "No exact match for {query}. Did you mean {}? Select its exact ID or port.",
                    describe(&candidate)
                );
            }
            bail!(
                "No connected device matches {query}. Run fff list and select an exact ID or port."
            );
        }
        result => result,
    }
}

#[derive(Debug, thiserror::Error)]
#[error("No connected device matches `{0}`. Run `fff list` or `fff boards`, or try --auto.")]
struct NoMatch(String);

pub(super) fn select(
    query: &str,
    devices: &[Device],
    aliases: &Aliases,
    auto: bool,
    board: Option<&Board>,
    protocol: Option<Protocol>,
) -> Result<Device> {
    let query = query.trim();
    ensure!(!query.is_empty(), "Specify a board, device path, or alias");
    let query_path = Path::new(query);
    let links = native_links();
    let mut matches = Matches::default();
    for device in devices.iter().filter(|device| super::relevant(device)) {
        // A FFF ID selects the physical device. A native port path also selects the endpoint.
        matches.record(exact_score(query, &device.id), device.clone());
        if auto {
            let score = std::iter::once(device.name.as_str())
                .chain(
                    device
                        .board_candidates
                        .iter()
                        .filter_map(|id| board_by_id(id))
                        .flat_map(|board| [board.id.as_str(), board.name.as_str()]),
                )
                .map(|label| similar_score(query, label))
                .max()
                .unwrap_or(0);
            matches.record(score, device.clone());
        }
        if let Some(volume) = &device.volume {
            matches.record(
                path_score(query, &volume.to_string_lossy(), auto),
                device.clone(),
            );
        }
        for port in &device.ports {
            let mut score = path_score(query, &port.to_string_lossy(), auto);
            if cfg!(unix) && query_path.is_absolute() && device_path_eq(query_path, port) {
                score = score.max(FOLDED);
            }
            for (link, destination) in &links {
                if port == destination || port == link || device_path_eq(port, destination) {
                    score = score.max(path_score(query, &link.to_string_lossy(), auto));
                }
            }
            if score != 0 {
                let mut selected = device.clone();
                selected.ports = vec![port.clone()];
                matches.record(score, selected);
            }
        }
    }
    let mut alias_error = None;
    // A native Windows port selector always addresses that COM port.
    for name in aliases.aliases.keys().filter(|_| com_port(query).is_none()) {
        let exact = exact_score(query, name);
        let score = if exact == 0 && auto {
            similar_score(query, name)
        } else {
            exact
        };
        if score == 0 {
            continue;
        }
        match aliases.resolve_endpoint(name, devices) {
            Ok(device) => matches.record(score, device),
            Err(error) if exact != 0 => alias_error = Some(error),
            Err(_) => {}
        }
    }
    if let Some(error) = alias_error {
        return Err(error);
    }
    if let Some(device) = matches.finish(query)? {
        return Ok(device);
    }
    // Built-in UARTs can lack USB metadata and are not listed by passive USB detection.
    #[cfg(unix)]
    if (board.is_some() || protocol.is_some()) && is_explicit_serial_path(query_path) {
        return Ok(Device::explicit_port(query_path));
    }
    let _ = (board, protocol);
    if auto {
        bail!(
            "No high-confidence match for `{query}`. Run `fff list` or `fff boards` and use an exact selector."
        );
    }
    Err(NoMatch(query.to_owned()).into())
}

#[derive(Default)]
struct Matches(BTreeMap<(String, Vec<PathBuf>), (u8, Device)>);

impl Matches {
    fn record(&mut self, score: u8, target: Device) {
        if score == 0 {
            return;
        }
        let key = (target.id.clone(), target.ports.clone());
        if self
            .0
            .get(&key)
            .is_none_or(|(previous, _)| score > *previous)
        {
            self.0.insert(key, (score, target));
        }
    }

    fn finish(self, query: &str) -> Result<Option<Device>> {
        let Some(best) = self.0.values().map(|(score, _)| *score).max() else {
            return Ok(None);
        };
        let mut close: Vec<_> = self
            .0
            .into_values()
            .filter(|(score, _)| *score == best || (best <= 100 && best - *score < MIN_LEAD))
            .collect();
        if close.len() == 1 {
            return Ok(close.pop().map(|(_, device)| device));
        }
        close.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
        bail!(
            "Ambiguous match for `{query}`: {}. Select an exact device ID or port.",
            close
                .iter()
                .map(|(_, device)| describe(device))
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
}

fn describe(device: &Device) -> String {
    match device.ports.as_slice() {
        [port] => format!("{} ({}, {})", device.name, device.id, port.display()),
        _ => format!("{} ({})", device.name, device.id),
    }
}

fn same_text(left: &str, right: &str) -> bool {
    left.eq_ignore_ascii_case(right)
        || (!(left.is_ascii() && right.is_ascii()) && left.to_lowercase() == right.to_lowercase())
}

fn exact_score(query: &str, candidate: &str) -> u8 {
    if query == candidate {
        EXACT
    } else if same_text(query, candidate) {
        FOLDED
    } else {
        0
    }
}

pub(super) fn serial_port(query: &str) -> Option<PathBuf> {
    if cfg!(windows) {
        return com_port(query).map(PathBuf::from);
    }
    let device = query.strip_prefix("/dev/")?;
    let serial =
        device.starts_with("tty") || device.starts_with("cu.") || device.starts_with("serial/");
    (serial
        && !device
            .split('/')
            .any(|part| matches!(part, "" | "." | "..")))
    .then(|| query.into())
}

pub(super) fn com_port(path: &str) -> Option<&str> {
    let path = path
        .strip_prefix("\\\\.\\")
        .or_else(|| path.strip_prefix("\\\\?\\"))
        .unwrap_or(path);
    let path = path.strip_suffix(':').unwrap_or(path);
    let (prefix, number) = path.split_at_checked(3)?;
    (prefix.eq_ignore_ascii_case("COM")
        && !number.is_empty()
        && number.bytes().all(|b| b.is_ascii_digit()))
    .then_some(path)
}

fn path_score(query: &str, candidate: &str, auto: bool) -> u8 {
    let score = exact_score(query, candidate);
    if score != 0 {
        return score;
    }
    if let (Some(query), Some(candidate)) = (com_port(query), com_port(candidate)) {
        return if same_text(query, candidate) {
            FOLDED
        } else {
            0
        };
    }
    let query = query.replace('\\', "/");
    let candidate = candidate.replace('\\', "/");
    let query = query.trim_end_matches('/');
    let candidate = candidate.trim_end_matches('/');
    if same_text(query, candidate) {
        return FOLDED;
    }
    let (query_parent, query_name) = query.rsplit_once('/').unwrap_or(("", query));
    let (candidate_parent, candidate_name) = candidate.rsplit_once('/').unwrap_or(("", candidate));
    let parent_matches = if query.starts_with('/') {
        same_text(query_parent, candidate_parent)
    } else {
        query_parent.is_empty() || trailing_components(query_parent, candidate_parent)
    };
    if !parent_matches {
        return 0;
    }
    if query_name == candidate_name {
        return SUFFIX;
    }
    if same_text(query_name, candidate_name) {
        return FOLDED_SUFFIX;
    }
    if candidate_parent == "/dev"
        && let Some(candidate) = mac_callout_name(candidate_name)
        && same_text(
            mac_callout_name(query_name).unwrap_or(query_name),
            candidate,
        )
    {
        return FOLDED_SUFFIX;
    }
    if auto {
        similar_score(query_name, candidate_name)
    } else {
        0
    }
}

fn trailing_components(query: &str, candidate: &str) -> bool {
    let mut components = candidate.rsplit('/');
    query.rsplit('/').all(|segment| {
        components
            .next()
            .is_some_and(|actual| same_text(segment, actual))
    })
}

fn mac_callout_name(name: &str) -> Option<&str> {
    let (prefix, suffix) = name.split_once('.')?;
    (prefix.eq_ignore_ascii_case("cu") || prefix.eq_ignore_ascii_case("tty")).then_some(suffix)
}

fn similar_score(query: &str, candidate: &str) -> u8 {
    if query.contains(['/', '\\', ':']) || query.len() > 256 || candidate.len() > 256 {
        return 0;
    }
    let normalize = |text: &str| {
        text.to_lowercase()
            .chars()
            .map(|ch| {
                if ch.is_whitespace() || ch == '_' {
                    '-'
                } else {
                    ch
                }
            })
            .collect::<Vec<_>>()
    };
    // Keep numeric identifiers such as COM and MCU model numbers literal.
    let numbers = |text: &str| {
        text.split(|ch: char| !ch.is_ascii_digit())
            .filter(|number| !number.is_empty())
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    if numbers(query) != numbers(candidate) {
        return 0;
    }
    let query = normalize(query);
    let candidate = normalize(candidate);
    if query == candidate {
        return 100;
    }
    let length = query.len().max(candidate.len());
    if length < 4 || query.len() < 3 {
        return 0;
    }
    let distance = edit_distance(&query, &candidate);
    let score = 100 * (length - distance) / length;
    if distance <= if length < 9 { 1 } else { 2 } && score >= usize::from(MIN_SIMILARITY) {
        score as u8
    } else {
        0
    }
}

fn edit_distance(query: &[char], candidate: &[char]) -> usize {
    let mut previous: Vec<_> = (0..=candidate.len()).collect();
    let mut older = previous.clone();
    let mut row = vec![0; previous.len()];
    for (i, &left) in query.iter().enumerate() {
        row[0] = i + 1;
        for (j, &right) in candidate.iter().enumerate() {
            row[j + 1] = (previous[j + 1] + 1)
                .min(row[j] + 1)
                .min(previous[j] + usize::from(left != right));
            if i > 0 && j > 0 && query[i - 1] == right && left == candidate[j - 1] {
                row[j + 1] = row[j + 1].min(older[j - 1] + 1);
            }
        }
        std::mem::swap(&mut older, &mut previous);
        std::mem::swap(&mut previous, &mut row);
    }
    previous[candidate.len()]
}

fn device_path_eq(first: &Path, second: &Path) -> bool {
    cfg!(unix)
        && std::fs::canonicalize(first)
            .ok()
            .zip(std::fs::canonicalize(second).ok())
            .is_some_and(|(first, second)| first == second)
}

#[cfg(unix)]
fn is_explicit_serial_path(path: &Path) -> bool {
    use std::os::unix::fs::FileTypeExt;
    path.is_absolute()
        && path.starts_with("/dev")
        && path.canonicalize().ok().is_some_and(|endpoint| {
            endpoint
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("tty") || name.starts_with("cu."))
                && endpoint
                    .metadata()
                    .is_ok_and(|metadata| metadata.file_type().is_char_device())
        })
}

fn native_links() -> Vec<(PathBuf, PathBuf)> {
    if !cfg!(target_os = "linux") {
        return Vec::new();
    }
    [
        "/dev/serial/by-id",
        "/dev/serial/by-path",
        "/dev/serial/by-fff",
    ]
    .into_iter()
    .filter_map(|directory| std::fs::read_dir(directory).ok())
    .flatten()
    .filter_map(|entry| {
        let path = entry.ok()?.path();
        let destination = path.canonicalize().ok()?;
        Some((path, destination))
    })
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn serial(id: &str, profile: &str, ports: &[&str]) -> Device {
        Device {
            id: id.into(),
            name: profile.into(),
            board_candidates: vec![profile.into()],
            ports: ports.iter().map(PathBuf::from).collect(),
            ..Device::default()
        }
    }

    fn lookup(query: &str, devices: &[Device], auto: bool) -> Result<Device> {
        select(query, devices, &Aliases::default(), auto, None, None)
    }

    #[test]
    fn exact_board_ids_are_case_insensitive_without_accepting_typos() {
        assert_eq!(board_by_id("ArDuInO-uNo-R3").unwrap().id, "arduino-uno-r3");
        assert!(board_by_id("arduino-uno-r2").is_none());
        assert!(board_by_id("uno-r3").is_none());
    }

    #[test]
    fn reconnect_only_accepts_native_serial_paths_as_missing_ports() {
        let port = if cfg!(windows) {
            "COM21"
        } else {
            "/dev/ttyACM0"
        };
        assert_eq!(serial_port(port), Some(PathBuf::from(port)));
        for query in [
            "workbench",
            "pico",
            "usb:123",
            "/dev/serial/../disk",
            "COM21-extra",
        ] {
            assert!(serial_port(query).is_none());
        }
    }

    #[test]
    fn paths_match_case_and_native_port_forms() {
        let windows = serial("usb:win", "esp8266", &["COM33"]);
        let linux = serial(
            "usb:linux",
            "arduino-uno-r3",
            &["/dev/ttyACM0", "/dev/serial/by-id/usb-Uno-if00"],
        );
        let mac = serial("usb:mac", "arduino-leonardo", &["/dev/cu.usbmodem1101"]);
        for (query, expected) in [
            ("com33", "COM33"),
            (r"\\.\com33", "COM33"),
            (r"\\?\COM33", "COM33"),
            ("com33:", "COM33"),
            ("dev/TTYacm0", "/dev/ttyACM0"),
            (
                "serial/by-id/usb-uno-if00",
                "/dev/serial/by-id/usb-Uno-if00",
            ),
            ("by-id/usb-Uno-if00", "/dev/serial/by-id/usb-Uno-if00"),
            ("usb-Uno-if00", "/dev/serial/by-id/usb-Uno-if00"),
            ("/DEV/cu.USBMODEM1101", "/dev/cu.usbmodem1101"),
            ("/dev/tty.usbmodem1101", "/dev/cu.usbmodem1101"),
            ("USBmodem1101", "/dev/cu.usbmodem1101"),
        ] {
            assert_eq!(
                lookup(query, &[windows.clone(), linux.clone(), mac.clone()], false)
                    .unwrap()
                    .ports,
                [PathBuf::from(expected)],
                "{query}"
            );
        }
        assert!(lookup("/unrelated/ttyACM0", std::slice::from_ref(&linux), false).is_err());
        assert!(lookup("/ttyACM0", &[linux], false).is_err());
    }

    #[test]
    fn ambiguity_lists_exact_endpoints_and_does_not_fall_back_to_auto() {
        let first = serial("usb:first", "arduino-uno-r3", &["/dev/serial/by-id/probe"]);
        let second = serial("usb:second", "arduino-mega", &["/dev/serial/by-path/probe"]);
        let error = lookup("PROBE", &[first, second], true)
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("Ambiguous match")
                && error.contains("usb:first")
                && error.contains("usb:second")
        );
    }

    #[test]
    fn auto_accepts_clear_typos_and_rejects_changed_digits_and_close_competitors() {
        let uno = serial("usb:uno", "arduino-uno-r3", &["COM33"]);
        let mega = serial("usb:mega", "arduino-mega", &["COM34"]);
        assert!(lookup("arudino-uno-r3", &[uno.clone(), mega.clone()], false).is_err());
        assert_eq!(
            lookup("arudino-uno-r3", &[uno.clone(), mega], true)
                .unwrap()
                .id,
            uno.id
        );
        assert!(
            lookup("arduino-uno-r2", std::slice::from_ref(&uno), true)
                .unwrap_err()
                .to_string()
                .contains("No high-confidence match")
        );
        assert!(lookup("COM32", &[uno], true).is_err());
        let first = serial("usb:one", "benchsensor", &["COM36"]);
        let second = serial("usb:two", "benchsensar", &["COM37"]);
        let error = lookup("benchsensir", &[first, second], true)
            .unwrap_err()
            .to_string();
        assert!(error.contains("Ambiguous match"));
    }

    #[test]
    fn auto_without_a_query_requires_one_readable_endpoint() {
        let uno = serial("usb:uno", "arduino-uno-r3", &["COM33"]);
        let mega = serial("usb:mega", "arduino-mega-2560", &["COM34"]);
        assert_eq!(
            select_only(std::slice::from_ref(&uno), None, true)
                .unwrap()
                .id,
            uno.id
        );
        assert!(
            select_only(&[uno.clone(), mega], None, true)
                .unwrap_err()
                .to_string()
                .contains("Several devices")
        );
        let pico = Device {
            id: "usb:pico".into(),
            vid: Some(0x2e8a),
            pid: Some(3),
            boot_protocol: Some(Protocol::Uf2),
            ..Device::default()
        };
        assert_eq!(
            select_only(&[uno, pico], None, false).unwrap().id,
            "usb:pico"
        );
    }

    #[test]
    fn aliases_are_case_insensitive_and_keep_the_saved_interface() {
        use crate::aliases::Binding;
        let mut device = serial("usb:board", "arduino-uno-r3", &["COM21", "COM22"]);
        device.vid = Some(1);
        device.pid = Some(2);
        device.serial = Some("unique".into());
        device.interfaces.insert("COM21".into(), 1);
        device.interfaces.insert("COM22".into(), 2);
        let mut aliases = Aliases::default();
        let binding = Binding::Hardware {
            vid: 1,
            pid: 2,
            serial: "unique".into(),
            interface: Some(2),
        };
        aliases.aliases.insert("workbench".into(), binding.clone());
        aliases.aliases.insert("com21".into(), binding);
        let devices = [device];
        let selected = select("WorkBench", &devices, &aliases, false, None, None).unwrap();
        assert_eq!(selected.ports, [PathBuf::from("COM22")]);
        let selected = select("com21", &devices, &aliases, false, None, None).unwrap();
        assert_eq!(selected.ports, [PathBuf::from("COM21")]);
    }
}
