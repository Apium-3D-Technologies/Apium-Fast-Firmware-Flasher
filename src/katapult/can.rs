use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};

use super::protocol::Link;

const ADMIN: u16 = 0x3f0;
const RESPONSE: u16 = 0x3f1;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Uuid([u8; 6]);

impl TryFrom<String> for Uuid {
    type Error = anyhow::Error;

    fn try_from(value: String) -> Result<Self> {
        value.parse()
    }
}

impl From<Uuid> for String {
    fn from(value: Uuid) -> Self {
        value.to_string()
    }
}

impl std::str::FromStr for Uuid {
    type Err = anyhow::Error;

    fn from_str(value: &str) -> Result<Self> {
        ensure!(
            value.len() == 12 && value.bytes().all(|b| b.is_ascii_hexdigit()),
            "CAN UUID must contain exactly 12 hexadecimal digits"
        );
        let mut bytes = [0; 6];
        for (index, byte) in bytes.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&value[index * 2..index * 2 + 2], 16)?;
        }
        Ok(Self(bytes))
    }
}

impl std::fmt::Display for Uuid {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for byte in self.0 {
            write!(out, "{byte:02x}")?;
        }
        Ok(())
    }
}

impl Uuid {
    pub fn bytes(self) -> [u8; 6] {
        self.0
    }

    fn node_id(self) -> u8 {
        let hash = self
            .0
            .into_iter()
            .fold(0u8, |hash, byte| hash.rotate_left(1) ^ byte);
        0xc0 | (hash & 0x3f)
    }

    /// Klipper and Katapult use the lower 48 bits of FastHash over the USB chip ID.
    pub fn from_bridge_serial(serial: &str) -> Option<Self> {
        if serial.len() != 24 || !serial.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let mut data = [0u8; 12];
        for (i, byte) in data.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&serial[i * 2..i * 2 + 2], 16).ok()?;
        }
        const M: u64 = 0x880355f21e6d1965;
        fn mix(mut v: u64) -> u64 {
            v ^= v >> 23;
            v = v.wrapping_mul(0x2127599bf4325c37);
            v ^ (v >> 47)
        }
        let mut h = 0xa16231a7u64 ^ (data.len() as u64).wrapping_mul(M);
        for part in data.chunks(8) {
            let mut word = [0; 8];
            word[..part.len()].copy_from_slice(part);
            h = (h ^ mix(u64::from_le_bytes(word))).wrapping_mul(M);
        }
        Some(Self(mix(h).to_le_bytes()[..6].try_into().ok()?))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Application {
    Configured,
    Klipper,
    Katapult,
    Unknown,
}

#[derive(Clone, Debug)]
pub(super) struct Frame {
    pub id: u16,
    data: [u8; 8],
    len: usize,
}

impl Frame {
    pub fn new(id: u16, bytes: &[u8]) -> Self {
        let mut data = [0; 8];
        data[..bytes.len()].copy_from_slice(bytes);
        Self {
            id,
            data,
            len: bytes.len(),
        }
    }

    pub fn bytes(&self) -> &[u8] {
        &self.data[..self.len]
    }
}

pub(super) trait Bus {
    fn send(&mut self, frame: Frame) -> Result<()>;
    fn receive(&mut self, timeout: Duration) -> Result<Option<Frame>>;
}

pub(super) fn query(bus: &mut dyn Bus, timeout: Duration) -> Result<Vec<(Uuid, Application)>> {
    bus.send(Frame::new(ADMIN, &[0]))?;
    let deadline = Instant::now() + timeout;
    let mut found = Vec::new();
    while let Some(left) = deadline.checked_duration_since(Instant::now()) {
        let Some(frame) = bus.receive(left)? else {
            break;
        };
        let data = frame.bytes();
        if frame.id != RESPONSE || data.len() < 7 || data[0] != 0x20 {
            continue;
        }
        let uuid = Uuid(data[1..7].try_into()?);
        let application = match data.get(7) {
            Some(1) => Application::Klipper,
            Some(0x11) => Application::Katapult,
            _ => Application::Unknown,
        };
        if !found.contains(&(uuid, application)) {
            found.push((uuid, application));
        }
    }
    Ok(found)
}

pub(super) fn request_bootloader(bus: &mut dyn Bus, uuid: Uuid) -> Result<()> {
    let mut payload = [2; 7];
    payload[1..].copy_from_slice(&uuid.0);
    bus.send(Frame::new(ADMIN, &payload))
}

