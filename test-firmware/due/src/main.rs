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
    let mut fixture = pattern::Fixture::new(now_ms);
    let mut uart_commands = pattern::CommandReader::default();
    let mut usb_commands = pattern::CommandReader::default();
    let mut uart_output = pattern::UartOutput::default();
    let mut usb_pending = None;
    let mut packet = [0u8; 64];
    loop {
        device.poll(&mut [&mut cdc]);
        if systick.has_wrapped() {
            now_ms = now_ms.wrapping_add(1);
        }
        let configured = device.state() == UsbDeviceState::Configured;
        if configured {
            if let Ok(count) = cdc.read_packet(&mut packet) {
                for &byte in &packet[..count] {
                    if usb_commands.push(byte) {
                        fixture.start_plotting(now_ms);
                    }
                }
            }
        } else {
            usb_commands = pattern::CommandReader::default();
        }
        if let Some(byte) = hardware::console_receive()
            && uart_commands.push(byte)
        {
            fixture.start_plotting(now_ms);
        }
        let (led, frame) = fixture.update(now_ms);
        if let Some(on) = led {
            hardware::write(PIOB + if on { 0x30 } else { 0x34 }, LED);
        }
        if let Some(frame) = frame {
            uart_output.queue(frame);
            usb_pending = Some(frame);
        }
        uart_output.poll(hardware::console_send);
        if configured {
            if let Some(frame) = &usb_pending
                && cdc.write_packet(frame.as_bytes()).is_ok()
            {
                usb_pending = None;
            }
        } else {
            usb_pending = None;
        }
        if touch.update(configured, cdc.line_coding().data_rate(), cdc.dtr(), now_ms)
            && device.bus().control_idle()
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
