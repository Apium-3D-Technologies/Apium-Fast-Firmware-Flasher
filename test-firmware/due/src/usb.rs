//! Full-speed UOTGHS bus for the Due's native USB connector.
//!
//! Register layout follows SAM3X/A datasheet section 39. The packet/FIFO sequence
//! was checked against Kevin O'Connor's GPLv3 Klipper SAM3X USB driver.

use core::cell::RefCell;
use cortex_m::interrupt::{self, Mutex};
use usb_device::{
    Result, UsbDirection, UsbError,
    bus::{PollResult, UsbBus},
    endpoint::{EndpointAddress, EndpointType},
};

use crate::hardware::{read, wait_set, write};

const BASE: usize = 0x400a_c000;
const DEVCTRL: usize = BASE;
const DEVISR: usize = BASE + 4;
const DEVICR: usize = BASE + 8;
const DEVEPT: usize = BASE + 0x1c;
const CFG: usize = BASE + 0x100;
const STATUS: usize = BASE + 0x130;
const CLEAR: usize = BASE + 0x160;
const MASK: usize = BASE + 0x1c0;
const ENABLE: usize = BASE + 0x1f0;
const DISABLE: usize = BASE + 0x220;
const TXINI: u32 = 1;
const RXOUTI: u32 = 1 << 1;
const RXSTPI: u32 = 1 << 2;
const EORST: u32 = 1 << 3;
const FIFOCON: u32 = 1 << 14;
const STALLRQ: u32 = 1 << 19;
const DETACH: u32 = 1 << 8;
const FORCED_FS: u32 = 3 << 10;
const ENDPOINTS: usize = 4; // Control, CDC notifications, CDC OUT, CDC IN.

#[derive(Clone, Copy)]
struct Endpoint {
    direction: UsbDirection,
    kind: EndpointType,
    max_packet: u16,
    directions: u8,
}

#[derive(Default)]
struct State {
    in_flight: u16,
}

pub struct Sam3xBus {
    endpoints: [Option<Endpoint>; ENDPOINTS],
    state: Mutex<RefCell<State>>,
}

impl Sam3xBus {
    /// # Safety
    /// The caller must exclusively own UOTGHS and have enabled its peripheral and UTMI clocks.
    pub unsafe fn new() -> Self {
        Self {
            endpoints: [None; ENDPOINTS],
            state: Mutex::new(RefCell::new(State::default())),
        }
    }

    pub fn detach(&self) {
        write(DEVCTRL, read(DEVCTRL) | DETACH);
    }

    pub fn control_idle(&self) -> bool {
        critical(|cs| {
            self.state.borrow(cs).borrow().in_flight & 1 == 0
                && read(STATUS) & (RXSTPI | RXOUTI) == 0
        })
    }

    fn endpoint(&self, address: EndpointAddress) -> Result<Endpoint> {
        self.endpoints
            .get(address.index())
            .copied()
            .flatten()
            .filter(|ep| address.index() == 0 || ep.direction == address.direction())
            .ok_or(UsbError::InvalidEndpoint)
    }

    fn configure(&self) {
        // Reset and deallocate all banks, then allocate in ascending endpoint order.
        let mask = (1 << ENDPOINTS) - 1;
        write(DEVEPT, mask | (mask << 16));
        write(DEVEPT, 0);
        for index in (0..ENDPOINTS).rev() {
            write(CFG + 4 * index, 0);
        }
        for (index, ep) in self.endpoints.iter().enumerate() {
            if let Some(ep) = ep {
                let size = ep.max_packet.next_power_of_two().trailing_zeros() - 3;
                let direction = u32::from(index != 0 && ep.direction == UsbDirection::In) << 8;
                let kind = u32::from(ep.kind.to_bm_attributes()) << 11;
                write(DEVEPT, read(DEVEPT) | (1 << index));
                write(CFG + 4 * index, (1 << 1) | (size << 4) | direction | kind);
                wait_set(STATUS + 4 * index, 1 << 18); // CFGOK.
                write(ENABLE + 4 * index, 1 << 18); // Reset the data toggle.
                write(DISABLE + 4 * index, STALLRQ);
            }
        }
    }
}

impl UsbBus for Sam3xBus {
    fn alloc_ep(
        &mut self,
        direction: UsbDirection,
        address: Option<EndpointAddress>,
        kind: EndpointType,
        max_packet: u16,
        _interval: u8,
    ) -> Result<EndpointAddress> {
        if !(8..=64).contains(&max_packet) || matches!(kind, EndpointType::Isochronous { .. }) {
            return Err(UsbError::Unsupported);
        }
        let index = match address {
            Some(address) if address.direction() != direction => {
                return Err(UsbError::InvalidEndpoint);
            }
            Some(address) => address.index(),
            None if kind == EndpointType::Control => 0,
            None => (1..ENDPOINTS)
                .find(|&index| self.endpoints[index].is_none())
                .ok_or(UsbError::EndpointOverflow)?,
        };
        if index >= ENDPOINTS || (index == 0) != (kind == EndpointType::Control) {
            return Err(UsbError::InvalidEndpoint);
        }
        let direction_bit = 1 << u8::from(direction == UsbDirection::In);
        if let Some(ep) = &mut self.endpoints[index] {
            if index != 0 || ep.directions & direction_bit != 0 || ep.max_packet != max_packet {
                return Err(UsbError::InvalidEndpoint);
            }
            ep.directions |= direction_bit;
        } else {
            self.endpoints[index] = Some(Endpoint {
                direction,
                kind,
                max_packet,
                directions: direction_bit,
            });
        }
        Ok(EndpointAddress::from_parts(index, direction))
    }

