use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    pin::Pin,
    task::{Context as TaskContext, Poll, Waker},
    time::{Duration, Instant},
};

use anyhow::{Result, anyhow, bail, ensure};
use futures_core::Stream;
use nusb::{
    MaybeFuture,
    hotplug::{HotplugEvent, HotplugWatch},
};
use serde::Serialize;

use crate::boards::{self, Board, Protocol, Reset};

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "windows")]
mod windows;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AccessTransport {
    Enumeration,
    Serial,
    Picoboot,
    DirectUsb,
    Uf2Drive,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AccessReason {
    DriverMissing,
    UsbEnumerationFailed,
    DeviceProblem,
    PermissionDenied,
    SerialUnavailable,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, thiserror::Error)]
#[error("{message}")]
pub struct AccessIssue {
    pub transport: AccessTransport,
    pub reason: AccessReason,
    pub os_code: Option<u32>,
    pub interface: Option<u8>,
    pub port: Option<PathBuf>,
    pub message: String,
    #[serde(skip)]
    pub(crate) windows_instance: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Device {
    pub id: String,
    pub name: String,
    pub vid: Option<u16>,
    pub pid: Option<u16>,
    /// USB bcdDevice; only interpreted as a protocol revision for known FFF firmware.
    pub usb_revision: Option<u16>,
    pub serial: Option<String>,
    pub ports: Vec<PathBuf>,
    #[serde(skip)]
    pub(crate) serial_by_id: Vec<PathBuf>,
    pub volume: Option<PathBuf>,
    pub board_candidates: Vec<String>,
    pub boot_protocol: Option<Protocol>,
    /// Pico SDK-compatible vendor reset interface (FF/00/01), discovered passively.
    pub pico_reset_interface: Option<u8>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub access: Vec<AccessIssue>,
    #[serde(skip)]
    pub(crate) attachment: String,
    #[serde(skip)]
    pub(crate) location: Option<String>,
    #[serde(skip)]
    pub(crate) interfaces: BTreeMap<PathBuf, u8>,
    #[serde(skip)]
    pub(crate) usb_manufacturer: Option<String>,
    #[serde(skip)]
    pub(crate) usb_product: Option<String>,
}

impl Device {
    pub(crate) fn access_issue(&self, transport: AccessTransport) -> Option<&AccessIssue> {
        self.access.iter().find(|issue| {
            issue.transport == AccessTransport::Enumeration
                || (issue.transport == transport
                    && issue
                        .port
                        .as_ref()
                        .is_none_or(|port| self.ports.len() == 1 && self.ports.contains(port)))
        })
    }

    pub(crate) fn protocol_access_issue(&self, protocol: Protocol) -> Option<&AccessIssue> {
        let transport = match protocol {
            Protocol::Picoboot => AccessTransport::Picoboot,
            Protocol::Stm32Dfu | Protocol::ArduinoDfu | Protocol::Swd | Protocol::Jtag => {
                AccessTransport::DirectUsb
            }
            Protocol::Uf2 => AccessTransport::Uf2Drive,
            Protocol::AvrProgrammer
                if self.ports.iter().any(|port| {
                    port.to_str()
                        .is_some_and(|port| port == "usb" || port.starts_with("usb:"))
                }) =>
            {
                AccessTransport::DirectUsb
            }
            _ => AccessTransport::Serial,
        };
        self.access_issue(transport).or_else(|| {
            (protocol == Protocol::Picoboot)
                .then(|| self.access_issue(AccessTransport::DirectUsb))
                .flatten()
        })
    }

    pub fn boot_ready(&self, protocol: Protocol) -> bool {
        if protocol == Protocol::Picoboot {
            return self.boot_protocol == Some(Protocol::Uf2)
                && self.vid == Some(0x2e8a)
                && matches!(self.pid, Some(0x0003 | 0x000f));
        }
        self.boot_protocol == Some(protocol) && (protocol != Protocol::Uf2 || self.volume.is_some())
    }

    pub(crate) fn esp_serial_jtag(&self) -> bool {
        (self.vid, self.pid) == (Some(0x303a), Some(0x1001))
    }

    pub fn compatible(&self, board: &Board) -> bool {
        self.compatible_protocol(board, board.protocol)
            || (self.id.starts_with("probe:") && self.compatible_protocol(board, Protocol::Swd))
            || board
                .protocols
                .iter()
                .any(|protocol| self.compatible_protocol(board, *protocol))
    }

    pub fn compatible_protocol(&self, board: &Board, protocol: Protocol) -> bool {
        if !board.supports(protocol)
            || (self.programmer().is_some() && protocol != Protocol::AvrProgrammer)
        {
            return false;
        }
        if self.id.starts_with("probe:") && !matches!(protocol, Protocol::Swd | Protocol::Jtag) {
            return false;
        }
        if let Some(mcu) = self.klipper_pico_controller()
            && (!matches!(protocol, Protocol::Uf2 | Protocol::Picoboot) || mcu != board.mcu)
        {
            return false;
        }
        if self.boot_protocol == Some(Protocol::Uf2) {
            return board.supports(protocol)
                && matches!(protocol, Protocol::Uf2 | Protocol::Picoboot)
                && self.board_candidates.iter().any(|id| id == &board.id)
                && self.boot_ready(protocol);
        }
        match protocol {
            Protocol::Swd | Protocol::Jtag => {
                self.id.starts_with("probe:") && board.supports(protocol)
            }
            Protocol::AvrProgrammer => {
                (self.id.starts_with("explicit:") || self.id.starts_with("programmer:"))
                    && board.controller().architecture == "avr"
            }
            Protocol::Avr109 => {
                (self.boot_protocol.is_none() || self.boot_protocol == Some(Protocol::Avr109))
                    && self.ports.len() == 1
                    && (self.board_candidates.is_empty()
                        || self.board_candidates.iter().any(|id| {
                            boards::get(id).is_ok_and(|candidate| candidate.mcu == board.mcu)
                        }))
            }
            Protocol::Stk500v1 | Protocol::Stk500v2 | Protocol::Esp | Protocol::Stm32Uart => {
                self.boot_protocol.is_none()
                    && (self.ports.len() == 1 || self.id.starts_with("explicit:"))
                    && (self.board_candidates.is_empty()
                        || self.board_candidates.iter().any(|id| id == &board.id))
            }
            Protocol::Jtag2Updi => {
                self.boot_protocol.is_none()
                    && self.ports.len() == 1
                    && self.board_candidates.contains(&board.id)
            }
            Protocol::Bossac => {
                let ids = if self.boot_ready(protocol) {
                    &board.boot_usb
                } else if self.boot_protocol.is_none()
                    && board.reset == Reset::Touch1200
                    && self.location.is_some()
                {
                    &board.usb
                } else {
                    return false;
                };
                self.ports.len() == 1
                    && self.board_candidates.contains(&board.id)
                    && ids
                        .iter()
                        .any(|id| Some(id.vid) == self.vid && Some(id.pid) == self.pid)
            }
            Protocol::SamBa => {
                self.ports.len() == 1
                    && (self.board_candidates.iter().any(|id| id == &board.id)
                        || (board.reset == Reset::DueNative
                            && self.boot_protocol == Some(Protocol::SamBa)))
            }
            Protocol::Uf2 | Protocol::Picoboot => {
                self.boot_protocol.is_none()
                    && self.location.is_some()
                    && (self.board_candidates.is_empty()
                        || self.board_candidates.contains(&board.id))
            }
            Protocol::Stm32Dfu => {
                board.supports(protocol)
                    && ((self.boot_protocol.is_none() && self.location.is_some())
                        || self.boot_protocol == Some(protocol))
            }
            Protocol::ArduinoDfu => {
                self.board_candidates.contains(&board.id)
                    && (self.boot_protocol == Some(protocol)
                        || (self.boot_protocol.is_none() && self.location.is_some()))
            }
        }
    }

