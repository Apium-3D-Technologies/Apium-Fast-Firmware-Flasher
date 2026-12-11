//! Passive capabilities. USB identity is evidence, never a chip readback.
use crate::{
    boards::{self, Board, Protocol, Reset},
    devices::{AccessTransport, Device},
};
use serde::Serialize;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BootEntry {
    Ready,
    Touch1200,
    UpdiTouch,
    PicoReset,
    EspReset,
    DueErase,
    DueRomTouch,
    Manual,
    Unsupported,
}

#[derive(Debug, Serialize)]
pub struct Capabilities {
    pub platform: &'static str,
    pub connection: &'static str,
    pub board: Option<String>,
    pub controllers: Vec<String>,
    pub firmware_reported_controller: Option<String>,
    pub flash: bool,
    pub monitor: bool,
    pub bootloader: BootEntry,
    pub rename: bool,
    pub identity: &'static str,
}

pub fn board(device: &Device) -> Option<&'static Board> {
    let [id] = device.board_candidates.as_slice() else {
        return None;
    };
    boards::get(id)
        .ok()
        .filter(|board| device.compatible(board))
}

pub(crate) fn firmware_reported_controller(device: &Device) -> Option<&'static str> {
    klipper_usb_controller(device.vid, device.pid, Some(&device.name))
}

pub(crate) fn klipper_usb_controller(
    vid: Option<u16>,
    pid: Option<u16>,
    product: Option<&str>,
) -> Option<&'static str> {
    if (vid, pid) != (Some(0x1d50), Some(0x614e)) {
        return None;
    }
    // Klipper's default USB product is the MCU name. Custom products may retain it as a suffix.
    let name = product?.trim().rsplit(['_', '-', ' ']).next()?;
    crate::controllers::get(&name.to_ascii_lowercase())
        .ok()
        .map(|controller| controller.id.as_str())
}

pub(crate) fn klipper_due_native(device: &Device) -> bool {
    firmware_reported_controller(device) == Some("sam3x8e")
        && device.usb_manufacturer.as_deref() == Some("Klipper")
        && device.location.is_some()
        && device.boot_protocol.is_none()
        && device.ports.len() == 1
}

pub(crate) fn is_pico_ssr_control(device: &Device) -> bool {
    (device.vid, device.pid) == (Some(0x2e8a), Some(0x000a)) && device.name == "Pico SSR Control"
}

/// A ROM-only operation needs the controller family, not the board's flash layout.
pub(crate) fn pico_rom_profile(device: &Device) -> Option<&'static Board> {
    if device.boot_ready(Protocol::Picoboot) {
        let id = if device.pid == Some(0x000f) {
            "pico-2"
        } else {
            "pico"
        };
        return boards::get(id).ok();
    }
    let id = match device.klipper_pico_controller() {
        Some("rp2040") => "pico",
        Some("rp2350") => "pico-2",
        _ if is_pico_ssr_control(device) => "pico",
        _ => return None,
    };
    boards::get(id)
        .ok()
        .filter(|board| device.can_restart_into_uf2(board))
}

pub(crate) fn processor(device: &Device) -> Option<(&'static str, &'static str)> {
    firmware_reported_controller(device)
        .map(|mcu| (mcu, "USB firmware"))
        .or_else(|| board(device).map(|board| (board.mcu.as_str(), "USB profile")))
}

/// Choose the same transport for both frontends. UF2 copying is an explicit choice.
pub fn transport(board: &Board, device: Option<&Device>, requested: Option<Protocol>) -> Protocol {
    requested.unwrap_or_else(|| {
        if device.is_some_and(|d| d.id.starts_with("programmer:"))
            && board.supports(Protocol::AvrProgrammer)
        {
            Protocol::AvrProgrammer
        } else if device.is_some_and(|d| d.id.starts_with("probe:"))
            && board.supports(Protocol::Swd)
        {
            Protocol::Swd
        } else if board.supports(Protocol::Picoboot) {
            Protocol::Picoboot
        } else {
            device
                .and_then(|d| d.boot_protocol)
                .filter(|&p| board.supports(p))
                .unwrap_or(board.protocol)
        }
    })
}

