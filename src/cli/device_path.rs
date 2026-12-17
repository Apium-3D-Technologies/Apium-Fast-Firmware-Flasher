//! Resolve the application serial path after USB re-enumeration without opening any ports.
use super::*;
use std::time::Instant;

const TIMEOUT: Duration = Duration::from_secs(10);

pub(super) fn wait(location: &str, selected: Option<&Device>, cancel: &Cancel) -> Option<String> {
    let deadline = Instant::now() + TIMEOUT;
    let mut previous = None;
    while !cancel.requested() && Instant::now() < deadline {
        let snapshot = devices::scan().ok();
        let current = snapshot
            .as_deref()
            .and_then(|devices| candidate(std::env::consts::OS, devices, location, selected));
        // The OS may still be removing an old port or adding other interfaces.
        if current.is_some() && current == previous {
            return current;
        }
        previous = current;
        thread::sleep(devices::POLL_INTERVAL);
    }
    None
}

fn candidate(
    platform: &str,
    devices: &[Device],
    location: &str,
    selected: Option<&Device>,
) -> Option<String> {
    // The upload report carries the actual USB location even when FFF waited
    // for a bootloader. The new firmware can change VID, PID, serial and tty.
    let mut matching = devices
        .iter()
        // A debug probe record can mirror the USB device at this location.
        .filter(|d| d.location.as_deref() == Some(location) && !d.id.starts_with("probe:"));
    let device = matching.next()?;
    if matching.next().is_some() || device.boot_protocol.is_some() {
        return None;
    }
    // A multi-port adapter may expose the other port first. Only pin a
    // specific endpoint while the original USB attachment is still present.
    let original = selected.filter(|d| d.same_attachment(device) && d.ports.len() == 1);
    let paths = match platform {
        "linux" => &device.serial_by_id,
        "windows" | "macos" => &device.ports,
        _ => return None,
    };
    let mut matching = paths
        .iter()
        .filter(|path| original.is_none_or(|d| d.matches_port(path)));
    let path = matching.next()?.to_str()?;
    if matching.next().is_some() || path.is_empty() || path.chars().any(char::is_control) {
        return None;
    }
    match platform {
        "windows" => info_target::com_port(path).map(str::to_ascii_uppercase),
        // Device discovery already folds tty.* into cu.* when the callout exists.
        "macos" if path.starts_with("/dev/cu.") || path.starts_with("/dev/tty.") => {
            Some(path.to_owned())
        }
        "linux" => Some(path.to_owned()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(socket: &str, name: &str) -> Device {
        Device {
            id: socket.into(),
            location: Some(socket.into()),
            attachment: name.into(),
            serial_by_id: vec![format!("/dev/serial/by-id/{name}").into()],
            ..Default::default()
        }
    }

    #[test]
    fn path_is_the_last_unwrapped_line_or_the_entire_concise_output() {
        let board = boards::get("arduino-due-native").unwrap();
        let report = flash::Report {
            board: &board.id,
            protocol: Protocol::SamBa,
            device: "usb:1:2".into(),
            firmware: "klipper.bin".into(),
            ranges: vec![],
            verification: Verification::Verified,
            bytes_written: 42,
            addressed_image_sha256: String::new(),
            source_sha256: None,
            evidence: Default::default(),
        };
        let path = format!(
            "/dev/serial/by-id/usb-Klipper_sam3x8e_{}-if00",
            "0123456789".repeat(14)
        );
        let summary = |concise, link| flash_summary(&report, board, "Uploaded", concise, link);
        assert_eq!(summary(true, Some(path.clone())), path);
        assert_eq!(
            summary(false, Some(path.clone())),
            format!("{}\n{path}", summary(false, None))
        );
        assert!(summary(true, None).contains("klipper.bin"));
    }

    #[test]
    fn follows_the_usb_socket_across_firmware_changes() {
        let old = device("usb:1:2", "old");
        let mut new = device("usb:1:2", "usb-Klipper_sam3x8e_0123-if00");
        new.vid = Some(0x1d50);
        new.serial = Some("0123".into());
        let other = device("usb:1:3", "other");
        assert_eq!(
            candidate("linux", &[other.clone(), new.clone()], &old.id, Some(&old)).as_deref(),
            Some("/dev/serial/by-id/usb-Klipper_sam3x8e_0123-if00")
        );
        assert!(candidate("linux", &[other], &old.id, Some(&old)).is_none());
        assert!(candidate("linux", &[new.clone(), old.clone()], &old.id, None).is_none());
        new.boot_protocol = Some(Protocol::SamBa);
        assert!(candidate("linux", &[new], &old.id, None).is_none());
    }

    #[test]
    fn ambiguous_links_require_the_original_interface() {
        let mut d = device("usb:1:2", "usb-bridge-if00");
        d.serial_by_id
            .push("/dev/serial/by-id/usb-bridge-if01".into());
        let mut selected = d.clone();
        selected.ports.push(d.serial_by_id[1].clone());
        let resolve =
            |d: &Device, target| candidate("linux", std::slice::from_ref(d), &d.id, target);
        let mut partial = d.clone();
        partial.serial_by_id.pop();
        assert!(resolve(&partial, Some(&selected)).is_none());
        assert!(resolve(&d, None).is_none());
        assert_eq!(
            resolve(&d, Some(&selected)).as_deref(),
            Some("/dev/serial/by-id/usb-bridge-if01")
        );
        d.attachment = "reconnected".into();
        assert!(resolve(&d, Some(&selected)).is_none());
        d.serial_by_id.clear();
        assert!(resolve(&d, Some(&selected)).is_none());
    }

    #[test]
    fn native_paths_follow_the_application_across_reenumeration() {
        for (platform, old_port, port, expected) in [
            ("windows", "COM4", "com27", "COM27"),
            ("windows", "COM4", r"\\.\COM18", "COM18"),
            (
                "macos",
                "/dev/cu.usbmodem01",
                "/dev/cu.usbmodem42",
                "/dev/cu.usbmodem42",
            ),
            (
                "macos",
                "/dev/tty.usbmodem01",
                "/dev/tty.usbmodem02",
                "/dev/tty.usbmodem02",
            ),
        ] {
            let mut selected = device("usb:1:2", "boot");
            selected.ports = vec![old_port.into()];
            let mut current = device("usb:1:2", "app");
            current.ports = vec![port.into()];
            let mut other = device("usb:1:3", "other");
            other.ports = vec![old_port.into()];
            let resolve =
                |snapshot: &[Device]| candidate(platform, snapshot, &selected.id, Some(&selected));
            assert_eq!(
                resolve(&[other.clone(), current.clone()]).as_deref(),
                Some(expected)
            );
            assert!(resolve(&[other]).is_none());
            current.boot_protocol = Some(Protocol::SamBa);
            assert!(resolve(&[current.clone()]).is_none());
            current.boot_protocol = None;
            current.ports.push(old_port.into());
            assert!(resolve(&[current.clone()]).is_none());
            current.attachment.clone_from(&selected.attachment);
            assert_eq!(resolve(&[current]).as_deref(), Some(old_port));
        }
    }

    #[test]
    fn missing_or_invalid_native_endpoints_are_never_printed() {
        let mut d = device("usb:1:2", "app");
        for (platform, path) in [
            ("windows", "COMx"),
            ("macos", "/dev/cu.port\nextra"),
            ("macos", "usb:123"),
        ] {
            d.ports.clear();
            assert!(candidate(platform, std::slice::from_ref(&d), &d.id, None).is_none());
            d.ports.push(path.into());
            assert!(candidate(platform, std::slice::from_ref(&d), &d.id, None).is_none());
        }
    }
}