    pub fn can_restart_into_uf2(&self, board: &Board) -> bool {
        if self.can_pico_reset(board) || self.can_klipper_bootsel(board) {
            return true;
        }
        board.protocol == Protocol::Uf2
            && board.reset == Reset::Touch1200
            && self.boot_protocol.is_none()
            && self.location.is_some()
            && self.ports.len() == 1
            && self.board_candidates.contains(&board.id)
    }

    pub fn can_pico_reset(&self, board: &Board) -> bool {
        board.supports(Protocol::Picoboot)
            && self.boot_protocol.is_none()
            && self.location.is_some()
            && self.pico_reset_interface.is_some()
            && self
                .klipper_pico_controller()
                .is_none_or(|mcu| mcu == board.mcu)
            && (self.board_candidates.is_empty() || self.board_candidates.contains(&board.id))
    }

    pub(crate) fn klipper_pico_controller(&self) -> Option<&'static str> {
        if self.boot_protocol.is_some() || self.usb_manufacturer.as_deref() != Some("Klipper") {
            return None;
        }
        crate::detection::firmware_reported_controller(self)
            .filter(|mcu| matches!(*mcu, "rp2040" | "rp2350"))
    }

    pub(crate) fn can_klipper_bootsel(&self, board: &Board) -> bool {
        self.klipper_pico_controller() == Some(board.mcu.as_str())
            && self.compatible_protocol(board, Protocol::Picoboot)
            && self.ports.len() == 1
    }

    pub fn serial_path(&self) -> Result<&Path> {
        match self.ports.as_slice() {
            [path] => Ok(path),
            _ => bail!("Select an exact serial port for `{}`.", self.name),
        }
    }

    pub(crate) fn programmer(&self) -> Option<&str> {
        self.id
            .strip_prefix("programmer:")?
            .split_once(':')
            .map(|(programmer, _)| programmer)
    }

    pub(crate) fn programmer_port(programmer: &str, port: &Path) -> Self {
        let mut device = Self::explicit_port(port);
        device.id = format!("programmer:{programmer}:{}", port.display());
        device
    }

    pub fn explicit_port(path: &Path) -> Self {
        Self {
            id: format!("explicit:{}", path.display()),
            attachment: path.to_string_lossy().into(),
            name: path.to_string_lossy().into(),
            ports: vec![path.to_owned()],
            ..Self::default()
        }
    }

    pub fn matches_port(&self, path: &Path) -> bool {
        self.ports.iter().any(|port| {
            port == path
                || (cfg!(windows)
                    && port
                        .to_string_lossy()
                        .eq_ignore_ascii_case(&path.to_string_lossy()))
                || (cfg!(unix)
                    && fs::canonicalize(port)
                        .ok()
                        .zip(fs::canonicalize(path).ok())
                        .is_some_and(|(port, path)| port == path))
        })
    }

    pub fn same_attachment(&self, other: &Self) -> bool {
        self.id == other.id
            && self.attachment == other.attachment
            && self.vid == other.vid
            && self.pid == other.pid
            && self.usb_revision == other.usb_revision
            && self.serial == other.serial
    }

    pub(crate) fn revalidate(&self, snapshot: &[Self]) -> Result<Self> {
        let current = by_id(snapshot, &self.id)?;
        ensure!(
            self.same_attachment(current),
            "The selected connection changed. Identify the target again."
        );
        let mut selected = current.clone();
        if let [port] = self.ports.as_slice() {
            ensure!(
                current.ports.contains(port)
                    && self.interfaces.get(port) == current.interfaces.get(port),
                "The selected serial interface changed. Select the port again."
            );
            selected.ports.clone_from(&self.ports);
        }
        Ok(selected)
    }
}

pub fn usb_location(info: &nusb::DeviceInfo) -> Option<String> {
    if info.port_chain().is_empty() {
        return None;
    }
    let chain: Vec<String> = info.port_chain().iter().map(u8::to_string).collect();
    Some(format!("usb:{}:{}", info.bus_id(), chain.join(".")))
}

fn boot_profile(vid: u16, pid: u16, product: Option<&str>) -> Vec<&'static Board> {
    boards::all()
        .iter()
        .filter(|board| {
            board
                .boot_usb
                .iter()
                .any(|id| id.matches(vid, pid, product))
        })
        .collect()
}

pub(crate) fn usb_profiles(
    vid: u16,
    pid: u16,
    product: Option<&str>,
) -> (Vec<&'static Board>, Option<Protocol>) {
    let mut profiles = boards::matching(vid, pid, product);
    if profiles.is_empty()
        && crate::detection::klipper_usb_controller(Some(vid), Some(pid), product)
            == Some("sam3x8e")
    {
        profiles.push(boards::get("arduino-due-native").expect("Due profile exists"));
    }
    let boot = boot_profile(vid, pid, product);
    let protocol = boot.first().map(|board| board.protocol);
    if matches!(
        protocol,
        Some(
            Protocol::Uf2
                | Protocol::SamBa
                | Protocol::Bossac
                | Protocol::Avr109
                | Protocol::ArduinoDfu
        )
    ) {
        profiles.extend(boot);
    }
    (profiles, protocol)
}

pub fn scan() -> Result<Vec<Device>> {
    scan_with_diagnostics().map(|(devices, _)| devices)
}

