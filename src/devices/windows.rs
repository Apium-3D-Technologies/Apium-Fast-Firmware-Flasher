use std::{mem::size_of, ptr};

use windows_sys::Win32::{
    Devices::DeviceAndDriverInstallation::{
        CM_Get_DevNode_Status, CM_Get_Device_ID_Size, CM_Get_Device_IDW, CM_Get_Parent, CR_SUCCESS,
        DIGCF_ALLCLASSES, DIGCF_PRESENT, DN_HAS_PROBLEM, HDEVINFO, SP_DEVINFO_DATA,
        SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInfo, SetupDiGetClassDevsW,
    },
    Foundation::INVALID_HANDLE_VALUE,
};

use super::{AccessIssue, AccessReason, AccessTransport, Device, USB_SERIAL_BRIDGES, usb_profiles};
use crate::boards;

pub(super) struct InfoSet(pub HDEVINFO);

impl Drop for InfoSet {
    fn drop(&mut self) {
        // The handle was returned by SetupDiGetClassDevsW.
        unsafe { SetupDiDestroyDeviceInfoList(self.0) };
    }
}

pub(super) fn instance_id(device: u32) -> Option<String> {
    let mut length = 0;
    if unsafe { CM_Get_Device_ID_Size(&mut length, device, 0) } != CR_SUCCESS || length > 4096 {
        return None;
    }
    let mut id = vec![0u16; length as usize + 1];
    if unsafe { CM_Get_Device_IDW(device, id.as_mut_ptr(), id.len() as u32, 0) } != CR_SUCCESS {
        return None;
    }
    let end = id.iter().position(|&value| value == 0)?;
    String::from_utf16(&id[..end]).ok()
}

fn hardware_id(id: &str) -> Option<(u16, u16, Option<u8>)> {
    let hardware = id.split('\\').nth(1)?;
    let mut fields = hardware.split('&');
    let vid = u16::from_str_radix(fields.next()?.strip_prefix("VID_")?, 16).ok()?;
    let pid = u16::from_str_radix(fields.next()?.strip_prefix("PID_")?, 16).ok()?;
    let interface = fields
        .find_map(|field| field.strip_prefix("MI_"))
        .and_then(|value| u8::from_str_radix(value, 16).ok());
    Some((vid, pid, interface))
}

fn classify(
    vid: u16,
    pid: u16,
    interface: Option<u8>,
    code: u32,
) -> Option<(&'static str, AccessIssue)> {
    let bridge = USB_SERIAL_BRIDGES
        .iter()
        .find(|&&(v, p, _)| (v, p) == (vid, pid));
    let (name, transport, hint) = match (vid, pid, interface) {
        (0, 2, None) if code == 43 => (
            "Unknown USB device",
            AccessTransport::Enumeration,
            "Windows could not read the USB device descriptor. Reconnect using a data cable. On an Arduino Due use the Programming Port.",
        ),
        (0x2e8a, 0x000f, Some(1)) => (
            "Pico 2 BOOTSEL",
            AccessTransport::Picoboot,
            "Official FFF builds can prepare WinUSB automatically. For unattended use, run fff setup --yes --offline in an Administrator PowerShell. Manual fallback: https://zadig.akeo.ie/; select 2E8A:000F MI_01 and keep the storage interface intact.",
        ),
        (0x2e8a, 0x0003, Some(1)) => (
            "Pico BOOTSEL",
            AccessTransport::Picoboot,
            "Picoboot needs WinUSB. Official FFF builds prepare it automatically during an active operation. For unattended use, run fff setup --yes --offline in an Administrator PowerShell. Manual fallback: Zadig (https://zadig.akeo.ie/), Options > List All Devices, RP2 Boot (Interface 1), 2E8A:0003 MI_01. Keep the USB storage interface intact.",
        ),
        (0x0483, 0xdf11, _) => (
            "STM32 ROM DFU",
            AccessTransport::DirectUsb,
            "The STM32 ROM DFU interface needs WinUSB. Official FFF builds can prepare it automatically. For unattended use, run fff setup --yes --offline in an Administrator PowerShell. Manual fallback: https://zadig.akeo.ie/ for 0483:DF11; keep unrelated interfaces intact.",
        ),
        _ if bridge.is_some() => (
            bridge.expect("matched a USB bridge").2,
            AccessTransport::Serial,
            if code == 28 {
                "The USB-UART adapter has no COM port. FFF can prepare its known driver during an active operation. For unattended use, run fff setup --yes --allow-download in an Administrator PowerShell. Manufacturer links: https://www.silabs.com/software-and-tools/usb-to-uart-bridge-vcp-drivers or https://www.wch-ic.com/downloads/CH341SER_EXE.html."
            } else {
                "The USB adapter has a Windows device problem. Run fff setup to check the driver."
            },
        ),
        _ if boards::all().iter().any(|board| {
            board
                .usb
                .iter()
                .chain(&board.boot_usb)
                .any(|id| id.vid == vid && id.pid == pid && id.product.is_none())
        }) =>
        {
            (
                "Firmware target",
                AccessTransport::Serial,
                "The target has a Windows device problem. Run fff setup to check its USB or serial driver.",
            )
        }
        _ => return None,
    };
    let reason = match (transport, code) {
        (AccessTransport::Enumeration, _) => AccessReason::UsbEnumerationFailed,
        (_, 28) => AccessReason::DriverMissing,
        _ => AccessReason::DeviceProblem,
    };
    let prefix = if reason == AccessReason::DriverMissing {
        "Driver is missing. "
    } else {
        ""
    };
    Some((
        name,
        AccessIssue {
            transport,
            reason,
            os_code: Some(code),
            interface,
            port: None,
            windows_instance: None,
            message: format!("{prefix}{hint} (Windows code {code})"),
        },
    ))
}

