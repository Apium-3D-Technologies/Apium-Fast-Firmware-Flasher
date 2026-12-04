use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};
use nusb::{
    Endpoint, Interface as UsbInterface, MaybeFuture,
    descriptors::TransferType,
    transfer::{Bulk, ControlIn, ControlOut, ControlType, Direction, In, Out, Recipient},
};

use super::can::{Bus, Frame, Interface, Uuid};

const TIMEOUT: Duration = Duration::from_secs(2);
const FRAME_BYTES: usize = 20;

pub(super) fn enumerate() -> Result<Vec<Interface>> {
    let mut interfaces = Vec::new();
    for info in nusb::list_devices().wait()? {
        if !matches!(
            (info.vendor_id(), info.product_id()),
            (0x1d50, 0x606f) | (0x1209, 0x2323)
        ) {
            continue;
        }
        let Some(location) = crate::devices::usb_location(&info) else {
            continue;
        };
        let is_bridge = info
            .manufacturer_string()
            .is_some_and(|s| s.eq_ignore_ascii_case("klipper"));
        let bridge_uuid = is_bridge
            .then(|| info.serial_number().and_then(Uuid::from_bridge_serial))
            .flatten();
        // An unidentifiable Klipper bridge also cannot confirm whether a reset
        // will remove the adapter. Keep it out of the flash target list.
        if is_bridge && bridge_uuid.is_none() {
            continue;
        }
        interfaces.push(Interface {
            id: location.clone(),
            label: format!("{} · {location}", info.product_string().unwrap_or("gs_usb")),
            up: true,
            bridge_uuid,
            location: Some(location),
        });
    }
    interfaces.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(interfaces)
}

pub(super) struct Adapter {
    interface: UsbInterface,
    input: Endpoint<Bulk, In>,
    output: Endpoint<Bulk, Out>,
    received: VecDeque<Frame>,
}

impl Adapter {
    pub fn open(selected: &Interface, bitrate: Option<u32>) -> Result<Self> {
        let info = nusb::list_devices()
            .wait()?
            .find(|info| {
                matches!(
                    (info.vendor_id(), info.product_id()),
                    (0x1d50, 0x606f) | (0x1209, 0x2323)
                ) && crate::devices::usb_location(info) == selected.location
                    && (!info
                        .manufacturer_string()
                        .is_some_and(|m| m.eq_ignore_ascii_case("klipper"))
                        || info.serial_number().and_then(Uuid::from_bridge_serial)
                            == selected.bridge_uuid)
            })
            .context("The selected USB-CAN adapter disconnected")?;
        let device = info
            .open()
            .wait()
            .context("Opening USB-CAN adapter. On Windows check the device's WinUSB binding")?;
        let config = device.active_configuration()?;
        let (number, input, output) = config
            .interface_alt_settings()
            .find_map(|desc| {
                if desc.class() != 0xff || desc.alternate_setting() != 0 {
                    return None;
                }
                let mut input = None;
                let mut output = None;
                for ep in desc
                    .endpoints()
                    .filter(|ep| ep.transfer_type() == TransferType::Bulk)
                {
                    match ep.direction() {
                        Direction::In => input = Some(ep.address()),
                        Direction::Out => output = Some(ep.address()),
                    }
                }
                Some((desc.interface_number(), input?, output?))
            })
            .context("The selected adapter has no gs_usb bulk interface")?;
        let interface = device.claim_interface(number).wait().context(
            "Claiming USB-CAN adapter. Close other CAN tools and check WinUSB binding on Windows",
        )?;
        control(&interface, number, 0, 1, &0x0000beefu32.to_le_bytes())?;
        let caps = interface
            .control_in(
                ControlIn {
                    control_type: ControlType::Vendor,
                    recipient: Recipient::Interface,
                    request: 5,
                    value: 1,
                    index: u16::from(number),
                    length: 12,
                },
                TIMEOUT,
            )
            .wait()
            .context("Reading gs_usb capabilities")?;
        ensure!(
            caps.len() == 12 && caps[3] == 0,
            "FFF supports single-channel gs_usb adapters"
        );
        if selected.bridge_uuid.is_none() {
            let rate = bitrate.context("Supply the bus bitrate with --can-bitrate or use firmware with a CAN bitrate in its build metadata")?;
            let caps = interface
                .control_in(
                    ControlIn {
                        control_type: ControlType::Vendor,
                        recipient: Recipient::Interface,
                        request: 4,
                        value: 0,
                        index: 0,
                        length: 40,
                    },
                    TIMEOUT,
                )
                .wait()
                .context("Reading gs_usb bit timing capabilities")?;
            let timing = bit_timing(&caps, rate)?;
            let data = timing
                .into_iter()
                .flat_map(u32::to_le_bytes)
                .collect::<Vec<_>>();
            control(&interface, 0, 1, 0, &data)?;
        }
        let input = interface.endpoint::<Bulk, In>(input)?;
        let output = interface.endpoint::<Bulk, Out>(output)?;
        control(&interface, 0, 2, 0, &[1, 0, 0, 0, 0, 0, 0, 0])?;
        Ok(Self {
            interface,
            input,
            output,
            received: VecDeque::new(),
        })
    }
}

