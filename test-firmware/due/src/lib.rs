#![no_std]

use usb_device::{
    bus::{UsbBus, UsbBusAllocator},
    prelude::*,
};

pub const USB_PRODUCT: &str = "FFF Arduino Due Blink";

pub fn usb_device<'a, B: UsbBus>(bus: &'a UsbBusAllocator<B>, serial: &'a str) -> UsbDevice<'a, B> {
    // pid.codes reserves 1209:0001 for private testing. It is not universally unique
    // and must not be used in redistributed, sold, or manufactured devices.
    UsbDeviceBuilder::new(bus, UsbVidPid(0x1209, 0x0001))
        .strings(&[StringDescriptors::default()
            .manufacturer("Apium")
            .product(USB_PRODUCT)
            .serial_number(serial)])
        .unwrap()
        .device_release(0x0102) // FFF non-erasing SAM-BA handover contract.
        .device_class(usbd_serial::USB_CLASS_CDC)
        .device_sub_class(0x02) // Bind Windows' built-in Usbser.sys without an INF.
        .max_packet_size_0(64)
        .unwrap()
        .build()
}

#[cfg(test)]
extern crate std;
#[cfg(test)]
#[path = "../../pattern.rs"]
mod pattern;
#[cfg(test)]
mod usb;
#[cfg(test)]
mod usb_tests;
#[cfg(test)]
use usb_tests::hardware;

/// Recognizes a serial-port close at 1200 baud without treating enumeration as a reset.
#[derive(Default)]
pub struct BootloaderTouch {
    dtr: bool,
    requested_at: Option<u32>,
}

impl BootloaderTouch {
    pub fn update(&mut self, configured: bool, baud: u32, dtr: bool, now_ms: u32) -> bool {
        if !configured || baud != 1200 || dtr {
            self.requested_at = None;
        } else if self.dtr {
            self.requested_at = Some(now_ms);
        }
        self.dtr = configured && dtr;
        // Keep polling USB until the host has received the control-transfer status packet.
        self.requested_at
            .is_some_and(|start| now_ms.wrapping_sub(start) >= 25)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requires_a_port_close_at_1200_baud_and_allows_the_usb_status_to_complete() {
        let mut touch = BootloaderTouch::default();
        assert!(!touch.update(true, 1200, false, 0));
        assert!(!touch.update(true, 1200, true, 1));
        assert!(!touch.update(true, 1200, false, 2));
        assert!(!touch.update(true, 1200, false, 26));
        assert!(touch.update(true, 1200, false, 27));
    }

    #[test]
    fn ordinary_serial_use_and_usb_resets_do_not_enter_the_bootloader() {
        let mut touch = BootloaderTouch::default();
        assert!(!touch.update(true, 115_200, true, 0));
        assert!(!touch.update(true, 115_200, false, 1));
        assert!(!touch.update(true, 115_200, false, 100));
        assert!(!touch.update(true, 1200, true, 101));
        assert!(!touch.update(false, 1200, false, 102));
        assert!(!touch.update(true, 1200, false, 200));
    }

    #[test]
    fn reopening_or_changing_baud_cancels_a_pending_touch() {
        let mut touch = BootloaderTouch::default();
        touch.update(true, 1200, true, 0);
        touch.update(true, 1200, false, 1);
        assert!(!touch.update(true, 1200, true, 30));
        touch.update(true, 1200, false, 31);
        assert!(!touch.update(true, 9600, false, 60));
        assert!(!touch.update(true, 1200, false, 100));
    }

    #[test]
    fn delay_handles_timer_wraparound() {
        let mut touch = BootloaderTouch::default();
        touch.update(true, 1200, true, u32::MAX - 10);
        touch.update(true, 1200, false, u32::MAX - 5);
        assert!(!touch.update(true, 1200, false, 18));
        assert!(touch.update(true, 1200, false, 19));
    }
}