pub(super) fn add_access_issues(usb: &[nusb::DeviceInfo], devices: &mut Vec<Device>) {
    let enumerator: Vec<_> = "USB\0".encode_utf16().collect();
    let set = unsafe {
        SetupDiGetClassDevsW(
            ptr::null(),
            enumerator.as_ptr(),
            ptr::null_mut(),
            DIGCF_PRESENT | DIGCF_ALLCLASSES,
        )
    };
    if set == INVALID_HANDLE_VALUE as HDEVINFO {
        return;
    }
    let set = InfoSet(set);
    for index in 0.. {
        let mut data = SP_DEVINFO_DATA {
            cbSize: size_of::<SP_DEVINFO_DATA>() as u32,
            ..Default::default()
        };
        if unsafe { SetupDiEnumDeviceInfo(set.0, index, &mut data) } == 0 {
            break;
        }
        let (mut status, mut code) = (0, 0);
        if unsafe { CM_Get_DevNode_Status(&mut status, &mut code, data.DevInst, 0) } != CR_SUCCESS
            || status & DN_HAS_PROBLEM == 0
        {
            continue;
        }
        let Some(id) = instance_id(data.DevInst) else {
            continue;
        };
        let Some((vid, pid, interface)) = hardware_id(&id.to_ascii_uppercase()) else {
            continue;
        };
        let Some((name, mut issue)) = classify(vid, pid, interface, code) else {
            continue;
        };
        issue.windows_instance = Some(id.clone());
        let mut ancestor = data.DevInst;
        let mut ancestor_id = Some(id.clone());
        let mut matched = None;
        for _ in 0..8 {
            if let Some(position) = ancestor_id.as_deref().and_then(|id| {
                usb.iter().position(|info| {
                    info.vendor_id() == vid
                        && info.product_id() == pid
                        && info
                            .instance_id()
                            .to_string_lossy()
                            .eq_ignore_ascii_case(id)
                })
            }) {
                matched = Some(position);
                break;
            }
            let mut parent = 0;
            if unsafe { CM_Get_Parent(&mut parent, ancestor, 0) } != CR_SUCCESS {
                break;
            }
            ancestor = parent;
            ancestor_id = instance_id(ancestor);
        }
        if let Some(index) = matched {
            let device = &mut devices[index];
            // A failed sibling on a composite UART must not mask a working COM port.
            if issue.transport != AccessTransport::Serial || device.ports.is_empty() {
                device.access.push(issue);
            }
        } else {
            let (profiles, boot_protocol) = usb_profiles(vid, pid, None);
            devices.push(Device {
                id: format!("pnp:{id}"),
                attachment: id,
                name: name.into(),
                vid: Some(vid),
                pid: Some(pid),
                boot_protocol,
                board_candidates: profiles.into_iter().map(|board| board.id.clone()).collect(),
                access: vec![issue],
                ..Device::default()
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn problem_codes_preserve_transport_and_interface() {
        assert_eq!(
            hardware_id(r"USB\VID_2E8A&PID_0003&MI_01\RP2"),
            Some((0x2e8a, 3, Some(1)))
        );
        let (_, pico) = classify(0x2e8a, 3, Some(1), 28).unwrap();
        assert_eq!(pico.transport, AccessTransport::Picoboot);
        assert_eq!(pico.reason, AccessReason::DriverMissing);
        let (_, cp2102) = classify(0x10c4, 0xea60, None, 28).unwrap();
        assert_eq!(cp2102.transport, AccessTransport::Serial);
        let (_, unknown) = classify(0, 2, None, 43).unwrap();
        assert_eq!(unknown.reason, AccessReason::UsbEnumerationFailed);
        assert!(classify(0xffff, 0xffff, None, 28).is_none());
    }
}