pub(crate) fn scan_with_diagnostics() -> Result<(Vec<Device>, Vec<String>)> {
    let mut warnings = Vec::new();
    let usb: Vec<_> = nusb::list_devices()
        .wait()
        .map(|devices| devices.collect())
        .unwrap_or_else(|error| {
            warnings.push(format!("Could not enumerate USB devices: {error}"));
            Vec::new()
        })
        .into_iter()
        .filter(|info| info.class() != 9)
        .collect();
    let mut devices: Vec<_> = usb
        .iter()
        .map(|info| {
            let location = usb_location(info);
            let attachment = format!("{:?}", info.id());
            #[cfg(target_os = "macos")]
            let product = macos::usb_product(info.registry_entry_id());
            #[cfg(target_os = "macos")]
            let product = product.as_deref();
            #[cfg(not(target_os = "macos"))]
            let product = info.product_string();
            let (profiles, boot_protocol) = if let Some(model) = crate::usb_name::fff::model(
                info.vendor_id(),
                info.product_id(),
                info.device_version(),
            ) {
                (
                    vec![boards::get(model.board).expect("FFF Bridge profile")],
                    None,
                )
            } else {
                usb_profiles(info.vendor_id(), info.product_id(), product)
            };
            let mut manufacturer = info.manufacturer_string().map(str::to_owned);
            if manufacturer.is_none()
                && matches!(
                    crate::detection::klipper_usb_controller(
                        Some(info.vendor_id()),
                        Some(info.product_id()),
                        product,
                    ),
                    Some("sam3x8e" | "rp2040" | "rp2350")
                )
            {
                manufacturer = info.get_manufacturer_string().wait().ok().flatten();
            }
            // USBasp and USBtiny use libusb addresses, independent of serial ports.
            let programmer = match (info.vendor_id(), info.product_id()) {
                (0x16c0, 0x05dc) => Some("usbasp"),
                (0x1781, 0x0c9f) => Some("usbtiny"),
                _ => None,
            };
            if let Some(programmer) = programmer {
                #[cfg(target_os = "linux")]
                let selector = Some(format!(
                    "usb:{:03}:{:03}",
                    info.busnum(),
                    info.device_address()
                ));
                #[cfg(not(target_os = "linux"))]
                let selector = info
                    .serial_number()
                    .filter(|s| {
                        programmer == "usbasp"
                            && !s.is_empty()
                            && s.bytes()
                                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
                            && usb
                                .iter()
                                .filter(|other| {
                                    other
                                        .serial_number()
                                        .is_some_and(|serial| serial.ends_with(s))
                                })
                                .count()
                                == 1
                    })
                    .map(|s| format!("usb:{s}"));
                if let Some(selector) = selector {
                    return Device {
                        attachment,
                        location,
                        name: format!("{programmer} (external AVR programmer)"),
                        vid: Some(info.vendor_id()),
                        pid: Some(info.product_id()),
                        serial: info.serial_number().map(str::to_owned),
                        ..Device::programmer_port(programmer, Path::new(&selector))
                    };
                }
            }
            Device {
                id: location
                    .clone()
                    .unwrap_or_else(|| format!("usb:{attachment}")),
                attachment,
                location,
                name: product
                    .filter(|s| !s.is_empty())
                    .map(clean_label)
                    .unwrap_or_else(|| {
                        format!("USB {:04x}:{:04x}", info.vendor_id(), info.product_id())
                    }),
                vid: Some(info.vendor_id()),
                pid: Some(info.product_id()),
                usb_revision: Some(info.device_version()),
                usb_manufacturer: manufacturer,
                usb_product: product.map(str::to_owned),
                serial: info
                    .serial_number()
                    .filter(|s| !s.trim().is_empty())
                    .map(str::to_owned),
                board_candidates: profiles.into_iter().map(|board| board.id.clone()).collect(),
                boot_protocol,
                pico_reset_interface: info
                    .interfaces()
                    .find(|interface| {
                        interface.class() == 0xff
                            && interface.subclass() == 0
                            && interface.protocol() == 1
                    })
                    .map(|interface| interface.interface_number()),
                ..Device::default()
            }
        })
        .collect();

    #[cfg(target_os = "windows")]
    let serial_instances = windows_serial_instances();

    let serial = serialport::available_ports().unwrap_or_else(|error| {
        warnings.push(format!("Could not enumerate serial ports: {error}"));
        Vec::new()
    });
    for port in serial {
        let path = PathBuf::from(&port.port_name);
        let serialport::SerialPortType::UsbPort(ref meta) = port.port_type else {
            // Built-in and virtual ports can still be selected explicitly.
            #[cfg(target_os = "linux")]
            if let Some(physical) = linux_usb_parent(&path, "tty")
                && let Some(index) = usb.iter().position(|info| same_linux_usb(&physical, info))
            {
                add_port(&mut devices[index], path);
            }
            continue;
        };
        #[cfg(target_os = "linux")]
        let physical = linux_usb_parent(&path, "tty");
        let matches: Vec<_> = usb
            .iter()
            .enumerate()
            .filter(|(_, info)| {
                #[cfg(target_os = "linux")]
                if let Some(parent) = &physical {
                    return same_linux_usb(parent.as_ref(), info);
                }
                #[cfg(target_os = "windows")]
                if let Some(instances) = serial_instances.get(&port.port_name.to_ascii_uppercase())
                {
                    return instances.iter().any(|instance| {
                        info.instance_id()
                            .to_string_lossy()
                            .eq_ignore_ascii_case(instance)
                    });
                }
                if let Some(location) = &meta.location {
                    return matches_serial_location(info, location);
                }
                info.vendor_id() == meta.vid
                    && info.product_id() == meta.pid
                    && meta.serial_number.as_deref().is_none_or(|serial| {
                        info.serial_number().is_none_or(|value| serial == value)
                    })
            })
            .map(|(index, _)| index)
            .collect();
        if let [index] = matches.as_slice() {
            if let Some(interface) = meta.interface {
                devices[*index].interfaces.insert(path.clone(), interface);
            }
            add_port(&mut devices[*index], path);
        } else {
            devices.push(Device {
                id: format!("serial:{}", path.display()),
                attachment: path.to_string_lossy().into(),
                name: meta
                    .product
                    .as_deref()
                    .map_or_else(|| port.port_name.clone(), clean_label),
                usb_product: meta.product.clone(),
                usb_manufacturer: meta.manufacturer.clone(),
                vid: Some(meta.vid),
                pid: Some(meta.pid),
                serial: meta
                    .serial_number
                    .as_ref()
                    .filter(|serial| !serial.trim().is_empty())
                    .cloned(),
                interfaces: meta
                    .interface
                    .map(|interface| (path.clone(), interface))
                    .into_iter()
                    .collect(),
                ports: vec![path],
                board_candidates: boards::matching(meta.vid, meta.pid, meta.product.as_deref())
                    .into_iter()
                    .map(|board| board.id.clone())
                    .collect(),
                ..Device::default()
            });
        }
    }
    #[cfg(target_os = "linux")]
    add_linux_serial_links(&usb, &mut devices);
    let volumes: Vec<_> = mounts()
        .into_iter()
        .filter_map(|(path, source)| volume_mcu(&path).map(|mcu| (path, source, mcu)))
        .collect();
    for (path, source, mcu) in &volumes {
        let profiles: Vec<_> = boards::all()
            .iter()
            .filter(|board| board.protocol == Protocol::Uf2 && board.mcu == *mcu)
            .collect();
        if !usb.iter().any(|info| {
            boot_profile(info.vendor_id(), info.product_id(), info.product_string())
                .iter()
                .any(|profile| profile.protocol == Protocol::Uf2 && profile.mcu == *mcu)
        }) {
            continue;
        }
        let matches: Vec<_> = usb
            .iter()
            .enumerate()
            .filter(|(index, info)| {
                let device = &devices[*index];
                if device.boot_protocol != Some(Protocol::Uf2)
                    || !profiles
                        .iter()
                        .any(|board| device.board_candidates.contains(&board.id))
                {
                    return false;
                }
                #[cfg(target_os = "linux")]
                if let Some(parent) = linux_usb_parent(source, "block") {
                    return same_linux_usb(parent.as_ref(), info);
                }
                let _ = (source, info);
                volumes
                    .iter()
                    .filter(|(_, _, candidate)| candidate == mcu)
                    .count()
                    == 1
            })
            .map(|(index, _)| index)
            .collect();
        if let [index] = matches.as_slice() {
            if devices[*index].volume.is_none() {
                devices[*index].volume = Some(path.clone());
            }
        } else {
            let name = if let [board] = profiles.as_slice() {
                board.name.clone()
            } else {
                format!("{} BOOTSEL drive", mcu.to_ascii_uppercase())
            };
            devices.push(Device {
                id: format!("volume:{}", path.display()),
                attachment: format!("{}:{mcu}", source.display()),
                name,
                volume: Some(path.clone()),
                board_candidates: profiles.iter().map(|board| board.id.clone()).collect(),
                boot_protocol: Some(Protocol::Uf2),
                ..Device::default()
            });
        }
    }

    for device in &mut devices {
        device.ports.sort();
        device.ports.dedup();
    }
    for probe in crate::flash::probe::list() {
        let vid = Some(probe.vendor_id);
        let pid = Some(probe.product_id);
        let serial = probe.serial_number;
        let parents: Vec<_> = devices
            .iter()
            .filter(|d| {
                !d.id.starts_with("probe:") && d.vid == vid && d.pid == pid && d.serial == serial
            })
            .collect();
        let location = if let [parent] = parents.as_slice() {
            parent.location.clone()
        } else {
            None
        };
        devices.push(Device {
            id: format!("probe:{}", probe.selector),
            attachment: format!("probe:{}", probe.selector),
            name: probe.name,
            vid,
            pid,
            serial,
            location,
            ..Device::default()
        });
    }
    #[cfg(target_os = "windows")]
    windows::add_access_issues(&usb, &mut devices);
    #[cfg(target_os = "linux")]
    add_linux_access_issues(&usb, &mut devices);
    #[cfg(target_os = "macos")]
    add_macos_access_issues(&mut devices);
    devices.sort_by(|left, right| left.id.cmp(&right.id));
    if devices.is_empty() && warnings.len() == 2 {
        bail!(warnings.join(". "));
    }
    Ok((devices, warnings))
}

