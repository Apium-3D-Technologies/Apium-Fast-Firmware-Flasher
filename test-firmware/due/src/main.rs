#![no_std]
#![no_main]

mod hardware;
#[path = "../../pattern.rs"]
mod pattern;
mod usb;

use blink_due::BootloaderTouch;
use usb_device::{bus::UsbBusAllocator, prelude::UsbDeviceState};
use usbd_serial::CdcAcmClass;

const PIOB: usize = 0x400e_1000;
const LED: u32 = 1 << 27;

#[cortex_m_rt::entry]
fn main() -> ! {
    hardware::init();
    hardware::console_init(pattern::BAUD);
    hardware::write(PIOB, LED);
    hardware::write(PIOB + 0x10, LED);
    hardware::write(PIOB + 0x34, LED);

    let serial = hardware::serial_number();
    let serial = core::str::from_utf8(&serial).unwrap();
    // SAFETY: This is the only UOTGHS owner and hardware::init configured its clocks.
    let bus = UsbBusAllocator::new(unsafe { usb::Sam3xBus::new() });
    let mut cdc = CdcAcmClass::new(&bus, 64);
    let mut device = blink_due::usb_device(&bus, serial);

    let mut systick = cortex_m::Peripherals::take().unwrap().SYST;
    systick.set_clock_source(cortex_m::peripheral::syst::SystClkSource::Core);
    systick.set_reload(hardware::CORE_HZ / 1000 - 1);
    systick.clear_current();
    systick.enable_counter();

    let mut touch = BootloaderTouch::default();
    let mut now_ms: u32 = 0;
    let mut last_blink: u32 = 0;
    let mut interval = 0;
    let mut pulse = 0;
    let mut led_on = false;
    let mut pending = None;
    let mut frame = pattern::frame(false, 0);
    let mut sequence = 0u32;
    let mut uart_offset = 0usize;
    let mut packet = [0u8; 64];
    loop {
        device.poll(&mut [&mut cdc]);
        // Drain received packets so an open serial monitor cannot block USB polling.
        let _ = cdc.read_packet(&mut packet);
        if systick.has_wrapped() {
            now_ms = now_ms.wrapping_add(1);
        }
        if now_ms.wrapping_sub(last_blink) >= interval {
            last_blink = now_ms;
            led_on = !led_on;
            hardware::write(PIOB + if led_on { 0x30 } else { 0x34 }, LED);
            let (on_ms, off_ms) = pattern::PULSES[pulse];
            interval = if led_on {
                on_ms
            } else {
                pulse = (pulse + 1) % pattern::PULSES.len();
                off_ms
            };
            frame = pattern::frame(led_on, sequence);
            sequence = sequence.wrapping_add(1);
            uart_offset = 0;
            pending = Some(());
        }
        let message = frame.as_bytes();
        let remaining = hardware::console_send(&message[uart_offset..]);
        uart_offset = message.len() - remaining.len();
        if device.state() == UsbDeviceState::Configured {
            if pending.is_some() && cdc.write_packet(message).is_ok() {
                pending = None;
            }
        } else {
            pending = None;
        }
        if touch.update(
            device.state() == UsbDeviceState::Configured,
            cdc.line_coding().data_rate(),
            cdc.dtr(),
            now_ms,
        ) && device.bus().control_idle()
        {
            device.bus().detach();
            cortex_m::asm::delay(hardware::CORE_HZ / 100); // Let the host observe detach.
            hardware::enter_bootloader();
        }
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    loop {
        cortex_m::asm::wfi();
    }
}
