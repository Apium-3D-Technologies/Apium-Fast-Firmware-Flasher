//! Pico SDK-compatible reset interface, with automatic WinUSB binding.
use core::{cell::Cell, future::Future};

use embassy_rp::{
    Peri, bind_interrupts,
    peripherals::USB,
    usb::{Driver, InterruptHandler},
};
use embassy_time::Timer;
use embassy_usb::{
    Builder, Config, Handler,
    class::cdc_acm::{CdcAcmClass, State},
    control::{OutResponse, Recipient, Request, RequestType},
    msos::{CompatibleIdFeatureDescriptor, PropertyData, RegistryPropertyFeatureDescriptor},
};

use crate::pattern::{CommandReader, Frame};

bind_interrupts!(struct Irqs {
    USBCTRL_IRQ => InterruptHandler<USB>;
});

struct Reset<'a> {
    interface: u16,
    pending: &'a Cell<Option<ResetRequest>>,
}

#[derive(Clone, Copy)]
enum ResetRequest {
    Bootsel { disabled_interfaces: u32 },
    Flash,
}

impl Handler for Reset<'_> {
    fn control_out(&mut self, req: Request, data: &[u8]) -> Option<OutResponse> {
        if req.request_type != RequestType::Class
            || req.recipient != Recipient::Interface
            || req.index != self.interface
        {
            return None;
        }
        if req.length != 0 || !data.is_empty() {
            return Some(OutResponse::Rejected);
        }
        let reset = match req.request {
            // Pico SDK wValue bits 0–1 select which ROM USB interfaces to disable.
            1 => ResetRequest::Bootsel {
                disabled_interfaces: u32::from(req.value & 0x03),
            },
            2 if req.value == 0 => ResetRequest::Flash,
            _ => return Some(OutResponse::Rejected),
        };
        self.pending.set(Some(reset));
        Some(OutResponse::Accepted)
    }
}

#[derive(Default)]
pub struct Console {
    pub output: Cell<Option<Frame>>,
    pub start_plotting: Cell<bool>,
}

pub fn run(usb: Peri<'static, USB>, console: &Console, blink: impl Future) -> ! {
    #[cfg(feature = "pico")]
    let product = "FFF Pico Blink";
    #[cfg(feature = "pico-w")]
    let product = "FFF Pico W Blink";
    #[cfg(feature = "pico-2")]
    let product = "FFF Pico 2 Blink";
    #[cfg(feature = "pico-2-w")]
    let product = "FFF Pico 2 W Blink";
    #[cfg(feature = "nano-connect")]
    let product = "FFF Nano RP2040 Blink";
    #[cfg(feature = "skr-pico")]
    let product = "FFF SKR Pico Blink";

    let mut config = Config::new(0x1209, 0x0001); // private test PID, like the Due firmware
    config.manufacturer = Some("Apium");
    config.product = Some(product);
    config.device_release = 0x0101;
    let mut descriptor = [0; 256];
    let mut bos = [0; 64];
    let mut msos = [0; 256];
    let mut control = [0; 64];
    let pending = Cell::new(None);
    let mut handler = Reset {
        interface: 0,
        pending: &pending,
    };
    let mut serial_state = State::new();
    let mut builder = Builder::new(
        Driver::new(usb, Irqs),
        config,
        &mut descriptor,
        &mut bos,
        &mut msos,
        &mut control,
    );
    builder.msos_descriptor(0x0603_0000, 0x20);
    let number = {
        let mut function = builder.function(0xff, 0, 1);
        let number = {
            let mut interface = function.interface();
            let number = interface.interface_number();
            interface.alt_setting(0xff, 0, 1, None);
            number
        };
        function.msos_feature(CompatibleIdFeatureDescriptor::new("WINUSB", ""));
        function.msos_feature(RegistryPropertyFeatureDescriptor::new(
            "DeviceInterfaceGUIDs",
            PropertyData::RegMultiSz(&["{BD9AF806-72A5-4E2C-8AE7-858F27AAFC39}"]),
        ));
        number
    };
    handler.interface = u8::from(number).into();
    builder.handler(&mut handler);
    // Keep the WinUSB reset function first and add a separate CDC console.
    let serial = CdcAcmClass::new(&mut builder, &mut serial_state, 64);
    let mut device = builder.build();
    let reset = async {
        loop {
            Timer::after_millis(10).await;
            if let Some(request) = pending.take() {
                // Let endpoint zero complete the accepted control transfer first.
                Timer::after_millis(100).await;
                match request {
                    ResetRequest::Bootsel {
                        disabled_interfaces,
                    } => {
                        cortex_m::interrupt::disable();
                        embassy_rp::rom_data::reset_to_usb_boot(0, disabled_interfaces);
                        loop {
                            cortex_m::asm::wfi();
                        }
                    }
                    ResetRequest::Flash => cortex_m::peripheral::SCB::sys_reset(),
                }
            }
        }
    };
    let (mut tx, mut rx) = serial.split();
    let output = async {
        loop {
            tx.wait_connection().await;
            console.output.take(); // Skip activity from before the host connected.
            loop {
                Timer::after_millis(2).await;
                if let Some(message) = console.output.take()
                    && tx.write_packet(message.as_bytes()).await.is_err()
                {
                    break;
                }
            }
        }
    };
    let input = async {
        let mut buffer = [0; 64];
        loop {
            rx.wait_connection().await;
            let mut commands = CommandReader::default();
            while let Ok(count) = rx.read_packet(&mut buffer).await {
                for &byte in &buffer[..count] {
                    if commands.push(byte) {
                        console.start_plotting.set(true);
                    }
                }
            }
        }
    };
    embassy_futures::block_on(embassy_futures::join::join4(
        device.run(),
        blink,
        reset,
        embassy_futures::join::join(output, input),
    ));
    unreachable!()
}
