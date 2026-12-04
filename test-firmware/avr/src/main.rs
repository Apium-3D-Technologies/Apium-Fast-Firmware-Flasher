#![no_std]
#![no_main]
#![cfg_attr(feature = "atmega4809", feature(asm_experimental_arch))]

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

fn read(address: usize) -> u8 {
    unsafe { read_volatile(address as *const u8) }
}

fn write(address: usize, value: u8) {
    unsafe { write_volatile(address as *mut u8, value) };
}

#[cfg(not(feature = "atmega4809"))]
mod timer {
    use super::{read, write};

    pub fn init(clock_hz: u32) {
        // Timer1 in CTC mode, clock divided by 8. Write 16-bit registers high byte first.
        let [low, high] = ((clock_hz / 8_000 - 1) as u16).to_le_bytes();
        write(0x81, 0); // TCCR1B, stop clock.
        write(0x80, 0); // TCCR1A.
        write(0x85, 0); // TCNT1H.
        write(0x84, 0); // TCNT1L.
        write(0x89, high); // OCR1AH.
        write(0x88, low); // OCR1AL.
        write(0x36, 1 << 1); // Clear OCF1A in TIFR1.
        write(0x81, (1 << 3) | (1 << 1)); // WGM12 | CS11.
    }

    pub fn tick() -> bool {
        if read(0x36) & (1 << 1) == 0 {
            return false;
        }
        write(0x36, 1 << 1);
        true
    }
}

#[cfg(feature = "atmega4809")]
mod timer {
    use super::{read, write};

    pub fn init(clock_hz: u32) {
        // TCA0 in normal 16-bit mode, clock divided by 16. Write low byte first.
        let [low, high] = ((clock_hz / 16_000 - 1) as u16).to_le_bytes();
        write(0x0a00, 0); // CTRLA, stop clock.
        write(0x0a03, 0); // CTRLD, single mode.
        write(0x0a01, 0); // CTRLB, normal waveform mode.
        write(0x0a20, 0); // CNTL.
        write(0x0a21, 0); // CNTH.
        write(0x0a26, low); // PERL.
        write(0x0a27, high); // PERH.
        write(0x0a0b, 1); // Clear OVF in INTFLAGS.
        write(0x0a00, (4 << 1) | 1); // DIV16 | ENABLE.
    }

    pub fn tick() -> bool {
        if read(0x0a0b) & 1 == 0 {
            return false;
        }
        write(0x0a0b, 1);
        true
    }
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
        write(BASE + 1, (1 << 4) | (1 << 3)); // Enable RX and TX.
        hz
    }

    pub fn receive() -> Option<u8> {
        (read(BASE) & (1 << 7) != 0).then(|| read(BASE + 6))
    }

    pub fn send(byte: u8) -> bool {
        if read(BASE) & (1 << 5) == 0 {
            return false;
        }
        write(BASE + 6, byte);
        true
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
        // USART3 ALT1 on PB4/PB5 is wired to the Nano Every USB bridge.
        write(0x05e2, (read(0x05e2) & !0xc0) | 0x40);
        write(0x0425, 1 << 4); // Idle high before enabling the output.
        write(0x0421, 1 << 4);
        write(0x0422, 1 << 5); // RX pin as input.
        let baud = ((4 * hz + pattern::BAUD / 2) / pattern::BAUD) as u16;
        write(0x0868, baud as u8);
        write(0x0869, (baud >> 8) as u8);
        write(0x0867, 0x03); // 8N1.
        write(0x0866, (1 << 7) | (1 << 6)); // Enable RX and TX.
        hz
    }

    pub fn receive() -> Option<u8> {
        (read(0x0864) & (1 << 7) != 0).then(|| read(0x0860))
    }

    pub fn send(byte: u8) -> bool {
        if read(0x0864) & (1 << 5) == 0 {
            return false;
        }
        write(0x0862, byte);
        true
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
    timer::init(clock_hz);
    let mut now_ms = 0u32;
    let mut fixture = pattern::Fixture::new(now_ms);
    let mut commands = pattern::CommandReader::default();
    let mut output = pattern::UartOutput::default();
    loop {
        if let Some(byte) = console::receive()
            && commands.push(byte)
        {
            fixture.start_plotting(now_ms);
        }
        if timer::tick() {
            now_ms = now_ms.wrapping_add(1);
            let (led, frame) = fixture.update(now_ms);
            if let Some(on) = led {
                set_led(on);
            }
            if let Some(frame) = frame {
                output.queue(frame);
            }
        }
        output.poll(console::send);
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    loop {
        core::hint::spin_loop();
    }
}