fn clean_label(text: &str) -> String {
    text.chars()
        .filter(|character| !character.is_control())
        .collect()
}

pub(crate) const USB_SERIAL_BRIDGES: &[(u16, u16, &str)] = &[
    (0x10c4, 0xea60, "CP210x USB-UART bridge"),
    (0x10c4, 0xea70, "CP2105 USB-UART bridge"),
    (0x10c4, 0xea71, "CP2108 USB-UART bridge"),
    (0x1a86, 0x7523, "CH340 USB-UART bridge"),
    (0x1a86, 0x5523, "CH341 USB-UART bridge"),
    (0x1a86, 0x55d4, "CH9102 USB-UART bridge"),
    (0x0403, 0x6001, "FTDI USB-UART bridge"),
    (0x0403, 0x6015, "FTDI USB-UART bridge"),
    (0x067b, 0x2303, "PL2303 USB-UART bridge"),
    (0x303a, 0x1001, "Espressif USB Serial/JTAG"),
];

#[cfg(target_os = "macos")]
fn add_macos_access_issues(devices: &mut [Device]) {
    for device in devices {
        if !device.ports.is_empty() || device.boot_protocol.is_some() {
            continue;
        }
        let bridge = USB_SERIAL_BRIDGES
            .iter()
            .find(|&&(vid, pid, _)| device.vid == Some(vid) && device.pid == Some(pid));
        if let Some(&(vid, _, bridge)) = bridge {
            let driver = match vid {
                0x10c4 => {
                    "Check the Silicon Labs CP210x VCP driver at https://www.silabs.com/software-and-tools/usb-to-uart-bridge-vcp-drivers"
                }
                0x1a86 => {
                    "Check the WCH macOS driver at https://www.wch-ic.com/downloads/CH34XSER_MAC_ZIP.html"
                }
                _ => "Check the USB bridge manufacturer's macOS support.",
            };
            device.access.push(AccessIssue {
                transport: AccessTransport::Serial,
                reason: AccessReason::SerialUnavailable,
                os_code: None,
                interface: None,
                port: None,
                message: format!("{bridge} has no serial endpoint. Approve the USB accessory in macOS and reconnect. If the port is still missing, run fff setup --check. {driver}"),
                windows_instance: None,
            });
        }
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn linux_permission_issue(
    transport: AccessTransport,
    path: Option<&Path>,
    os_code: Option<u32>,
) -> AccessIssue {
    let subject = path.map_or_else(
        || match transport {
            AccessTransport::Serial => "the selected serial port".into(),
            AccessTransport::Uf2Drive => "the selected BOOTSEL volume".into(),
            _ => "the selected USB device".into(),
        },
        |path| path.display().to_string(),
    );
    let message = if transport == AccessTransport::Uf2Drive {
        format!(
            "Cannot write to {subject}. Mount the BOOTSEL volume read-write with access for your account."
        )
    } else {
        let sudo = if unsafe { libc::geteuid() } == 0 {
            ""
        } else {
            " For a one-time retry, run the same FFF command with sudo."
        };
        format!(
            "Linux denied access to {subject}. Run fff setup, reconnect the device and start a fresh login session if group membership changed.{sudo}"
        )
    };
    AccessIssue {
        transport,
        reason: AccessReason::PermissionDenied,
        os_code,
        interface: None,
        port: path
            .filter(|_| transport == AccessTransport::Serial)
            .map(Path::to_owned),
        windows_instance: None,
        message,
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn linux_path_access_issue(
    path: &Path,
    transport: AccessTransport,
) -> Option<AccessIssue> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};

    let name = CString::new(path.as_os_str().as_bytes()).ok()?;
    // Check the effective account without opening a device or toggling its signals.
    let result = unsafe {
        libc::faccessat(
            libc::AT_FDCWD,
            name.as_ptr(),
            libc::R_OK | libc::W_OK,
            libc::AT_EACCESS,
        )
    };
    if result == 0 {
        return None;
    }
    let error = std::io::Error::last_os_error();
    (error.kind() == std::io::ErrorKind::PermissionDenied
        || (transport == AccessTransport::Uf2Drive && error.raw_os_error() == Some(libc::EROFS)))
    .then(|| {
        linux_permission_issue(
            transport,
            Some(path),
            error.raw_os_error().map(|code| code as u32),
        )
    })
}

#[cfg(target_os = "linux")]
fn add_linux_access_issues(usb: &[nusb::DeviceInfo], devices: &mut [Device]) {
    for (index, device) in devices.iter_mut().enumerate() {
        device.access.extend(
            device
                .ports
                .iter()
                .filter(|port| port.is_absolute())
                .filter_map(|port| linux_path_access_issue(port, AccessTransport::Serial)),
        );
        device.access.extend(
            device
                .volume
                .as_deref()
                .and_then(|volume| linux_path_access_issue(volume, AccessTransport::Uf2Drive)),
        );
        let direct_usb = device.programmer().is_some()
            || device.id.starts_with("probe:")
            || device.pico_reset_interface.is_some()
            || matches!(
                device.boot_protocol,
                Some(Protocol::Uf2 | Protocol::Stm32Dfu | Protocol::ArduinoDfu)
            );
        if !direct_usb {
            continue;
        }
        let info = usb.get(index).or_else(|| {
            device.location.as_ref().and_then(|location| {
                usb.iter()
                    .find(|info| usb_location(info).as_ref() == Some(location))
            })
        });
        if let Some(info) = info {
            let path = PathBuf::from(format!(
                "/dev/bus/usb/{:03}/{:03}",
                info.busnum(),
                info.device_address()
            ));
            device
                .access
                .extend(linux_path_access_issue(&path, AccessTransport::DirectUsb));
        }
    }
}

fn add_port(device: &mut Device, path: PathBuf) {
    #[cfg(target_os = "linux")]
    if let Some(interface) = linux_interface(&path) {
        device.interfaces.insert(path.clone(), interface);
    }
    #[cfg(target_os = "macos")]
    if path
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.starts_with("tty."))
    {
        let callout = path.with_file_name(
            path.file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .replacen("tty.", "cu.", 1),
        );
        if callout.exists() {
            device.ports.push(callout);
            return;
        }
    }
    device.ports.push(path);
}

fn matches_serial_location(info: &nusb::DeviceInfo, location: &serialport::Location) -> bool {
    #[cfg(target_os = "macos")]
    let same_bus = location.bus_id().parse::<u8>().ok() == Some((info.location_id() >> 24) as u8);
    #[cfg(not(target_os = "macos"))]
    let same_bus =
        info.bus_id().trim_start_matches('0') == location.bus_id().trim_start_matches('0');
    same_bus && info.port_chain() == location.port_chain()
}

#[cfg(target_os = "linux")]
fn same_linux_usb(parent: &Path, info: &nusb::DeviceInfo) -> bool {
    parent == info.sysfs_path()
        || fs::canonicalize(info.sysfs_path()).is_ok_and(|usb| usb == parent)
}

#[cfg(target_os = "windows")]
fn windows_serial_instances() -> BTreeMap<String, Vec<String>> {
    use std::{mem::size_of, ptr};
    use windows_sys::Win32::{
        Devices::DeviceAndDriverInstallation::{
            CM_Get_Parent, CR_SUCCESS, DICS_FLAG_GLOBAL, DIGCF_PRESENT, DIREG_DEV,
            GUID_DEVCLASS_PORTS, HDEVINFO, SP_DEVINFO_DATA, SetupDiEnumDeviceInfo,
            SetupDiGetClassDevsW, SetupDiOpenDevRegKey,
        },
        Foundation::{ERROR_SUCCESS, INVALID_HANDLE_VALUE},
        System::Registry::{KEY_READ, REG_SZ, RegCloseKey, RegQueryValueExW},
    };

    let set = unsafe {
        SetupDiGetClassDevsW(
            &GUID_DEVCLASS_PORTS,
            ptr::null(),
            ptr::null_mut(),
            DIGCF_PRESENT,
        )
    };
    if set == INVALID_HANDLE_VALUE as HDEVINFO {
        return BTreeMap::new();
    }
    let set = windows::InfoSet(set);
    let mut result = BTreeMap::new();
    let port_name: Vec<u16> = "PortName\0".encode_utf16().collect();
    for index in 0.. {
        let mut data = SP_DEVINFO_DATA {
            cbSize: size_of::<SP_DEVINFO_DATA>() as u32,
            ..Default::default()
        };
        if unsafe { SetupDiEnumDeviceInfo(set.0, index, &mut data) } == 0 {
            break;
        }
        let key =
            unsafe { SetupDiOpenDevRegKey(set.0, &data, DICS_FLAG_GLOBAL, 0, DIREG_DEV, KEY_READ) };
        if key == INVALID_HANDLE_VALUE {
            continue;
        }
        let mut value = [0u16; 64];
        let mut length = size_of::<[u16; 64]>() as u32;
        let mut kind = 0;
        let status = unsafe {
            RegQueryValueExW(
                key,
                port_name.as_ptr(),
                ptr::null(),
                &mut kind,
                value.as_mut_ptr().cast(),
                &mut length,
            )
        };
        unsafe { RegCloseKey(key) };
        if status != ERROR_SUCCESS || kind != REG_SZ {
            continue;
        }
        let end = value
            .iter()
            .position(|&character| character == 0)
            .unwrap_or(value.len());
        let port = String::from_utf16_lossy(&value[..end]).to_ascii_uppercase();
        let mut instance = data.DevInst;
        let mut ancestors = Vec::new();
        for _ in 0..16 {
            if let Some(id) = windows::instance_id(instance) {
                ancestors.push(id);
            }
            let mut parent = 0;
            if unsafe { CM_Get_Parent(&mut parent, instance, 0) } != CR_SUCCESS {
                break;
            }
            instance = parent;
        }
        if !ancestors.is_empty() {
            result.insert(port, ancestors);
        }
    }
    result
}

#[cfg(target_os = "linux")]
fn linux_class_path(path: &Path, class: &str) -> Option<PathBuf> {
    let node = fs::canonicalize(path).ok()?;
    fs::canonicalize(Path::new("/sys/class").join(class).join(node.file_name()?)).ok()
}

#[cfg(target_os = "linux")]
pub(crate) fn linux_usb_parent(path: &Path, class: &str) -> Option<PathBuf> {
    linux_class_path(path, class)?
        .ancestors()
        .find(|parent| parent.join("idVendor").is_file() && parent.join("idProduct").is_file())
        .map(Path::to_owned)
}

#[cfg(target_os = "linux")]
fn linux_interface(path: &Path) -> Option<u8> {
    for parent in linux_class_path(path, "tty")?.ancestors() {
        if let Ok(value) = fs::read_to_string(parent.join("bInterfaceNumber")) {
            return u8::from_str_radix(value.trim(), 16).ok();
        }
    }
    None
}

#[cfg(target_os = "linux")]
fn add_linux_serial_links(usb: &[nusb::DeviceInfo], devices: &mut [Device]) {
    let Ok(links) = fs::read_dir("/dev/serial/by-id") else {
        return;
    };
    for link in links.flatten() {
        let path = link.path();
        let Some(index) = linux_usb_parent(&path, "tty").and_then(|parent| {
            usb.iter()
                .position(|info| same_linux_usb(parent.as_ref(), info))
        }) else {
            continue;
        };
        let device = &mut devices[index];
        if !device.matches_port(&path) {
            add_port(device, path.clone());
        }
        device.serial_by_id.push(path);
    }
    for device in devices {
        device.serial_by_id.sort_unstable();
    }
}

#[cfg(target_os = "linux")]
fn mounts() -> Vec<(PathBuf, PathBuf)> {
    use std::{ffi::OsString, os::unix::ffi::OsStringExt};

    fn decode(value: &[u8]) -> PathBuf {
        let mut bytes = Vec::new();
        let mut index = 0;
        while index < value.len() {
            if value[index] == b'\\'
                && index + 3 < value.len()
                && let Ok(octal) = std::str::from_utf8(&value[index + 1..index + 4])
                && let Ok(byte) = u8::from_str_radix(octal, 8)
            {
                bytes.push(byte);
                index += 4;
            } else {
                bytes.push(value[index]);
                index += 1;
            }
        }
        PathBuf::from(OsString::from_vec(bytes))
    }

    fs::read("/proc/self/mountinfo")
        .unwrap_or_default()
        .split(|byte| *byte == b'\n')
        .filter_map(|line| {
            let fields: Vec<_> = line.split(|byte| *byte == b' ').collect();
            let separator = fields.iter().position(|field| *field == b"-")?;
            let source = decode(fields.get(separator + 2)?);
            source
                .starts_with("/dev/")
                .then(|| (decode(fields[4]), source))
        })
        .collect()
}

#[cfg(target_os = "macos")]
fn mounts() -> Vec<(PathBuf, PathBuf)> {
    use std::{ffi::CStr, os::unix::ffi::OsStrExt, ptr};
    static MOUNTS: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let Ok(_lock) = MOUNTS.lock() else {
        return Vec::new();
    };
    let mut entries = ptr::null_mut();
    // getmntinfo keeps the array valid until the next call in this process.
    let count = unsafe { libc::getmntinfo(&mut entries, libc::MNT_NOWAIT) };
    if count <= 0 || entries.is_null() {
        return Vec::new();
    }
    unsafe { std::slice::from_raw_parts(entries, count as usize) }
        .iter()
        .filter_map(|entry| {
            let mount = unsafe { CStr::from_ptr(entry.f_mntonname.as_ptr()) };
            let source = unsafe { CStr::from_ptr(entry.f_mntfromname.as_ptr()) };
            let path = Path::new(std::ffi::OsStr::from_bytes(mount.to_bytes()));
            path.starts_with("/Volumes").then(|| {
                (
                    path.to_owned(),
                    PathBuf::from(std::ffi::OsStr::from_bytes(source.to_bytes())),
                )
            })
        })
        .collect()
}

#[cfg(target_os = "windows")]
fn mounts() -> Vec<(PathBuf, PathBuf)> {
    use windows_sys::Win32::Storage::FileSystem::{GetDriveTypeW, GetLogicalDrives};
    let drives = unsafe { GetLogicalDrives() };
    (0..26)
        .filter(|index| drives & (1 << index) != 0)
        .filter_map(|index| {
            let letter = b'A' + index;
            let name = [letter as u16, b':' as u16, b'\\' as u16, 0];
            let drive_type = unsafe { GetDriveTypeW(name.as_ptr()) };
            let removable = drive_type == 2 || drive_type == 3;
            let path = PathBuf::from(format!("{}:\\", char::from(letter)));
            removable.then(|| (path.clone(), path))
        })
        .collect()
}

pub fn volume_mcu(path: &Path) -> Option<&'static str> {
    use std::io::Read;
    let mut text = String::new();
    fs::File::open(path.join("INFO_UF2.TXT"))
        .ok()?
        .take(4096)
        .read_to_string(&mut text)
        .ok()?;
    let text = text.to_ascii_lowercase();
    let board_id = text
        .lines()
        .find_map(|line| line.strip_prefix("board-id:").map(str::trim));
    if let Some(board) = boards::all().iter().find(|board| {
        board
            .uf2_board_id
            .as_deref()
            .zip(board_id)
            .is_some_and(|(expected, detected)| expected.eq_ignore_ascii_case(detected))
    }) {
        Some(&board.mcu)
    } else if text.contains("rp2350") || text.contains("pico 2") {
        Some("rp2350")
    } else if text.contains("rpi-rp2")
        || text.contains("rp2040")
        || text.contains("raspberry pi pico")
    {
        Some("rp2040")
    } else {
        None
    }
}

