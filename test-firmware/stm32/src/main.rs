#![no_std]
#![no_main]

#[path = "../../pattern.rs"]
mod pattern;

use embassy_stm32::{
    gpio::{Level, Output, Speed},
    usart::{Config, UartTx},
};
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
    let off = if cfg!(any(feature = "nucleo", feature = "octopus")) {
        Level::Low
    } else {
        Level::High
    };
    let on = if off == Level::Low {
        Level::High
    } else {
        Level::Low
    };
    let mut led = Output::new(pin, off, Speed::Low);
    let mut config = Config::default();
    config.baudrate = pattern::BAUD;
    #[cfg(feature = "nucleo")]
    let mut serial = UartTx::new_blocking(p.USART2, p.PA2, config).unwrap();
    #[cfg(not(feature = "nucleo"))]
    let mut serial = UartTx::new_blocking(p.USART1, p.PA9, config).unwrap();
    let mut delay = Delay;
    let mut sequence = 0u32;
    loop {
        for (on_ms, off_ms) in pattern::PULSES {
            led.set_level(on);
            serial
                .blocking_write(pattern::frame(true, sequence).as_bytes())
                .unwrap();
            sequence = sequence.wrapping_add(1);
            delay.delay_ms(on_ms);
            led.set_level(off);
            serial
                .blocking_write(pattern::frame(false, sequence).as_bytes())
                .unwrap();
            sequence = sequence.wrapping_add(1);
            delay.delay_ms(off_ms);
        }
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    loop {
        cortex_m::asm::wfi();
    }
}