pub(super) fn attach(bus: &mut dyn Bus, uuid: Uuid) -> Result<Node<'_>> {
    let mut payload = [0x11; 8];
    payload[1..7].copy_from_slice(&uuid.0);
    let node_id = uuid.node_id();
    let tx = 0x100 + u16::from(node_id) * 2;
    payload[7] = node_id;
    // Use a high node ID outside upstream's default Katapult slot. Never clear
    // other devices' IDs. A conflicting response fails before any write.
    let deadline = Instant::now() + Duration::from_millis(100);
    while let Some(left) = deadline.checked_duration_since(Instant::now()) {
        let Some(frame) = bus.receive(left)? else {
            break;
        };
        ensure!(
            frame.id != tx && frame.id != tx + 1,
            "CAN bus already has traffic on the Katapult session ID"
        );
    }
    bus.send(Frame::new(ADMIN, &payload))?;
    Ok(Node { bus, tx })
}

pub(super) struct Node<'a> {
    bus: &'a mut dyn Bus,
    tx: u16,
}

impl Link for Node<'_> {
    fn write(&mut self, data: &[u8]) -> Result<()> {
        for chunk in data.chunks(8) {
            self.bus.send(Frame::new(self.tx, chunk))?;
        }
        Ok(())
    }

    fn read(&mut self, data: &mut [u8], timeout: Duration) -> Result<usize> {
        let deadline = Instant::now() + timeout;
        while let Some(left) = deadline.checked_duration_since(Instant::now()) {
            let Some(frame) = self.bus.receive(left)? else {
                break;
            };
            if frame.id == self.tx + 1 {
                let bytes = frame.bytes();
                data.get_mut(..bytes.len())
                    .context("CAN receive buffer is too small")?
                    .copy_from_slice(bytes);
                return Ok(bytes.len());
            }
        }
        Ok(0)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, Eq, PartialEq)]
pub struct Interface {
    pub id: String,
    pub label: String,
    pub up: bool,
    pub bridge_uuid: Option<Uuid>,
    // USB location is stable across USB-CAN to CDC transitions.
    #[serde(skip)]
    pub(super) location: Option<String>,
}

pub(super) fn enumerate() -> Result<Vec<Interface>> {
    #[cfg(target_os = "linux")]
    {
        socket::enumerate()
    }
    #[cfg(not(target_os = "linux"))]
    {
        super::gs_usb::enumerate()
    }
}

pub(super) fn open(interface: &Interface, bitrate: Option<u32>) -> Result<Box<dyn Bus>> {
    if !interface.up {
        bail!(
            "CAN interface {} is down. Bring it up on the printer host and check its configured bitrate",
            interface.id
        );
    }
    #[cfg(target_os = "linux")]
    {
        let _ = bitrate;
        Ok(Box::new(socket::Socket::open(&interface.id)?))
    }
    #[cfg(not(target_os = "linux"))]
    {
        Ok(Box::new(super::gs_usb::Adapter::open(interface, bitrate)?))
    }
}

pub(super) fn check_bitrate(interface: &Interface, expected: Option<u32>) -> Result<()> {
    #[cfg(target_os = "linux")]
    if let Some(expected) = expected
        && interface.bridge_uuid.is_none()
        && let Ok(output) = std::process::Command::new("ip")
            .args(["-details", "-json", "link", "show", "dev", &interface.id])
            .output()
        && output.status.success()
        && let Ok(document) = serde_json::from_slice::<serde_json::Value>(&output.stdout)
        && let Some(actual) = document[0]
            .pointer("/linkinfo/info_data/bittiming/bitrate")
            .and_then(serde_json::Value::as_u64)
    {
        ensure!(
            actual == u64::from(expected),
            "CAN interface {} uses {actual} bit/s, but the selected firmware or bitrate requires {expected} bit/s",
            interface.id
        );
    }
    #[cfg(not(target_os = "linux"))]
    let _ = (interface, expected);
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    use super::*;

    #[derive(Default)]
    struct Mock {
        frames: VecDeque<Frame>,
        sent: Vec<Frame>,
    }

    impl Bus for Mock {
        fn send(&mut self, frame: Frame) -> Result<()> {
            self.sent.push(frame);
            Ok(())
        }

        fn receive(&mut self, _: Duration) -> Result<Option<Frame>> {
            Ok(self.frames.pop_front())
        }
    }

    #[test]
    fn uuid_from_bridge_serial_matches_the_reference_pair() -> Result<()> {
        let uuid = Uuid::from_bridge_serial("3D0052001450425539383920").unwrap();
        assert_eq!(uuid, "154aab036e6a".parse()?);
        assert_eq!(serde_json::to_value(uuid)?, "154aab036e6a");
        Ok(())
    }

    #[test]
    fn node_session_addresses_only_the_selected_uuid() -> Result<()> {
        let mut bus = Mock::default();
        let uuid: Uuid = "112233445566".parse()?;
        let id = uuid.node_id();
        let tx = 0x100 + u16::from(id) * 2;
        request_bootloader(&mut bus, uuid)?;
        attach(&mut bus, uuid)?.write(&[1; 14])?;
        assert_eq!(bus.sent[0].bytes(), [2, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66]);
        assert_eq!(
            bus.sent[1].bytes(),
            [0x11, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, id]
        );
        assert_eq!(bus.sent[2].id, tx);
        assert_eq!(bus.sent[2].bytes(), [1; 8]);
        assert_eq!(bus.sent[3].bytes(), [1; 6]);
        bus.frames.push_back(Frame::new(tx + 1, &[1, 2]));
        assert!(attach(&mut bus, uuid).is_err());
        assert_eq!(bus.sent.len(), 4);
        Ok(())
    }

    #[test]
    fn discovery_preserves_conflicting_applications_for_the_same_uuid() -> Result<()> {
        let mut bus = Mock::default();
        for app in [1, 0x11, 1] {
            bus.frames
                .push_back(Frame::new(RESPONSE, &[0x20, 1, 2, 3, 4, 5, 6, app]));
        }
        let uuid = "010203040506".parse()?;
        assert_eq!(
            query(&mut bus, Duration::from_secs(1))?,
            [(uuid, Application::Klipper), (uuid, Application::Katapult)]
        );
        assert_eq!(bus.sent.len(), 1);
        assert_eq!(bus.sent[0].bytes(), [0]);
        Ok(())
    }
}