#[cfg(test)]
#[test]
fn feather_volume_requires_a_known_uf2_board_id() -> Result<()> {
    let mount = tempfile::tempdir()?;
    let info = mount.path().join("INFO_UF2.TXT");
    fs::write(&info, "Model: Feather M4\r\nBoard-ID: SAMD51J19A-other\r\n")?;
    assert_eq!(volume_mcu(mount.path()), None);
    fs::write(
        &info,
        "Model: Feather M4\r\nBoard-ID: SAMD51J19A-FeatherM4-v0\r\n",
    )?;
    assert_eq!(volume_mcu(mount.path()), Some("samd51j19a"));
    Ok(())
}

pub fn by_id<'a>(devices: &'a [Device], id: &str) -> Result<&'a Device> {
    let mut matches = devices.iter().filter(|device| device.id == id);
    let device = matches
        .next()
        .ok_or_else(|| anyhow!("Device `{id}` is unavailable."))?;
    if matches.next().is_some() {
        bail!("Device ID `{id}` is ambiguous. Select the target again.");
    }
    Ok(device)
}

pub const POLL_INTERVAL: Duration = Duration::from_millis(220);
pub const IDENTIFY_TIMEOUT: Duration = Duration::from_secs(30);
pub(crate) const SETTLE: Duration = Duration::from_millis(900);