    fn enable(&mut self) {
        // Software-select device mode, enable the OTG pads, and unfreeze the clock.
        write(BASE + 0x800, (1 << 25) | (1 << 15) | (1 << 12));
        wait_set(BASE + 0x804, 1 << 14); // CLKUSABLE.
        write(DEVCTRL, FORCED_FS | DETACH);
        write(DEVICR, u32::MAX);
        write(DEVCTRL, FORCED_FS);
    }

    fn reset(&self) {
        critical(|cs| {
            *self.state.borrow(cs).borrow_mut() = State::default();
            write(DEVCTRL, FORCED_FS);
            self.configure();
        });
    }

    fn set_device_address(&self, address: u8) {
        // usb-device calls this after the SET_ADDRESS status packet has been ACKed.
        // SAM3X requires separate writes for UADD and ADDEN.
        write(DEVCTRL, FORCED_FS | u32::from(address));
        write(DEVCTRL, FORCED_FS | u32::from(address) | (1 << 7));
    }

    fn poll(&self) -> PollResult {
        critical(|cs| {
            let status = read(DEVISR);
            if status & EORST != 0 {
                write(DEVICR, EORST);
                return PollResult::Reset;
            }
            // Poll directly, without enabling the NVIC or relying on interrupt masks.
            // Keep the UTMI clock running through suspend so reconnects need no IRQ.
            write(DEVICR, status & 0x7f);
            let mut state = self.state.borrow(cs).borrow_mut();
            let (mut ep_out, mut ep_in_complete, mut ep_setup) = (0, 0, 0);
            for index in 0..ENDPOINTS {
                if self.endpoints[index].is_none() {
                    continue;
                }
                let status = read(STATUS + 4 * index);
                let bit = 1 << index;
                if index == 0 && status & RXSTPI != 0 {
                    ep_setup |= bit;
                    state.in_flight &= !bit; // SETUP aborts any previous control transfer.
                } else {
                    if status & RXOUTI != 0 {
                        ep_out |= bit;
                    }
                    if status & TXINI != 0 && state.in_flight & bit != 0 {
                        state.in_flight &= !bit;
                        ep_in_complete |= bit;
                    }
                }
            }
            if ep_out | ep_in_complete | ep_setup == 0 {
                PollResult::None
            } else {
                PollResult::Data {
                    ep_out,
                    ep_in_complete,
                    ep_setup,
                }
            }
        })
    }

    fn write(&self, address: EndpointAddress, data: &[u8]) -> Result<usize> {
        let ep = self.endpoint(address)?;
        if address.direction() != UsbDirection::In {
            return Err(UsbError::InvalidEndpoint);
        }
        if data.len() > usize::from(ep.max_packet) {
            return Err(UsbError::BufferOverflow);
        }
        critical(|cs| {
            let index = address.index();
            let status = read(STATUS + 4 * index);
            let mut state = self.state.borrow(cs).borrow_mut();
            if status & TXINI == 0
                || state.in_flight & (1 << index) != 0
                || (index == 0 && status & (RXSTPI | RXOUTI) != 0)
            {
                return Err(UsbError::WouldBlock);
            }
            crate::hardware::write_fifo(index, data);
            state.in_flight |= 1 << index;
            write(CLEAR + 4 * index, TXINI);
            if index != 0 {
                write(DISABLE + 4 * index, FIFOCON);
            }
            Ok(data.len())
        })
    }

    fn read(&self, address: EndpointAddress, data: &mut [u8]) -> Result<usize> {
        self.endpoint(address)?;
        if address.direction() != UsbDirection::Out {
            return Err(UsbError::InvalidEndpoint);
        }
        critical(|_| {
            let index = address.index();
            let status = read(STATUS + 4 * index);
            let setup = index == 0 && status & RXSTPI != 0;
            if !setup && status & RXOUTI == 0 {
                return Err(UsbError::WouldBlock);
            }
            let count = ((status >> 20) & 0x7ff) as usize;
            if count > data.len() {
                return Err(UsbError::BufferOverflow);
            }
            crate::hardware::read_fifo(index, &mut data[..count]);
            write(
                CLEAR + 4 * index,
                if setup { RXSTPI | RXOUTI } else { RXOUTI },
            );
            if index != 0 {
                write(DISABLE + 4 * index, FIFOCON);
            }
            Ok(count)
        })
    }

    fn set_stalled(&self, address: EndpointAddress, stalled: bool) {
        if self.endpoint(address).is_err() {
            return;
        }
        let index = address.index();
        if stalled {
            write(ENABLE + 4 * index, STALLRQ);
        } else {
            write(DISABLE + 4 * index, STALLRQ);
            if index != 0 {
                // Control SETUP already selects DATA1. Only other endpoints need DATA0.
                write(ENABLE + 4 * index, 1 << 18);
            }
        }
    }

    fn is_stalled(&self, address: EndpointAddress) -> bool {
        self.endpoint(address).is_ok() && read(MASK + 4 * address.index()) & STALLRQ != 0
    }

    // Clock gating is intentionally unused. USB polling and blinking remain active.
    fn suspend(&self) {}
    fn resume(&self) {}
}

fn critical<R>(f: impl FnOnce(&interrupt::CriticalSection) -> R) -> R {
    #[cfg(not(test))]
    {
        interrupt::free(f)
    }
    #[cfg(test)]
    {
        // SAFETY: Each host test owns its bus and uses thread-local mock registers.
        let cs = unsafe { interrupt::CriticalSection::new() };
        f(&cs)
    }
}
