use std::{
    io,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};

use crate::{
    devices::{self, Device},
    flash::Cancel,
};

use super::{can::Uuid, protocol::Link};

#[cfg(target_os = "linux")]
pub(super) fn location_on_linux(bus: u8, ports: &str) -> Option<String> {
    (!ports.is_empty() && ports != "0").then(|| format!("usb:{bus:03}:{ports}"))
}

pub(super) fn is_katapult(device: &Device) -> bool {
    matches!((device.vid, device.pid), (Some(0x1d50), Some(0x6177)))
}

pub(super) fn serial_bridge_targets() -> Result<Vec<(Device, Uuid)>> {
    Ok(devices::scan()?
        .into_iter()
        .filter_map(|device| {
            if !is_katapult(&device) || device.location.is_none() || device.ports.len() != 1 {
                return None;
            }
            let uuid = device
                .serial
                .as_deref()
                .and_then(Uuid::from_bridge_serial)?;
            Some((device, uuid))
        })
        .collect())
}

pub(super) fn wait_for_katapult(
    location: &str,
    uuid: Uuid,
    deadline: Instant,
    cancel: &Cancel,
    reboot_running: bool,
) -> Result<Device> {
    let mut requested = false;
    loop {
        let found = serial_bridge_targets()?
            .into_iter()
            .filter(|(device, found)| {
                device.location.as_deref() == Some(location) && *found == uuid
            })
            .collect::<Vec<_>>();
        match found.as_slice() {
            [(device, _)] => return Ok(device.clone()),
            [] => {}
            _ => anyhow::bail!("Multiple Katapult USB connections match the selected bridge"),
        }
        ensure!(
            !cancel.requested(),
            "Cancelled while waiting for Katapult USB"
        );
        if reboot_running
            && !requested
            && let Some(interface) = super::can::enumerate()?.into_iter().find(|interface| {
                interface.bridge_uuid == Some(uuid)
                    && interface.up
                    && interface.location.as_deref() == Some(location)
            })
        {
            requested = true;
            // ROM DFU may leave a valid Klipper application in place. If it
            // reaches its original USB connection, make the targeted jump.
            if let Ok(mut bus) = super::can::open(&interface, None) {
                let _ = super::can::request_bootloader(bus.as_mut(), uuid);
            }
        }
        ensure!(
            Instant::now() < deadline,
            "The selected bridge did not return as Katapult USB. Check its bootloader and use the same physical USB connection"
        );
        std::thread::sleep(devices::POLL_INTERVAL);
    }
}

pub(super) struct Serial(Box<dyn serialport::SerialPort>);

impl Serial {
    pub fn open(device: &Device) -> Result<Self> {
        let path = device.serial_path()?;
        crate::access::release_port(device)?;
        let path = path.to_str().context("Invalid Katapult serial path")?;
        let port = serialport::new(path, 250_000)
            .timeout(Duration::from_secs(2))
            .open()
            .with_context(|| {
                format!(
                    "Opening Katapult USB on {path}. Check serial permissions and close other tools"
                )
            })?;
        port.clear(serialport::ClearBuffer::Input)?;
        Ok(Self(port))
    }
}

impl Link for Serial {
    fn write(&mut self, data: &[u8]) -> Result<()> {
        self.0.set_timeout(Duration::from_secs(2))?;
        self.0.write_all(data).context("Writing to Katapult USB")
    }

    fn read(&mut self, data: &mut [u8], timeout: Duration) -> Result<usize> {
        self.0.set_timeout(timeout.max(Duration::from_millis(1)))?;
        match self.0.read(data) {
            Ok(len) => Ok(len),
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                ) =>
            {
                Ok(0)
            }
            Err(error) => Err(error).context("Reading Katapult USB"),
        }
    }
}
