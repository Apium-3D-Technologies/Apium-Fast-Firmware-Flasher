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
    control::{OutResponse, Recipient, Request, RequestType},
    msos::{CompatibleIdFeatureDescriptor, PropertyData, RegistryPropertyFeatureDescriptor},
};

bind_interrupts!(struct Irqs {
    USBCTRL_IRQ => InterruptHandler<USB>;
});

struct Reset<'a> {
    interface: u16,
    pending: &'a Cell<u8>,
}

impl Handler for Reset<'_> {
    fn control_out(&mut self, req: Request, data: &[u8]) -> Option<OutResponse> {
        if req.request_type != RequestType::Class
            || req.recipient != Recipient::Interface
            || req.index != self.interface
        {
            return None;
        }
        if matches!(req.request, 1 | 2) && req.value == 0 && req.length == 0 && data.is_empty() {
            self.pending.set(req.request);
            Some(OutResponse::Accepted)
        } else {
            Some(OutResponse::Rejected)
        }
    }
}

pub fn run(usb: Peri<'static, USB>, blink: impl Future) -> ! {
    #[cfg(feature = "pico")]
    let product = "AFK Pico Blink";
    #[cfg(feature = "pico-w")]
    let product = "AFK Pico W Blink";
    #[cfg(feature = "pico-2")]
    let product = "AFK Pico 2 Blink";
    #[cfg(feature = "pico-2-w")]
    let product = "AFK Pico 2 W Blink";
    #[cfg(feature = "nano-connect")]
    let product = "AFK Nano RP2040 Blink";
    #[cfg(feature = "skr-pico")]
    let product = "AFK SKR Pico Blink";

    let mut config = Config::new(0x1209, 0x0001); // private test PID, like the Due firmware
    config.manufacturer = Some("Apium");
    config.product = Some(product);
    config.device_release = 0x0100;
    let mut descriptor = [0; 128];
    let mut bos = [0; 64];
    let mut msos = [0; 256];
    let mut control = [0; 64];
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
    let pending = Cell::new(0);
    let mut handler = Reset {
        interface: u8::from(number) as u16,
        pending: &pending,
    };
    builder.handler(&mut handler);
    let mut device = builder.build();
    let reset = async {
        loop {
            Timer::after_millis(10).await;
            let request = pending.get();
            if request != 0 {
                // Let endpoint zero complete the accepted control transfer first.
                Timer::after_millis(100).await;
                if request == 1 {
                    cortex_m::interrupt::disable();
                    embassy_rp::rom_data::reset_to_usb_boot(0, 0);
                    loop {
                        cortex_m::asm::wfi();
                    }
                }
                cortex_m::peripheral::SCB::sys_reset();
            }
        }
    };
    embassy_futures::block_on(embassy_futures::join::join3(device.run(), blink, reset));
    unreachable!()
}
