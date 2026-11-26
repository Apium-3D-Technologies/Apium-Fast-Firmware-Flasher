//! Host-side UOTGHS register model for exercising the real bus and CDC stack.

use crate::{BootloaderTouch, usb::Sam3xBus};
use std::{cell::RefCell, collections::BTreeMap, vec::Vec};
use usb_device::{bus::UsbBusAllocator, prelude::*};
use usbd_serial::CdcAcmClass;

const BASE: usize = 0x400a_c000;
const STATUS: usize = BASE + 0x130;

#[derive(Default)]
struct Registers {
    words: BTreeMap<usize, u32>,
    received: Vec<u8>,
    sent: Vec<u8>,
    writes: Vec<(usize, u32)>,
}

std::thread_local! {
    static REGISTERS: RefCell<Registers> = RefCell::new(Registers::default());
}

pub(crate) mod hardware {
    use super::*;

    pub fn read(address: usize) -> u32 {
        REGISTERS.with_borrow(|regs| *regs.words.get(&address).unwrap_or(&0))
    }

    pub fn write(address: usize, value: u32) {
        REGISTERS.with_borrow_mut(|regs| {
            regs.words.insert(address, value);
            regs.writes.push((address, value));
            match address - BASE {
                0x08 => {
                    *regs.words.entry(BASE + 4).or_default() &= !value;
                }
                offset @ 0x100..=0x10c => {
                    regs.words.insert(
                        STATUS + offset - 0x100,
                        if value == 0 { 0 } else { (1 << 18) | 1 },
                    );
                }
                offset @ 0x160..=0x16c => {
                    *regs.words.entry(STATUS + offset - 0x160).or_default() &= !value;
                }
                offset @ 0x1f0..=0x1fc => {
                    *regs.words.entry(BASE + 0x1c0 + offset - 0x1f0).or_default() |= value;
                }
                offset @ 0x220..=0x22c => {
                    *regs.words.entry(BASE + 0x1c0 + offset - 0x220).or_default() &= !value;
                }
                0x800 => {
                    regs.words.insert(BASE + 0x804, 1 << 14);
                }
                _ => {}
            }
        });
    }

    pub fn wait_set(address: usize, mask: u32) {
        assert_eq!(read(address) & mask, mask);
    }

    pub fn write_fifo(index: usize, data: &[u8]) {
        assert_eq!(index, 0);
        REGISTERS.with_borrow_mut(|regs| regs.sent = data.to_vec());
    }

    pub fn read_fifo(index: usize, data: &mut [u8]) {
        assert_eq!(index, 0);
        REGISTERS.with_borrow(|regs| data.copy_from_slice(&regs.received[..data.len()]));
    }
}

fn incoming(data: &[u8], setup: bool) {
    REGISTERS.with_borrow_mut(|regs| {
        regs.received = data.to_vec();
        regs.words.insert(
            STATUS,
            (1 << 18) | ((data.len() as u32) << 20) | if setup { (1 << 2) | 1 } else { 1 << 1 },
        );
    });
}

fn ack() {
    REGISTERS.with_borrow_mut(|regs| {
        *regs.words.entry(STATUS).or_default() |= 1;
    });
}

fn reset_registers() {
    REGISTERS.with_borrow_mut(|regs| *regs = Registers::default());
}

fn reset(device: &mut UsbDevice<'_, Sam3xBus>, cdc: &mut CdcAcmClass<'_, Sam3xBus>) {
    REGISTERS.with_borrow_mut(|regs| {
        regs.words.insert(BASE + 4, 1 << 3);
    });
    device.poll(&mut [cdc]);
}

fn control_out(
    device: &mut UsbDevice<'_, Sam3xBus>,
    cdc: &mut CdcAcmClass<'_, Sam3xBus>,
    setup: &[u8; 8],
) {
    incoming(setup, true);
    device.poll(&mut [cdc]);
    ack();
    device.poll(&mut [cdc]);
}