impl Drop for Adapter {
    fn drop(&mut self) {
        let _ = control(&self.interface, 0, 2, 0, &[0; 8]);
    }
}

impl Bus for Adapter {
    fn send(&mut self, frame: Frame) -> Result<()> {
        let mut data = [0; FRAME_BYTES];
        data[4..8].copy_from_slice(&u32::from(frame.id).to_le_bytes());
        data[8] = frame.bytes().len() as u8;
        data[12..12 + frame.bytes().len()].copy_from_slice(frame.bytes());
        let mut buffer = self.output.allocate(FRAME_BYTES);
        buffer.extend_from_slice(&data);
        self.output.submit(buffer);
        let result = self
            .output
            .wait_next_complete(TIMEOUT)
            .context("USB-CAN write timed out")?;
        result.status.context("USB-CAN write failed")?;
        ensure!(result.actual_len == FRAME_BYTES, "Incomplete USB-CAN write");
        Ok(())
    }

    fn receive(&mut self, timeout: Duration) -> Result<Option<Frame>> {
        let deadline = Instant::now() + timeout;
        while let Some(left) = deadline.checked_duration_since(Instant::now()) {
            if let Some(frame) = self.received.pop_front() {
                return Ok(Some(frame));
            }
            if self.input.pending() == 0 {
                let buffer = self.input.allocate(self.input.max_packet_size());
                self.input.submit(buffer);
            }
            let Some(result) = self.input.wait_next_complete(left) else {
                return Ok(None);
            };
            result.status.context("USB-CAN read failed")?;
            let (frames, remainder) = result.buffer[..result.actual_len].as_chunks::<FRAME_BYTES>();
            ensure!(remainder.is_empty(), "Malformed gs_usb bulk response");
            for frame in frames {
                if frame[..4] != [0xff; 4] || frame[9] != 0 {
                    continue;
                }
                let id = u32::from_le_bytes(frame[4..8].try_into()?);
                ensure!(
                    id & 0x20000040 != 0x20000040,
                    "CAN bus-off. Check bitrate, wiring and termination"
                );
                let len = usize::from(frame[8]);
                if id <= 0x7ff && len <= 8 {
                    self.received
                        .push_back(Frame::new(id as u16, &frame[12..12 + len]));
                }
            }
        }
        Ok(None)
    }
}

fn control(
    interface: &UsbInterface,
    index: u8,
    request: u8,
    value: u16,
    data: &[u8],
) -> Result<()> {
    interface
        .control_out(
            ControlOut {
                control_type: ControlType::Vendor,
                recipient: Recipient::Interface,
                request,
                value,
                index: u16::from(index),
                data,
            },
            TIMEOUT,
        )
        .wait()
        .with_context(|| format!("gs_usb control request {request}"))?;
    Ok(())
}

fn bit_timing(bytes: &[u8], rate: u32) -> Result<[u32; 5]> {
    ensure!(
        bytes.len() == 40 && (10_000..=1_000_000).contains(&rate),
        "Invalid classic CAN bitrate or adapter capabilities"
    );
    let mut fields = [0; 10];
    for (field, bytes) in fields.iter_mut().zip(bytes.as_chunks::<4>().0) {
        *field = u32::from_le_bytes(*bytes);
    }
    let [
        _,
        clock,
        t1_min,
        t1_max,
        t2_min,
        t2_max,
        sjw,
        brp_min,
        brp_max,
        increment,
    ] = fields;
    ensure!(
        (1..=64).contains(&t1_min)
            && (t1_min..=64).contains(&t1_max)
            && (1..=32).contains(&t2_min)
            && (t2_min..=32).contains(&t2_max)
            && sjw > 0
            && increment > 0
            && brp_min > 0
            && brp_min <= brp_max,
        "Invalid gs_usb timing limits"
    );
    let mut best = None;
    for t1 in t1_min..=t1_max {
        for t2 in t2_min..=t2_max {
            let quanta = 1 + t1 + t2;
            let denominator = rate * quanta;
            let brp = clock / denominator;
            if !clock.is_multiple_of(denominator)
                || !(brp_min..=brp_max).contains(&brp)
                || !(brp - brp_min).is_multiple_of(increment)
            {
                continue;
            }
            let score = ((1 + t1) * 1000 / quanta).abs_diff(if rate > 800_000 { 750 } else { 875 });
            if best.is_none_or(|(previous, _)| score < previous) {
                best = Some((score, [t1 / 2, t1 - t1 / 2, t2, 1, brp]));
            }
        }
    }
    best.map(|(_, timing)| timing)
        .context("The selected USB-CAN adapter cannot use the requested bitrate")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn derives_exact_bitrate_from_48_mhz_adapter() -> Result<()> {
        let registers: [u32; 10] = [0, 48_000_000, 1, 16, 1, 8, 4, 1, 1024, 1];
        let bytes = registers
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect::<Vec<_>>();
        for rate in [250_000, 500_000, 1_000_000] {
            let [prop, phase1, phase2, _, prescaler] = bit_timing(&bytes, rate)?;
            assert_eq!(
                48_000_000 / ((1 + prop + phase1 + phase2) * prescaler),
                rate
            );
        }
        assert!(bit_timing(&bytes, 934_567).is_err());
        Ok(())
    }
}