pub enum Identification<'a> {
    Pending,
    Selected(&'a Device),
    Repeat(BTreeSet<String>),
    TimedOut,
}

pub struct Round {
    started: Instant,
    baseline: BTreeMap<String, Device>,
    candidates: BTreeSet<String>,
    removed: BTreeSet<String>,
    returned: BTreeSet<String>,
    changed: Instant,
}

impl Round {
    pub fn new(devices: &[Device], candidates: BTreeSet<String>, now: Instant) -> Self {
        Self {
            started: now,
            baseline: devices
                .iter()
                .cloned()
                .map(|device| (device.id.clone(), device))
                .collect(),
            candidates,
            removed: BTreeSet::new(),
            returned: BTreeSet::new(),
            changed: now,
        }
    }

    pub fn note_removals(&mut self, attachments: &[String], now: Instant) {
        for (id, before) in &self.baseline {
            if attachments.contains(&before.attachment) {
                let newly_removed = self.removed.insert(id.clone());
                let removed_again = self.returned.remove(id);
                if newly_removed || removed_again {
                    self.changed = now;
                }
            }
        }
    }

    pub fn observe<'a>(&mut self, devices: &'a [Device], now: Instant) -> Identification<'a> {
        let attached: BTreeMap<_, _> = devices.iter().map(|device| (&device.id, device)).collect();
        for (id, before) in &self.baseline {
            match attached.get(id) {
                None => {
                    let newly_removed = self.removed.insert(id.clone());
                    let removed_again = self.returned.remove(id);
                    if newly_removed || removed_again {
                        self.changed = now;
                    }
                }
                Some(after) => {
                    let instance_changed = !before.same_attachment(after);
                    if instance_changed && self.removed.insert(id.clone()) {
                        self.changed = now;
                    }
                    if self.removed.contains(id)
                        && before.vid == after.vid
                        && before.pid == after.pid
                        && (before.serial.is_none() || before.serial == after.serial)
                        && self.returned.insert(id.clone())
                    {
                        self.changed = now;
                    }
                }
            }
        }
        if !self.removed.is_empty()
            && self.removed == self.returned
            && now.duration_since(self.changed) >= SETTLE
        {
            if self.removed.len() == 1
                && let Some(id) = self.returned.first()
                && (self.candidates.is_empty() || self.candidates.contains(id))
                && let Some(selected) = attached.get(id)
            {
                return Identification::Selected(selected);
            }
            let candidates = if self.candidates.is_empty() {
                self.returned.clone()
            } else {
                self.candidates
                    .intersection(&self.returned)
                    .cloned()
                    .collect()
            };
            return Identification::Repeat(candidates);
        }
        if now.duration_since(self.started) >= IDENTIFY_TIMEOUT {
            if self.removed.len() > 1 {
                let candidates = if self.candidates.is_empty() {
                    self.removed.clone()
                } else {
                    self.candidates
                        .intersection(&self.removed)
                        .cloned()
                        .collect()
                };
                return Identification::Repeat(candidates);
            }
            return Identification::TimedOut;
        }
        Identification::Pending
    }
}

