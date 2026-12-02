#![no_std]
#![no_main]

#[path = "../../pattern.rs"]
mod pattern;

use esp_hal::{
    delay::Delay,
    gpio::{Level, Output, OutputConfig},
};

esp_bootloader_esp_idf::esp_app_desc!();

#[esp_hal::main]
fn main() -> ! {
    let p = esp_hal::init(Default::default());
    #[cfg(feature = "esp32-gpio2")]
    let pin = p.GPIO2;
    #[cfg(not(feature = "esp32-gpio2"))]
    let pin = p.GPIO4;
    let mut led = Output::new(pin, Level::Low, OutputConfig::default());
    #[cfg(feature = "esp32")]
    let tx = p.GPIO1;
    #[cfg(any(feature = "esp32s2", feature = "esp32s3"))]
    let tx = p.GPIO43;
    #[cfg(feature = "esp32c3")]
    let tx = p.GPIO21;
    #[cfg(feature = "esp32c6")]
    let tx = p.GPIO16;
    #[cfg(feature = "esp32h2")]
    let tx = p.GPIO24;
    let config = esp_hal::uart::Config::default().with_baudrate(pattern::BAUD);
    let mut serial = esp_hal::uart::UartTx::new(p.UART0, config)
        .unwrap()
        .with_tx(tx);
    let delay = Delay::new();
    loop {
        for (on_ms, off_ms) in pattern::PULSES {
            for (on, duration) in [(true, on_ms), (false, off_ms)] {
                led.set_level(if on { Level::High } else { Level::Low });
                let mut pending = pattern::message(on);
                while !pending.is_empty() {
                    let sent = serial.write(pending).unwrap();
                    pending = &pending[sent..];
                }
                delay.delay_millis(duration);
            }
        }
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    loop {
        core::hint::spin_loop();
    }
}