/// Only the versioned FFF fixture promises a non-erasing Native USB handover.
pub(crate) fn due_read_transition(device: &Device) -> bool {
    device.vid == Some(0x1209)
        && device.pid == Some(0x0001)
        && device.usb_revision == Some(0x0102)
        && device.name == "FFF Arduino Due Blink"
        && device
            .board_candidates
            .iter()
            .any(|id| id == "arduino-due-native")
        && device.ports.len() == 1
        && device.location.is_some()
}

pub fn boot_entry(device: &Device, board: &Board) -> BootEntry {
    if device.boot_ready(board.protocol)
        || (board.supports(Protocol::Picoboot) && device.boot_ready(Protocol::Picoboot))
    {
        return BootEntry::Ready;
    }
    if device.can_pico_reset(board) {
        return BootEntry::PicoReset;
    }
    if device.can_klipper_bootsel(board) {
        return BootEntry::Touch1200;
    }
    if board.protocol == Protocol::Esp
        && device.ports.len() == 1
        && device.compatible_protocol(board, Protocol::Esp)
    {
        return BootEntry::EspReset;
    }
    if board.protocol == Protocol::Jtag2Updi
        && board.reset == Reset::Touch1200
        && device.ports.len() == 1
        && device.compatible_protocol(board, Protocol::Jtag2Updi)
    {
        return BootEntry::UpdiTouch;
    }
    if device.ports.len() != 1 || device.location.is_none() {
        return BootEntry::Manual;
    }
    if board.reset == Reset::DueNative && due_read_transition(device) {
        return BootEntry::DueRomTouch;
    }
    match board.reset {
        Reset::DueNative | Reset::DueProgramming => BootEntry::DueErase,
        Reset::Touch1200
            if matches!(
                board.protocol,
                Protocol::Uf2 | Protocol::Avr109 | Protocol::Bossac
            ) =>
        {
            BootEntry::Touch1200
        }
        _ => BootEntry::Manual,
    }
}