#[cfg(target_os = "linux")]
mod socket {
    use std::{
        ffi::CString,
        fs, io,
        mem::size_of,
        os::fd::{AsRawFd, FromRawFd, OwnedFd},
        path::Path,
        thread,
    };

    use super::*;

    #[repr(C)]
    struct Address {
        family: libc::sa_family_t,
        index: libc::c_int,
        transport: [u8; 8],
    }

    pub fn enumerate() -> Result<Vec<Interface>> {
        let mut interfaces = Vec::new();
        for entry in fs::read_dir("/sys/class/net")? {
            let entry = entry?;
            let path = entry.path();
            if fs::read_to_string(path.join("type")).is_ok_and(|value| value.trim() == "280") {
                let id = entry.file_name().to_string_lossy().into_owned();
                let flags = fs::read_to_string(path.join("flags")).unwrap_or_default();
                let up = u32::from_str_radix(flags.trim().trim_start_matches("0x"), 16)
                    .is_ok_and(|flags| flags & libc::IFF_UP as u32 != 0);
                let usb = fs::canonicalize(path.join("device")).ok();
                let usb = usb
                    .as_deref()
                    .and_then(|path| path.ancestors().find(|p| p.join("idVendor").is_file()));
                let usb = usb.filter(|path| {
                    fs::read_to_string(path.join("idVendor")).is_ok_and(|v| v.trim() == "1d50")
                        && fs::read_to_string(path.join("idProduct"))
                            .is_ok_and(|p| p.trim() == "606f")
                        && fs::read_to_string(path.join("manufacturer"))
                            .is_ok_and(|m| m.trim().eq_ignore_ascii_case("klipper"))
                });
                let bridge_uuid = usb
                    .and_then(|path| fs::read_to_string(path.join("serial")).ok())
                    .and_then(|serial| Uuid::from_bridge_serial(serial.trim()));
                let location = usb.and_then(usb_location);
                interfaces.push(Interface {
                    label: id.clone(),
                    id,
                    up,
                    bridge_uuid,
                    location,
                });
            }
        }
        interfaces.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(interfaces)
    }

    fn usb_location(path: &Path) -> Option<String> {
        let bus = fs::read_to_string(path.join("busnum"))
            .ok()?
            .trim()
            .parse::<u8>()
            .ok()?;
        let ports = fs::read_to_string(path.join("devpath")).ok()?;
        super::super::usb_identity::location_on_linux(bus, ports.trim())
    }

    pub struct Socket(OwnedFd);

    impl Socket {
        pub fn open(name: &str) -> Result<Self> {
            let name = CString::new(name)?;
            // SAFETY: name is a NUL-terminated C string.
            let index = unsafe { libc::if_nametoindex(name.as_ptr()) };
            ensure!(
                index != 0,
                "CAN interface {} disappeared",
                name.to_string_lossy()
            );
            // SAFETY: successful socket() returns an owned descriptor.
            let fd = unsafe {
                libc::socket(
                    libc::AF_CAN,
                    libc::SOCK_RAW | libc::SOCK_CLOEXEC | libc::SOCK_NONBLOCK,
                    1,
                )
            };
            ensure!(fd >= 0, "Opening SocketCAN: {}", io::Error::last_os_error());
            let fd = unsafe { OwnedFd::from_raw_fd(fd) };
            // CAN_RAW_ERR_FILTER at SOL_CAN_RAW. Subscribe to bus-off.
            let filter = 0x40u32;
            let rc = unsafe {
                libc::setsockopt(fd.as_raw_fd(), 101, 2, (&filter as *const u32).cast(), 4)
            };
            ensure!(
                rc == 0,
                "Setting SocketCAN error filter: {}",
                io::Error::last_os_error()
            );
            let address = Address {
                family: libc::AF_CAN as _,
                index: index as _,
                transport: [0; 8],
            };
            // SAFETY: the C layout matches sockaddr_can and remains alive for bind().
            let rc = unsafe {
                libc::bind(
                    fd.as_raw_fd(),
                    (&address as *const Address).cast(),
                    size_of::<Address>() as _,
                )
            };
            ensure!(rc == 0, "Binding SocketCAN: {}", io::Error::last_os_error());
            Ok(Self(fd))
        }
    }

