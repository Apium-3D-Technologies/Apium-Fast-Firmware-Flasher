#![no_std]
#![no_main]
#![feature(asm_experimental_arch)]

use core::ptr::{read_volatile, write_volatile};

#[cfg(feature = "atmega4809")]
const LED: (usize, usize, u8) = (0x10, 0x11, 1 << 2);
#[cfg(feature = "atmega2560")]
const LED: (usize, usize, u8) = (0x24, 0x25, 1 << 7);
#[cfg(any(feature = "atmega168", feature = "atmega328p"))]
const LED: (usize, usize, u8) = (0x24, 0x25, 1 << 5);

fn blink_delay() {
    // The AVR countdown takes four cycles per pass at the board's nominal clock rate.
    for _ in 0..32 {
        unsafe {
            core::arch::asm!(
                "2:",
                "sbiw {cycles}, 1",
                "brne 2b",
                cycles = inout(reg_iw) u16::MAX => _,
                options(nomem, nostack),
            );
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn main() -> ! {
    let (direction, output, mask) = LED;
    let direction = direction as *mut u8;
    let output = output as *mut u8;
    unsafe { write_volatile(direction, read_volatile(direction) | mask) };
    loop {
        unsafe { write_volatile(output, read_volatile(output) ^ mask) };
        blink_delay();
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    loop {
        core::hint::spin_loop();
    }
}
