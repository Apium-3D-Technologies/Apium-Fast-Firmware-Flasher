#![no_std]
#![no_main]
#![feature(asm_experimental_arch)]

#[path = "../../pattern.rs"]
mod pattern;

use core::ptr::{read_volatile, write_volatile};

#[cfg(feature = "atmega4809")]
const LED: (usize, usize, u8) = (0x10, 0x11, 1 << 2);
#[cfg(feature = "atmega2560")]
const LED: (usize, usize, u8) = (0x24, 0x25, 1 << 7);
#[cfg(any(feature = "atmega168", feature = "atmega328p"))]
const LED: (usize, usize, u8) = (0x24, 0x25, 1 << 5);

#[cfg(all(
    feature = "atmega32u4",
    not(any(feature = "pro-micro-16mhz", feature = "pro-micro-8mhz"))
))]
const LED: (usize, usize, u8) = (0x27, 0x28, 1 << 7);
#[cfg(any(feature = "pro-micro-16mhz", feature = "pro-micro-8mhz"))]
const LED: (usize, usize, u8) = (0x2a, 0x2b, 1 << 5);

fn delay_ms(duration: u32, clock_hz: u32) {
    let cycles = (clock_hz / 4_000) as u16;
    for _ in 0..duration {
        unsafe {
            core::arch::asm!(
                "2:",
                "sbiw {cycles}, 1",
                "brne 2b",
                cycles = inout(reg_iw) cycles => _,
                options(nomem, nostack),
            );
        }
    }
}

fn read(address: usize) -> u8 {
    unsafe { read_volatile(address as *const u8) }
}

fn write(address: usize, value: u8) {
    unsafe { write_volatile(address as *mut u8, value) };
}

#[cfg(not(feature = "atmega4809"))]
mod console {
    use super::{pattern, read, write};

    // Both the Leonardo and Pro Micro expose USART1 on the TX pin.
    const BASE: usize = if cfg!(feature = "atmega32u4") {
        0xc8
    } else {
        0xc0
    };

    pub fn init() -> u32 {
        let hz = if cfg!(feature = "pro-micro-8mhz") {
            8_000_000
        } else {
            16_000_000
        };
        let divisor = 16 * pattern::BAUD;
        let ubrr = ((hz + divisor / 2) / divisor - 1) as u16;
        write(BASE, 0); // Normal speed.
        write(BASE + 5, (ubrr >> 8) as u8);
        write(BASE + 4, ubrr as u8);
        write(BASE + 2, 0x06); // 8N1.
        write(BASE + 1, 1 << 3); // Enable TX.
        hz
    }

    pub fn send(bytes: &[u8]) {
        for &byte in bytes {
            while read(BASE) & (1 << 5) == 0 {}
            write(BASE + 6, byte);
        }
    }
}

#[cfg(feature = "atmega4809")]
mod console {
    use super::{pattern, read, write};

    pub fn init() -> u32 {
        // Disable the startup prescaler with a CCP-protected write. The
        // oscillator fuse selects 16 or 20 MHz.
        unsafe {
            core::arch::asm!(
                "out 0x34, {key}",
                "sts 0x61, {zero}",
                key = in(reg) 0xd8u8,
                zero = in(reg) 0u8,
                options(nostack),
            );
        }
        let hz = if read(0x1282) & 3 == 2 {
            20_000_000
        } else {
            16_000_000
        };
        // USART3 ALT1 on PB4 is wired to the Nano Every USB bridge.
        write(0x05e2, (read(0x05e2) & !0xc0) | 0x40);
        write(0x0425, 1 << 4); // Idle high before enabling the output.
        write(0x0421, 1 << 4);
        let baud = ((4 * hz + pattern::BAUD / 2) / pattern::BAUD) as u16;
        write(0x0868, baud as u8);
        write(0x0869, (baud >> 8) as u8);
        write(0x0867, 0x03); // 8N1.
        write(0x0866, 1 << 6); // Enable TX.
        hz
    }

    pub fn send(bytes: &[u8]) {
        for &byte in bytes {
            while read(0x0864) & (1 << 5) == 0 {}
            write(0x0862, byte);
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn main() -> ! {
    let clock_hz = console::init();
    let (direction, output, mask) = LED;
    let active_low = cfg!(any(feature = "pro-micro-16mhz", feature = "pro-micro-8mhz"));
    let set_led = |on| {
        let value = read(output);
        write(
            output,
            if on != active_low {
                value | mask
            } else {
                value & !mask
            },
        );
    };
    set_led(false);
    write(direction, read(direction) | mask);
    let mut sequence = 0u32;
    loop {
        for (on_ms, off_ms) in pattern::PULSES {
            set_led(true);
            console::send(pattern::frame(true, sequence).as_bytes());
            sequence = sequence.wrapping_add(1);
            delay_ms(on_ms, clock_hz);
            set_led(false);
            console::send(pattern::frame(false, sequence).as_bytes());
            sequence = sequence.wrapping_add(1);
            delay_ms(off_ms, clock_hz);
        }
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    loop {
        core::hint::spin_loop();
    }
}