#[derive(Default)]
pub struct Hotplug {
    watch: Option<HotplugWatch>,
}

impl Hotplug {
    pub fn start() -> Self {
        Self {
            watch: nusb::watch_devices().ok(),
        }
    }

    pub fn removals(&mut self) -> Vec<String> {
        let Some(watch) = self.watch.as_mut() else {
            return Vec::new();
        };
        let mut context = TaskContext::from_waker(Waker::noop());
        let mut detached = Vec::new();
        while let Poll::Ready(Some(event)) = Pin::new(&mut *watch).poll_next(&mut context) {
            if let HotplugEvent::Disconnected(id) = event {
                detached.push(format!("{id:?}"));
            }
        }
        detached
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usb_profiles_distinguish_bridge_boot_and_sketch_across_samd_boards() {
        for (pid, expected, boot) in [
            (0x0058, "arduino-nano-every", None),
            (0x5058, "arduino-nano-every-muxto", Some(Protocol::Bossac)),
            (0x8057, "arduino-nano-33-iot", None),
            (0x0057, "arduino-nano-33-iot", Some(Protocol::Bossac)),
        ] {
            let (profiles, protocol) = usb_profiles(0x2341, pid, None);
            assert_eq!(
                profiles.iter().map(|b| b.id.as_str()).collect::<Vec<_>>(),
                [expected]
            );
            assert_eq!(protocol, boot);
        }
        let (unknown, protocol) = usb_profiles(0x1234, 0x5058, Some("MuxTO BL"));
        assert!(unknown.is_empty() && protocol.is_none());
    }

    #[test]
    fn picoboot_needs_a_physical_rom_connection_but_no_mounted_drive() -> Result<()> {
        let pico = boards::get("pico")?;
        let mut device = Device {
            vid: Some(0x2e8a),
            pid: Some(0x0003),
            boot_protocol: Some(Protocol::Uf2),
            board_candidates: vec![pico.id.clone()],
            ..Device::default()
        };
        assert!(device.boot_ready(Protocol::Picoboot));
        assert!(!device.boot_ready(Protocol::Uf2));
        assert!(device.compatible_protocol(pico, Protocol::Picoboot));
        assert!(!device.compatible_protocol(boards::get("pico-2")?, Protocol::Picoboot));
        assert!(!device.compatible_protocol(pico, Protocol::Stm32Dfu));
        device.vid = None;
        device.pid = None;
        device.volume = Some("drive-only".into());
        assert!(device.boot_ready(Protocol::Uf2));
        assert!(!device.compatible_protocol(pico, Protocol::Picoboot));
        Ok(())
    }

    #[test]
    fn pico_sdk_reset_does_not_require_a_serial_port_and_respects_selected_board() -> Result<()> {
        let mut device = Device {
            location: Some("usb:1:2".into()),
            pico_reset_interface: Some(2),
            board_candidates: vec!["pico".into()],
            ..Device::default()
        };
        let pico = boards::get("pico")?;
        assert!(device.can_restart_into_uf2(pico));
        assert_eq!(
            crate::detection::boot_entry(&device, pico),
            crate::detection::BootEntry::PicoReset
        );
        assert!(!device.can_pico_reset(boards::get("pico-2")?));
        device.location = None;
        assert!(!device.can_pico_reset(pico));
        Ok(())
    }

    #[test]
    fn dfu_endpoint_accepts_alternate_dfu_profiles_without_guessing_the_mcu() {
        let (_, boot_protocol) = usb_profiles(0x0483, 0xdf11, None);
        assert_eq!(boot_protocol, Some(Protocol::Stm32Dfu));
        let endpoint = Device {
            boot_protocol,
            ..Device::default()
        };
        for profile in ["btt-octopus-v1.1-f446", "stm32f401cc", "stm32f411ce"] {
            let board = boards::get(profile).unwrap();
            assert!(endpoint.compatible_protocol(board, Protocol::Stm32Dfu));
            assert!(endpoint.compatible(board));
        }
        assert!(
            !endpoint.compatible_protocol(boards::get("stm32f103c8").unwrap(), Protocol::Stm32Dfu)
        );
    }

    #[test]
    fn due_application_and_rom_bootloader_resolve_to_the_same_native_profile() {
        let (boot, protocol) = usb_profiles(0x03eb, 0x6124, None);
        assert_eq!(protocol, Some(Protocol::SamBa));
        assert_eq!(boot.len(), 1);
        assert_eq!(boot[0].id, "arduino-due-native");
        for (vid, pid, product) in [
            (0x1209, 0x0001, "FFF Arduino Due Blink"),
            (0x1d50, 0x614e, "P400_Printhead_Motherboard_sam3x8e"),
        ] {
            let (application, protocol) = usb_profiles(vid, pid, Some(product));
            assert_eq!(protocol, None);
            assert_eq!(application.len(), 1);
            assert_eq!(application[0].id, boot[0].id);
        }
    }

    fn attached(id: &str, connection: &str) -> Device {
        Device {
            id: id.into(),
            attachment: connection.into(),
            vid: Some(0x2341),
            pid: Some(0x0043),
            ..Device::default()
        }
    }

    #[test]
    fn shared_rp2040_bootsel_id_preserves_every_compatible_profile() -> Result<()> {
        let volume = tempfile::tempdir()?;
        fs::write(
            volume.path().join("INFO_UF2.TXT"),
            "UF2 Bootloader v3.0\nModel: Raspberry Pi RP2\nBoard-ID: RPI-RP2\n",
        )?;
        assert_eq!(volume_mcu(volume.path()), Some("rp2040"));
        let profiles = boot_profile(0x2e8a, 0x0003, None);
        let device = Device {
            boot_protocol: Some(Protocol::Uf2),
            volume: Some(volume.path().to_owned()),
            board_candidates: profiles.iter().map(|board| board.id.clone()).collect(),
            ..Device::default()
        };
        for id in [
            "pico",
            "pico-w",
            "arduino-nano-rp2040-connect",
            "btt-skr-pico-v1.0",
        ] {
            let board = boards::get(id)?;
            assert!(device.compatible(board));
            assert!(!device.can_restart_into_uf2(board));
        }
        assert!(!device.compatible(boards::get("pico-2")?));
        Ok(())
    }

    #[test]
    fn automatic_uf2_entry_requires_a_matching_board_and_usb_location() -> Result<()> {
        let nano = boards::get("arduino-nano-rp2040-connect")?;
        let mut device = Device {
            ports: vec![PathBuf::from("port")],
            board_candidates: vec![nano.id.clone()],
            ..Device::default()
        };
        assert!(!device.can_restart_into_uf2(nano));
        device.location = Some("usb:1:2".into());
        assert!(device.can_restart_into_uf2(nano));
        assert!(!device.compatible(boards::get("pico")?));
        device.board_candidates.clear();
        assert!(device.compatible(nano));
        assert!(!device.can_restart_into_uf2(nano));
        Ok(())
    }

    #[test]
    fn one_reconnect_selects_the_physical_board() {
        let now = Instant::now();
        let other = attached("port2", "other");
        let mut round = Round::new(
            &[attached("port1", "original"), other.clone()],
            BTreeSet::new(),
            now,
        );
        assert!(matches!(
            round.observe(std::slice::from_ref(&other), now),
            Identification::Pending
        ));
        let snapshot = [attached("port1", "new-attachment"), other];
        assert!(matches!(
            round.observe(&snapshot, now),
            Identification::Pending
        ));
        match round.observe(&snapshot, now + SETTLE) {
            Identification::Selected(board) => assert_eq!(board.id, "port1"),
            _ => panic!("expected one identified board"),
        }
    }

    #[test]
    fn two_unplugs_narrow_then_repeat() {
        let now = Instant::now();
        let before = [
            attached("port1", "one"),
            attached("port2", "two"),
            attached("port3", "three"),
        ];
        let mut round = Round::new(&before, BTreeSet::new(), now);
        round.observe(&[before[2].clone()], now);
        let after = [
            attached("port1", "one-b"),
            attached("port2", "two-b"),
            before[2].clone(),
        ];
        round.observe(&after, now);
        let Identification::Repeat(candidates) = round.observe(&after, now + SETTLE) else {
            panic!("expected a narrowing round");
        };
        assert_eq!(candidates, BTreeSet::from(["port1".into(), "port2".into()]));
        let later = now + SETTLE;
        let mut round = Round::new(&after, candidates, later);
        let after = [
            after[0].clone(),
            attached("port2", "two-c"),
            after[2].clone(),
        ];
        round.observe(&after, later);
        assert!(
            matches!(round.observe(&after, later + SETTLE), Identification::Selected(board) if board.id == "port2")
        );
    }

    #[test]
    fn usb_disconnect_event_can_resolve_reused_instance_ids() {
        let now = Instant::now();
        let snapshot = [attached("port1", "same-id")];
        let mut round = Round::new(&snapshot, BTreeSet::new(), now);
        round.note_removals(&["same-id".into()], now);
        round.observe(&snapshot, now);
        assert!(matches!(
            round.observe(&snapshot, now + SETTLE),
            Identification::Selected(_)
        ));
    }

    #[test]
    fn a_replacement_with_a_different_serial_is_not_selected() {
        let now = Instant::now();
        let mut device = attached("port1", "original");
        device.serial = Some("unit-one".into());
        let mut round = Round::new(&[device.clone()], BTreeSet::new(), now);
        round.observe(&[], now);
        device.serial = Some("unit-two".into());
        device.attachment = "replacement".into();
        assert!(matches!(
            round.observe(&[device], now + IDENTIFY_TIMEOUT),
            Identification::TimedOut
        ));
    }

    #[test]
    fn revalidation_never_substitutes_a_different_serial_interface() -> Result<()> {
        let a = PathBuf::from("first-port");
        let b = PathBuf::from("second-port");
        let mut selected = Device {
            id: "usb:1".into(),
            attachment: "same-attachment".into(),
            ports: vec![a.clone()],
            interfaces: BTreeMap::from([(a.clone(), 0), (b.clone(), 1)]),
            ..Device::default()
        };
        let mut current = selected.clone();
        current.ports.push(b.clone());
        assert_eq!(
            selected
                .revalidate(std::slice::from_ref(&current))?
                .ports
                .as_slice(),
            std::slice::from_ref(&a)
        );
        current.ports = vec![b];
        assert!(selected.revalidate(std::slice::from_ref(&current)).is_err());
        current.ports.push(a.clone());
        selected.interfaces.insert(a, 2);
        assert!(selected.revalidate(&[current]).is_err());
        Ok(())
    }
}
