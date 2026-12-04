#![no_std]
#![no_main]

#[path = "../../pattern.rs"]
mod pattern;
mod usb;

#[cfg(not(feature = "skr-pico"))]
use embassy_rp::gpio::{Level, Output};
use embassy_time::{Duration, Instant, Ticker};

#[cfg(any(feature = "pico-2", feature = "pico-2-w"))]
#[unsafe(link_section = ".start_block")]
#[used]
static IMAGE_DEF: embassy_rp::block::ImageDef = embassy_rp::block::ImageDef::secure_exe();

async fn run_fixture(console: &usb::Console, mut set_led: impl AsyncFnMut(bool)) -> ! {
    let mut fixture = pattern::Fixture::new(Instant::now().as_millis() as u32);
    let mut ticker = Ticker::every(Duration::from_millis(1));
    loop {
        let now_ms = Instant::now().as_millis() as u32;
        if console.start_plotting.take() {
            fixture.start_plotting(now_ms);
        }
        let (led, frame) = fixture.update(now_ms);
        if let Some(on) = led {
            set_led(on).await;
        }
        if frame.is_some() {
            console.output.set(frame);
        }
        ticker.next().await;
    }
}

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
    let console = usb::Console::default();
    usb::run(
        p.USB,
        &console,
        run_fixture(&console, async |on| {
            led.set_level(if on { Level::High } else { Level::Low });
        }),
    )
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
    let console = usb::Console::default();
    usb::run(
        p.USB,
        &console,
        run_fixture(&console, async |on| {
            led.write(&[RGB8::new(if on { 12 } else { 0 }, 0, 0)]).await;
        }),
    )
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    loop {
        cortex_m::asm::wfi();
    }
}