#[test]
fn enumerates_cdc_and_commits_the_address_only_after_the_status_ack() {
    reset_registers();
    // SAFETY: The test exclusively owns a thread-local model of the peripheral.
    let bus = UsbBusAllocator::new(unsafe { Sam3xBus::new() });
    let mut cdc = CdcAcmClass::new(&bus, 64);
    let mut device = crate::usb_device(&bus, "0123456789ABCDEF0123456789ABCDEF");
    reset(&mut device, &mut cdc);

    incoming(&[0x80, 6, 0, 1, 0, 0, 18, 0], true); // GET_DESCRIPTOR(Device).
    device.poll(&mut [&mut cdc]);
    REGISTERS.with_borrow(|regs| {
        assert_eq!(&regs.sent[..8], &[18, 1, 0x10, 0x02, 0x02, 0x02, 0, 64]);
        assert_eq!(&regs.sent[8..12], &[0x09, 0x12, 0x01, 0]);
        // SETUP selects DATA1. Unstalling EP0 must not reset the toggle to DATA0.
        assert_eq!(
            regs.writes
                .iter()
                .filter(|&&(addr, value)| addr == BASE + 0x1f0 && value == 1 << 18)
                .count(),
            1
        );
    });
    ack();
    device.poll(&mut [&mut cdc]);
    incoming(&[], false); // Host ACKs the descriptor with a status OUT packet.
    device.poll(&mut [&mut cdc]);

    incoming(&[0, 5, 7, 0, 0, 0, 0, 0], true); // SET_ADDRESS(7).
    device.poll(&mut [&mut cdc]);
    assert_eq!(hardware::read(BASE) & 0xff, 0);
    assert!(!device.bus().control_idle());
    ack();
    device.poll(&mut [&mut cdc]);
    assert_eq!(hardware::read(BASE) & 0xff, 0x87);
    assert_eq!(device.state(), UsbDeviceState::Addressed);
    assert!(device.bus().control_idle());

    control_out(&mut device, &mut cdc, &[0, 9, 1, 0, 0, 0, 0, 0]);
    assert_eq!(device.state(), UsbDeviceState::Configured);
}

#[test]
fn cdc_control_requests_trigger_delayed_boot_and_usb_reset_cancels_it() {
    reset_registers();
    // SAFETY: The test exclusively owns a thread-local model of the peripheral.
    let bus = UsbBusAllocator::new(unsafe { Sam3xBus::new() });
    let mut cdc = CdcAcmClass::new(&bus, 64);
    let mut device = crate::usb_device(&bus, "CHIP-ID");
    reset(&mut device, &mut cdc);
    control_out(&mut device, &mut cdc, &[0, 5, 1, 0, 0, 0, 0, 0]);
    control_out(&mut device, &mut cdc, &[0, 9, 1, 0, 0, 0, 0, 0]);

    incoming(&[0x21, 0x20, 0, 0, 0, 0, 7, 0], true); // SET_LINE_CODING.
    device.poll(&mut [&mut cdc]);
    incoming(&[0xb0, 4, 0, 0, 0, 0, 8], false); // 1200 baud, 8N1.
    device.poll(&mut [&mut cdc]);
    ack();
    device.poll(&mut [&mut cdc]);
    assert_eq!(cdc.line_coding().data_rate(), 1200);

    let mut touch = BootloaderTouch::default();
    control_out(&mut device, &mut cdc, &[0x21, 0x22, 1, 0, 0, 0, 0, 0]);
    assert!(cdc.dtr());
    assert!(!touch.update(true, cdc.line_coding().data_rate(), cdc.dtr(), 0));
    control_out(&mut device, &mut cdc, &[0x21, 0x22, 0, 0, 0, 0, 0, 0]);
    assert!(!cdc.dtr());
    assert!(!touch.update(true, cdc.line_coding().data_rate(), cdc.dtr(), 1));
    assert!(touch.update(true, cdc.line_coding().data_rate(), cdc.dtr(), 26));
    assert!(device.bus().control_idle());
    device.bus().detach();
    assert_ne!(hardware::read(BASE) & (1 << 8), 0);

    reset(&mut device, &mut cdc);
    assert_eq!(device.state(), UsbDeviceState::Default);
    assert!(!touch.update(false, cdc.line_coding().data_rate(), cdc.dtr(), 27));
}

#[test]
fn a_new_setup_recovers_a_stalled_control_endpoint() {
    reset_registers();
    // SAFETY: The test exclusively owns a thread-local model of the peripheral.
    let bus = UsbBusAllocator::new(unsafe { Sam3xBus::new() });
    let mut cdc = CdcAcmClass::new(&bus, 64);
    let mut device = crate::usb_device(&bus, "CHIP-ID");
    reset(&mut device, &mut cdc);
    incoming(&[0x80, 0xff, 0, 0, 0, 0, 0, 0], true);
    device.poll(&mut [&mut cdc]);
    assert_ne!(hardware::read(BASE + 0x1c0) & (1 << 19), 0);
    incoming(&[0x80, 6, 0, 1, 0, 0, 18, 0], true);
    device.poll(&mut [&mut cdc]);
    assert_eq!(hardware::read(BASE + 0x1c0) & (1 << 19), 0);
    REGISTERS.with_borrow(|regs| assert_eq!(regs.sent.len(), 18));
}
