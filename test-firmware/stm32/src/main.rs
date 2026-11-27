#![no_std]
#![no_main]

use embassy_stm32::gpio::{Level, Output, Speed};
use embassy_time::Delay;
use embedded_hal::delay::DelayNs;

#[cortex_m_rt::entry]
fn main() -> ! {
    let p = embassy_stm32::init(Default::default());
    #[cfg(feature = "nucleo")]
    let pin = p.PA5;
    #[cfg(feature = "octopus")]
    let pin = p.PE8;
    #[cfg(any(
        feature = "blue-pill-c8",
        feature = "blue-pill-cb",
        feature = "black-pill-f401",
        feature = "black-pill-f411"
    ))]
    let pin = p.PC13;
    let mut led = Output::new(pin, Level::Low, Speed::Low);
    let mut delay = Delay;
    loop {
        led.toggle();
        delay.delay_ms(500);
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    loop {
        cortex_m::asm::wfi();
    }
}
