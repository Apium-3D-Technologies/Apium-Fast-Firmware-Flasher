#![no_std]
#![no_main]

mod usb;

#[cfg(not(feature = "skr-pico"))]
use embassy_rp::gpio::{Level, Output};
use embassy_time::Timer;

#[cfg(any(feature = "pico-2", feature = "pico-2-w"))]
#[unsafe(link_section = ".start_block")]
#[used]
static IMAGE_DEF: embassy_rp::block::ImageDef = embassy_rp::block::ImageDef::secure_exe();

#[cfg(not(feature = "skr-pico"))]
#[cortex_m_rt::entry]
fn main() -> ! {
    let p = embassy_rp::init(Default::default());
    #[cfg(any(feature = "pico", feature = "pico-2"))]
    let pin = p.PIN_25;
    #[cfg(any(feature = "pico-w", feature = "pico-2-w"))]
    let pin = p.PIN_15;
    #[cfg(feature = "nano-connect")]
    let pin = p.PIN_6;
    let mut led = Output::new(pin, Level::Low);
    usb::run(p.USB, async move {
        loop {
            led.toggle();
            Timer::after_millis(500).await;
        }
    })
}

#[cfg(feature = "skr-pico")]
#[cortex_m_rt::entry]
fn main() -> ! {
    use embassy_rp::{
        bind_interrupts, dma, peripherals, pio,
        pio_programs::ws2812::{PioWs2812, PioWs2812Program},
    };
    use smart_leds::RGB8;

    bind_interrupts!(struct Irqs {
        PIO0_IRQ_0 => pio::InterruptHandler<peripherals::PIO0>;
        DMA_IRQ_0 => dma::InterruptHandler<peripherals::DMA_CH0>;
    });

    let p = embassy_rp::init(Default::default());
    let mut pio = pio::Pio::new(p.PIO0, Irqs);
    let program = PioWs2812Program::new(&mut pio.common);
    let mut led = PioWs2812::new(
        &mut pio.common,
        pio.sm0,
        p.DMA_CH0,
        Irqs,
        p.PIN_24,
        &program,
    );
    usb::run(p.USB, async move {
        loop {
            led.write(&[RGB8::new(12, 0, 0)]).await;
            Timer::after_millis(500).await;
            led.write(&[RGB8::new(0, 0, 0)]).await;
            Timer::after_millis(500).await;
        }
    })
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    loop {
        cortex_m::asm::wfi();
    }
}