    impl Bus for Socket {
        fn send(&mut self, frame: Frame) -> Result<()> {
            let mut bytes = [0u8; 16];
            bytes[..4].copy_from_slice(&u32::from(frame.id).to_ne_bytes());
            bytes[4] = frame.len as u8;
            bytes[8..8 + frame.len].copy_from_slice(frame.bytes());
            let deadline = Instant::now() + Duration::from_secs(2);
            loop {
                // SAFETY: bytes is a complete initialized Linux can_frame.
                let len =
                    unsafe { libc::write(self.0.as_raw_fd(), bytes.as_ptr().cast(), bytes.len()) };
                if len == bytes.len() as isize {
                    return Ok(());
                }
                let error = io::Error::last_os_error();
                if Instant::now() >= deadline
                    || !matches!(
                        error.raw_os_error(),
                        Some(libc::ENOBUFS | libc::EAGAIN | libc::EINTR)
                    )
                {
                    return Err(error).context(
                        "Sending CAN frame. Check bus power, bitrate, wiring and termination",
                    );
                }
                thread::sleep(Duration::from_millis(2));
            }
        }

        fn receive(&mut self, timeout: Duration) -> Result<Option<Frame>> {
            let deadline = Instant::now() + timeout;
            while let Some(left) = deadline.checked_duration_since(Instant::now()) {
                let mut event = libc::pollfd {
                    fd: self.0.as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                };
                // SAFETY: event points to one initialized pollfd.
                let ready = unsafe {
                    libc::poll(
                        &mut event,
                        1,
                        left.as_millis().max(1).min(i32::MAX as u128) as i32,
                    )
                };
                if ready == 0 {
                    return Ok(None);
                }
                if ready < 0 {
                    let error = io::Error::last_os_error();
                    if error.kind() == io::ErrorKind::Interrupted {
                        continue;
                    }
                    return Err(error).context("Waiting for SocketCAN");
                }
                ensure!(
                    event.revents & libc::POLLIN != 0,
                    "CAN interface disconnected or went down"
                );
                let mut bytes = [0u8; 16];
                // SAFETY: bytes has room for one classic CAN frame.
                let received = unsafe {
                    libc::read(self.0.as_raw_fd(), bytes.as_mut_ptr().cast(), bytes.len())
                };
                if received < 0 {
                    let error = io::Error::last_os_error();
                    if matches!(
                        error.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                    ) {
                        continue;
                    }
                    return Err(error).context("Reading SocketCAN");
                }
                let id = u32::from_ne_bytes(bytes[..4].try_into()?);
                ensure!(
                    id & 0x20000000 == 0,
                    "CAN bus-off. Check power, wiring, termination and bitrate"
                );
                let len = usize::from(bytes[4]);
                if received == 16 && id <= 0x7ff && len <= 8 {
                    return Ok(Some(Frame::new(id as u16, &bytes[8..8 + len])));
                }
            }
            Ok(None)
        }
    }

    #[test]
    #[ignore = "requires a dedicated vcan0 interface"]
    fn exchanges_a_classic_can_frame_over_vcan() -> Result<()> {
        // A virtual interface has no hardware device. Never send the fixture
        // frames to a real adapter that happens to be named vcan0.
        ensure!(
            Path::new("/sys/devices/virtual/net/vcan0").is_dir()
                && Path::new("/sys/class/net/vcan0").canonicalize()?
                    == Path::new("/sys/devices/virtual/net/vcan0"),
            "Create a dedicated Linux vcan0 interface first"
        );
        let mut sender = Socket::open("vcan0")?;
        let mut receiver = Socket::open("vcan0")?;
        sender.send(Frame::new(0x5a5, &[1, 4, 9]))?;
        let frame = receiver
            .receive(Duration::from_secs(1))?
            .context("No frame on vcan0")?;
        assert_eq!(frame.id, 0x5a5);
        assert_eq!(frame.bytes(), [1, 4, 9]);
        Ok(())
    }
}