pub fn capabilities(device: &Device) -> Capabilities {
    let profile = board(device);
    let mut controllers: Vec<_> = device
        .board_candidates
        .iter()
        .filter_map(|id| boards::get(id).ok().map(|b| b.mcu.clone()))
        .collect();
    controllers.sort();
    controllers.dedup();
    Capabilities {
        platform: std::env::consts::OS,
        connection: match profile.map(|b| b.reset) {
            Some(Reset::DueProgramming) => "due_programming",
            Some(Reset::DueNative) => "due_native",
            _ if device.boot_protocol.is_some() => "bootloader",
            _ if !device.ports.is_empty() => "serial",
            _ if device.id.starts_with("probe:") => "debug_probe",
            _ => "usb",
        },
        board: profile.map(|b| b.id.clone()),
        controllers,
        firmware_reported_controller: firmware_reported_controller(device).map(str::to_owned),
        flash: availability(device, Operation::Flash).is_ok(),
        monitor: availability(device, Operation::Monitor).is_ok(),
        bootloader: profile
            .or_else(|| pico_rom_profile(device))
            .map_or(BootEntry::Unsupported, |b| boot_entry(device, b)),
        rename: availability(device, Operation::Rename).is_ok(),
        identity: if profile.is_some() {
            "usb_profile"
        } else {
            "selection_required"
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_klipper_picos_offer_automatic_entry_to_cli_and_tui_operations() -> anyhow::Result<()>
    {
        for (mcu, id, other_id) in [("rp2040", "pico", "pico-2"), ("rp2350", "pico-2", "pico")] {
            let mut device = Device {
                vid: Some(0x1d50),
                pid: Some(0x614e),
                name: format!("Chamber_Heater_{mcu}"),
                usb_manufacturer: Some("Klipper".into()),
                location: Some("usb:1:2".into()),
                ports: vec!["port".into()],
                ..Device::default()
            };
            let profile = boards::get(id)?;
            for operation in [
                Operation::Flash,
                Operation::Extract,
                Operation::Erase,
                Operation::Bootloader,
                Operation::Reset,
                Operation::McuInfo,
            ] {
                assert!(
                    profiles_for(&device, operation).any(|board| board.id == id),
                    "{operation:?}"
                );
                assert!(
                    !profiles_for(&device, operation).any(|board| board.id == other_id),
                    "{operation:?}"
                );
            }
            assert!(availability(&device, Operation::Rename).is_ok());
            assert_eq!(capabilities(&device).bootloader, BootEntry::Touch1200);
            assert_eq!(
                pico_rom_profile(&device).map(|board| board.id.as_str()),
                Some(id)
            );
            assert!(!crate::flash::mcu_info::supports_no_reset(
                &device,
                Protocol::Picoboot
            ));

            device.ports.push("another-port".into());
            assert!(!device.can_restart_into_uf2(profile));
            device.ports.pop();
            device.usb_manufacturer = Some("Other firmware".into());
            assert!(!device.can_restart_into_uf2(profile));
        }
        Ok(())
    }

    #[test]
    fn due_non_erasing_entry_requires_the_exact_versioned_fixture_contract() {
        let mut target = Device {
            vid: Some(0x1209),
            pid: Some(1),
            usb_revision: Some(0x0102),
            name: "FFF Arduino Due Blink".into(),
            board_candidates: vec!["arduino-due-native".into()],
            ports: vec!["mock".into()],
            location: Some("usb:1:2".into()),
            ..Device::default()
        };
        let board = crate::boards::get("arduino-due-native").unwrap();
        assert!(due_read_transition(&target));
        assert_eq!(boot_entry(&target, board), BootEntry::DueRomTouch);
        assert!(crate::flash::extract::supports_endpoint(
            board,
            &target,
            Protocol::SamBa
        ));
        target.usb_revision = Some(0x0101);
        assert!(!due_read_transition(&target));
        assert_eq!(boot_entry(&target, board), BootEntry::DueErase);
        target.usb_revision = Some(0x0102);
        target.name = "Unrelated private-test device".into();
        assert!(!due_read_transition(&target));
        target.name = "FFF Arduino Due Blink".into();
        target.location = None;
        assert!(!due_read_transition(&target));
    }

    #[test]
    fn recognizes_the_mcu_in_a_custom_klipper_usb_product() {
        let mut device = Device {
            name: "P400_Printhead_Motherboard_sam3x8e".into(),
            vid: Some(0x1d50),
            pid: Some(0x614e),
            ..Device::default()
        };
        assert_eq!(processor(&device), Some(("sam3x8e", "USB firmware")));
        assert_eq!(
            capabilities(&device)
                .firmware_reported_controller
                .as_deref(),
            Some("sam3x8e")
        );
        assert!(board(&device).is_none());
        device.name = "printer".into();
        assert!(processor(&device).is_none());
        device.name = "printer_sam3x8e".into();
        device.pid = Some(0x0001);
        assert!(processor(&device).is_none());
    }

    #[test]
    fn nano_every_updi_entry_keeps_the_serial_endpoint_and_needs_no_usb_reenumeration() {
        let board = boards::get("arduino-nano-every").unwrap();
        let mut target = Device {
            board_candidates: vec![board.id.clone()],
            ports: vec!["COM25".into()],
            ..Device::default()
        };
        assert_eq!(boot_entry(&target, board), BootEntry::UpdiTouch);
        assert_eq!(capabilities(&target).bootloader, BootEntry::UpdiTouch);
        assert!(availability(&target, Operation::Bootloader).is_ok());
        target.location = Some("usb:1:2".into());
        assert_eq!(boot_entry(&target, board), BootEntry::UpdiTouch);
        target.ports.push("COM26".into());
        assert_ne!(boot_entry(&target, board), BootEntry::UpdiTouch);

        let uno = boards::get("arduino-uno-r3").unwrap();
        target.board_candidates = vec![uno.id.clone()];
        target.ports.pop();
        assert_eq!(boot_entry(&target, uno), BootEntry::Manual);
    }

    #[test]
    fn due_ports_and_shared_bootloaders_have_different_capabilities() {
        for (id, connection) in [
            ("arduino-due-native", "due_native"),
            ("arduino-due-programming", "due_programming"),
        ] {
            let d = Device {
                board_candidates: vec![id.into()],
                location: Some("usb:1:2".into()),
                ports: vec!["port".into()],
                ..Device::default()
            };
            let c = capabilities(&d);
            assert_eq!(c.connection, connection);
            assert_eq!(c.controllers, ["sam3x8e"]);
            assert_eq!(c.bootloader, BootEntry::DueErase);
            assert!(c.flash && c.monitor && !c.rename);
        }
        let shared = Device {
            board_candidates: vec!["arduino-uno-r3".into(), "arduino-mega-2560".into()],
            ports: vec!["port".into()],
            ..Device::default()
        };
        assert!(board(&shared).is_none());
        assert!(capabilities(&shared).flash);
        assert_eq!(capabilities(&shared).identity, "selection_required");
        assert!(capabilities(&shared).monitor);
        assert_eq!(
            capabilities(&Device::default()).bootloader,
            BootEntry::Unsupported
        );
    }
}

/// Passive, operation-specific availability shared by the UI and discovery output.
#[derive(Clone, Copy, Debug)]
pub enum Operation {
    Flash,
    Extract,
    Monitor,
    Erase,
    Reset,
    Bootloader,
    Rename,
    McuInfo,
}

fn selectable_protocol(
    device: &Device,
    board: &Board,
    protocol: Protocol,
    operation: Operation,
) -> bool {
    let compatible = |endpoint: &Device| {
        if endpoint.protocol_access_issue(protocol).is_some() {
            return false;
        }
        if matches!(operation, Operation::Extract) {
            crate::flash::extract::supports_endpoint(board, endpoint, protocol)
        } else {
            endpoint.compatible_protocol(board, protocol)
        }
    };
    if compatible(device) {
        return true;
    }
    // A composite device can be selected first, then narrowed to one serial endpoint.
    device.ports.len() > 1
        && device.ports.iter().any(|port| {
            let mut endpoint = device.clone();
            endpoint.ports = vec![port.clone()];
            compatible(&endpoint)
        })
}

pub(crate) fn profiles_for(
    device: &Device,
    operation: Operation,
) -> impl Iterator<Item = &'static Board> + '_ {
    boards::all().iter().filter(move |board| {
        if device.id.starts_with("programmer:") && board.protocol != Protocol::AvrProgrammer {
            return false;
        }
        let protocols = std::iter::once(board.protocol)
            .chain(board.protocols.iter().copied())
            .chain([Protocol::Swd, Protocol::Jtag, Protocol::AvrProgrammer]);
        let usable =
            protocols.filter(|&protocol| selectable_protocol(device, board, protocol, operation));
        match operation {
            Operation::Flash | Operation::Extract => usable.count() != 0,
            Operation::McuInfo => usable.clone().any(|protocol| protocol != Protocol::Uf2),
            Operation::Erase => usable.clone().any(|protocol| {
                [
                    crate::flash::EraseMode::Application,
                    crate::flash::EraseMode::Full,
                ]
                .into_iter()
                .any(|mode| crate::flash::erase_supported(board, protocol, mode).is_ok())
            }),
            Operation::Reset => {
                if crate::flash::reset::available(board, device) {
                    return true;
                }
                device.ports.len() > 1
                    && device.ports.iter().any(|port| {
                        let mut endpoint = device.clone();
                        endpoint.ports = vec![port.clone()];
                        crate::flash::reset::available(board, &endpoint)
                    })
            }
            Operation::Bootloader => {
                usable.count() != 0
                    && match boot_entry(device, board) {
                        BootEntry::Ready
                        | BootEntry::Touch1200
                        | BootEntry::UpdiTouch
                        | BootEntry::PicoReset
                        | BootEntry::EspReset
                        | BootEntry::DueErase
                        | BootEntry::DueRomTouch => true,
                        BootEntry::Manual => {
                            device.location.is_some()
                                && (board.supports(Protocol::Stm32Dfu)
                                    || board.supports(Protocol::Picoboot)
                                    || board.protocol == Protocol::Avr109)
                        }
                        BootEntry::Unsupported => false,
                    }
            }
            _ => false,
        }
    })
}

pub fn availability(device: &Device, operation: Operation) -> Result<(), String> {
    let supported = match operation {
        Operation::Monitor => {
            !device.ports.is_empty()
                && device.boot_protocol.is_none()
                && !device.id.starts_with("programmer:")
                && device.access_issue(AccessTransport::Serial).is_none()
        }
        Operation::Rename => {
            crate::usb_name::candidate(device)
                || (klipper_due_native(device)
                    && device.access_issue(AccessTransport::Serial).is_none())
        }
        Operation::McuInfo => {
            profiles_for(device, operation).next().is_some()
                || [Protocol::Picoboot, Protocol::Stm32Dfu, Protocol::SamBa]
                    .into_iter()
                    .any(|protocol| {
                        device.boot_ready(protocol)
                            && device.protocol_access_issue(protocol).is_none()
                    })
                || (!device.ports.is_empty()
                    && device.boot_protocol.is_none()
                    && device.access_issue(AccessTransport::Serial).is_none())
        }
        _ => profiles_for(device, operation).next().is_some(),
    };
    if supported {
        Ok(())
    } else {
        if let Some(issue) = device.access.iter().find(|issue| match operation {
            Operation::Monitor => matches!(
                issue.transport,
                AccessTransport::Serial | AccessTransport::Enumeration
            ),
            Operation::Rename => {
                klipper_due_native(device) && issue.transport == AccessTransport::Serial
            }
            _ => {
                issue.transport != AccessTransport::Uf2Drive
                    || matches!(operation, Operation::Flash)
            }
        }) {
            return Err(issue.message.clone());
        }
        Err(match operation {
            Operation::Monitor => "No application serial interface on this connection",
            Operation::Flash => "No compatible flash profile on this connection",
            Operation::Extract if board(device).is_some_and(|board| board.mcu == "sam3x8e") => {
                "Select a Due debug probe or an already active SAM-BA connection"
            }
            Operation::Extract => "Use a readable serial bootloader, ROM USB, or debug connection",
            Operation::Erase => {
                "No native erase command on this connection; use a ROM transport or programmer"
            }
            Operation::Reset => "Use RESET button or a compatible programming connection",
            Operation::Bootloader => "Bootloader entry requires an identified board profile",
            Operation::Rename if device.boot_protocol.is_some() => {
                "Inspect the application USB connection to check its writable fields"
            }
            Operation::Rename => "Inspect the USB connection in Rename for device-specific support",
            Operation::McuInfo => "Connect the MCU by serial, ROM USB, or debug probe",
        }
        .into())
    }
}

#[cfg(test)]
mod operation_tests {
    use super::*;

    #[test]
    fn rename_recognizes_supported_usb_paths() {
        let due = Device {
            name: "printer_sam3x8e".into(),
            vid: Some(0x1d50),
            pid: Some(0x614e),
            usb_manufacturer: Some("Klipper".into()),
            location: Some("usb:1:2".into()),
            ports: vec!["port".into()],
            ..Device::default()
        };
        assert!(operations(&due)["rename"].available);
        assert!(
            operations(&Device {
                name: "printer_rp2040".into(),
                ..due.clone()
            })["rename"]
                .available
        );
        for device in [
            Device {
                usb_manufacturer: Some("Arduino".into()),
                ..due.clone()
            },
            Device {
                boot_protocol: Some(Protocol::SamBa),
                ..due.clone()
            },
            Device {
                location: None,
                ..due.clone()
            },
            Device {
                ports: vec!["first".into(), "second".into()],
                ..due.clone()
            },
            Device {
                vid: Some(0x2341),
                pid: Some(0x003e),
                ..due.clone()
            },
        ] {
            assert!(!operations(&device)["rename"].available, "{}", device.name);
            assert!(!capabilities(&device).rename);
        }
    }

    #[test]
    fn availability_depends_on_the_operation_and_connection() {
        let due = Device {
            board_candidates: vec!["arduino-due-native".into()],
            ports: vec!["port".into()],
            location: Some("usb:1:2".into()),
            ..Device::default()
        };
        assert!(availability(&due, Operation::Erase).is_ok());
        assert!(availability(&due, Operation::Monitor).is_ok());
        assert!(availability(&due, Operation::Reset).is_err());
        let uf2 = Device {
            board_candidates: vec!["pico".into()],
            boot_protocol: Some(Protocol::Uf2),
            volume: Some("mount".into()),
            ..Device::default()
        };
        assert!(availability(&uf2, Operation::Flash).is_ok());
        assert!(availability(&uf2, Operation::Erase).is_err());
        assert!(availability(&uf2, Operation::Monitor).is_err());
        let uno = Device {
            board_candidates: vec!["arduino-uno-r3".into()],
            ports: vec!["port".into()],
            ..Device::default()
        };
        assert!(availability(&uno, Operation::Flash).is_ok());
        assert!(availability(&uno, Operation::Erase).is_ok());
    }
}

#[derive(Debug, Serialize)]
pub struct OperationStatus {
    pub available: bool,
    pub reason: Option<String>,
}

pub fn operations(device: &Device) -> std::collections::BTreeMap<&'static str, OperationStatus> {
    [
        ("flash", Operation::Flash),
        ("monitor", Operation::Monitor),
        ("erase", Operation::Erase),
        ("extract", Operation::Extract),
        ("reset", Operation::Reset),
        ("bootloader", Operation::Bootloader),
        ("rename", Operation::Rename),
        ("mcu_info", Operation::McuInfo),
    ]
    .into_iter()
    .map(|(name, operation)| {
        let reason = availability(device, operation).err();
        (
            name,
            OperationStatus {
                available: reason.is_none(),
                reason,
            },
        )
    })
    .collect()
}
#[test]
fn picoboot_access_does_not_disable_the_mounted_uf2_path() {
    use crate::devices::{AccessIssue, AccessReason};
    let mut pico = Device {
        board_candidates: vec!["pico".into()],
        boot_protocol: Some(Protocol::Uf2),
        vid: Some(0x2e8a),
        pid: Some(3),
        volume: Some("BOOTSEL".into()),
        ..Device::default()
    };
    pico.access.push(AccessIssue {
        transport: AccessTransport::Picoboot,
        reason: AccessReason::DriverMissing,
        os_code: Some(28),
        interface: Some(1),
        port: None,
        message: "Picoboot needs WinUSB".into(),
        windows_instance: None,
    });
    assert!(availability(&pico, Operation::Flash).is_ok());
    assert_eq!(
        availability(&pico, Operation::Extract).unwrap_err(),
        "Picoboot needs WinUSB"
    );
    assert_eq!(
        availability(&pico, Operation::Erase).unwrap_err(),
        "Picoboot needs WinUSB"
    );
    assert_eq!(
        availability(&pico, Operation::Reset).unwrap_err(),
        "Picoboot needs WinUSB"
    );
}
