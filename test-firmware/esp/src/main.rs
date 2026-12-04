#![no_std]
#![no_main]

#[path = "../../pattern.rs"]
mod pattern;

use esp_hal::{
    gpio::{Level, Output, OutputConfig},
    time::Instant,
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
    let (tx, rx) = (p.GPIO1, p.GPIO3);
    #[cfg(any(feature = "esp32s2", feature = "esp32s3"))]
    let (tx, rx) = (p.GPIO43, p.GPIO44);
    #[cfg(feature = "esp32c3")]
    let (tx, rx) = (p.GPIO21, p.GPIO20);
    #[cfg(feature = "esp32c6")]
    let (tx, rx) = (p.GPIO16, p.GPIO17);
    #[cfg(feature = "esp32h2")]
    let (tx, rx) = (p.GPIO24, p.GPIO23);
    let config = esp_hal::uart::Config::default().with_baudrate(pattern::BAUD);
    let mut serial = esp_hal::uart::Uart::new(p.UART0, config)
        .unwrap()
        .with_tx(tx)
        .with_rx(rx);
    #[cfg(any(
        feature = "esp32c3",
        feature = "esp32c6",
        feature = "esp32h2",
        feature = "esp32s3"
    ))]
    let mut usb = esp_hal::usb::usb_serial_jtag::UsbSerialJtag::new(p.USB_DEVICE);
    #[cfg(any(
        feature = "esp32c3",
        feature = "esp32c6",
        feature = "esp32h2",
        feature = "esp32s3"
    ))]
    let mut usb_commands = pattern::CommandReader::default();
    let mut uart_commands = pattern::CommandReader::default();
    let mut fixture =
        pattern::Fixture::new(Instant::now().duration_since_epoch().as_millis() as u32);
    let mut input = [0; 64];
    loop {
        let now_ms = Instant::now().duration_since_epoch().as_millis() as u32;
        if serial.read_ready()
            && let Ok(count) = serial.read_buffered(&mut input)
        {
            for &byte in &input[..count] {
                if uart_commands.push(byte) {
                    fixture.start_plotting(now_ms);
                }
            }
        }
        #[cfg(any(
            feature = "esp32c3",
            feature = "esp32c6",
            feature = "esp32h2",
            feature = "esp32s3"
        ))]
        {
            for _ in 0..input.len() {
                let Ok(byte) = usb.read_byte() else {
                    break;
                };
                if usb_commands.push(byte) {
                    fixture.start_plotting(now_ms);
                }
            }
        }
        let (led_on, packet) = fixture.update(now_ms);
        if let Some(on) = led_on {
            led.set_level(if on { Level::High } else { Level::Low });
        }
        if let Some(packet) = packet {
            let mut pending = packet.as_bytes();
            #[cfg(any(
                feature = "esp32c3",
                feature = "esp32c6",
                feature = "esp32h2",
                feature = "esp32s3"
            ))]
            {
                // A missing/disconnected USB host must never stop the LED or UART.
                for &byte in pending {
                    if usb.write_byte_nb(byte).is_err() {
                        break;
                    }
                }
                let _ = usb.flush_tx_nb();
            }
            while !pending.is_empty() {
                let sent = serial.write(pending).unwrap();
                pending = &pending[sent..];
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
