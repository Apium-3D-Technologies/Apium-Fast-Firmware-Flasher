#![no_std]
#![no_main]

#[path = "../../pattern.rs"]
mod pattern;

use embassy_stm32::{
    gpio::{Level, Output, Speed},
    usart::{Config, Uart},
};
use embassy_time::Instant;
use embedded_hal_nb::serial::{Read, Write};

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
    let serial = Uart::new_blocking(p.USART2, p.PA3, p.PA2, config).unwrap();
    #[cfg(not(feature = "nucleo"))]
    let serial = Uart::new_blocking(p.USART1, p.PA10, p.PA9, config).unwrap();
    let (mut tx, mut rx) = serial.split();
    let mut now_ms = Instant::now().as_millis() as u32;
    let mut fixture = pattern::Fixture::new(now_ms);
    let mut commands = pattern::CommandReader::default();
    let mut output = pattern::UartOutput::default();
    loop {
        now_ms = Instant::now().as_millis() as u32;
        if let Ok(byte) = rx.read()
            && commands.push(byte)
        {
            fixture.start_plotting(now_ms);
        }
        let (led_on, frame) = fixture.update(now_ms);
        if let Some(led_on) = led_on {
            led.set_level(if led_on { on } else { off });
        }
        if let Some(frame) = frame {
            output.queue(frame);
        }
        output.poll(|byte| tx.write(byte).is_ok());
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    loop {
        cortex_m::asm::wfi();
    }
}
