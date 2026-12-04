//! Arduino Due clocks, chip identity, and ROM bootloader entry.
//!
//! Register definitions follow the Microchip SAM3X/A datasheet. Clock and unique-ID
//! sequences were checked against ArduinoCore-sam and Klipper's SAM3X support.

pub const CORE_HZ: u32 = 84_000_000;
const PMC: usize = 0x400e_0600;
const EFC0: usize = 0x400e_0a00;
const EFC1: usize = 0x400e_0c00;
const FLASH: usize = 0x0008_0000;
const PIOA: usize = 0x400e_0e00;
const UART: usize = 0x400e_0800;
// SAM3X8E CMSIS UOTGHS_RAM_ADDR. Each endpoint has a 32 KiB FIFO window.
const USB_FIFO_BASE: usize = 0x2018_0000;

#[inline(always)]
pub fn read(address: usize) -> u32 {
    // SAFETY: Callers supply aligned SAM3X peripheral or memory addresses.
    unsafe { (address as *const u32).read_volatile() }
}

#[inline(always)]
pub fn write(address: usize, value: u32) {
    // SAFETY: Callers supply aligned SAM3X peripheral addresses owned by this firmware.
    unsafe { (address as *mut u32).write_volatile(value) };
}

pub fn write_fifo(index: usize, data: &[u8]) {
    for (offset, &byte) in data.iter().enumerate() {
        // SAFETY: The bus validates the endpoint and bounds against its allocated bank.
        unsafe { ((USB_FIFO_BASE + index * 0x8000 + offset) as *mut u8).write_volatile(byte) };
    }
    cortex_m::asm::dmb();
}

pub fn read_fifo(index: usize, data: &mut [u8]) {
    for (offset, byte) in data.iter_mut().enumerate() {
        // SAFETY: The bus validates the endpoint and received byte count first.
        *byte = unsafe { ((USB_FIFO_BASE + index * 0x8000 + offset) as *const u8).read_volatile() };
    }
}

pub fn wait_set(address: usize, mask: u32) {
    for _ in 0..2_000_000 {
        if read(address) & mask == mask {
            return;
        }
    }
    panic!("SAM3X peripheral did not become ready");
}

pub fn init() {
    write(0x400e_1a54, 1 << 15); // Disable the watchdog before configuring clocks.
    write(EFC0, 6 << 8);
    write(EFC1, 6 << 8);

    const OSCILLATOR: u32 = (0x37 << 16) | (8 << 8) | (1 << 3) | 1;
    write(PMC + 0x20, OSCILLATOR);
    wait_set(PMC + 0x68, 1);
    write(PMC + 0x20, OSCILLATOR | (1 << 24));
    wait_set(PMC + 0x68, 1 << 16);

    // Switch to the 12 MHz crystal before reconfiguring PLLA to 168 MHz / 2.
    write(PMC + 0x30, (read(PMC + 0x30) & !3) | 1);
    wait_set(PMC + 0x68, 1 << 3);
    write(PMC + 0x28, (1 << 29) | (13 << 16) | (0x3f << 8) | 1);
    wait_set(PMC + 0x68, 1 << 1);
    write(PMC + 0x30, (1 << 4) | 1);
    wait_set(PMC + 0x68, 1 << 3);
    write(PMC + 0x30, (1 << 4) | 2);
    wait_set(PMC + 0x68, 1 << 3);

    write(PMC + 0x10, 1 << 12); // PIOB, onboard LED on PB27.
    write(PMC + 0x100, 1 << (40 - 32)); // UOTGHS peripheral clock.
    write(PMC + 0x1c, (3 << 20) | (1 << 16)); // 480 MHz UTMI PLL.
    wait_set(PMC + 0x68, 1 << 6);
}

pub fn console_init(baud: u32) {
    write(PMC + 0x10, (1 << 8) | (1 << 11)); // UART and PIOA clocks.
    let pins = (1 << 8) | (1 << 9); // PA8/PA9, peripheral A, to the Programming USB bridge.
    write(PIOA + 0x70, read(PIOA + 0x70) & !pins);
    write(PIOA + 0x04, pins);
    write(UART, (1 << 2) | (1 << 3) | (1 << 5) | (1 << 7)); // Reset and disable RX/TX.
    write(UART + 0x04, 4 << 9); // No parity, normal mode.
    write(UART + 0x20, (CORE_HZ + 8 * baud) / (16 * baud));
    write(UART, (1 << 4) | (1 << 6)); // Enable RX and TX.
}

pub fn console_receive() -> Option<u8> {
    (read(UART + 0x14) & 1 != 0).then(|| read(UART + 0x18) as u8)
}

pub fn console_send(byte: u8) -> bool {
    if read(UART + 0x14) & (1 << 1) == 0 {
        return false;
    }
    write(UART + 0x1c, byte.into());
    true
}

// STUI temporarily maps the unique ID over flash bank 0. The entire function,
// including its literal pool, must execute from SRAM. cortex-m-rt copies .data.*.
#[unsafe(link_section = ".data.read_unique_id")]
#[inline(never)]
fn unique_id() -> [u32; 4] {
    let mode = read(EFC0);
    write(EFC0, mode | (1 << 16)); // SAM3X sequential-code optimization erratum.
    while read(EFC0 + 8) & 1 == 0 {}
    write(EFC0 + 4, 0x5a00_000e); // Start Read Unique Identifier.
    while read(EFC0 + 8) & 1 != 0 {}
    let id = [
        read(FLASH),
        read(FLASH + 4),
        read(FLASH + 8),
        read(FLASH + 12),
    ];
    write(EFC0 + 4, 0x5a00_000f); // Stop Read Unique Identifier.
    while read(EFC0 + 8) & 1 == 0 {}
    write(EFC0, mode);
    id
}

pub fn serial_number() -> [u8; 32] {
    let id = cortex_m::interrupt::free(|_| unique_id());
    let mut serial = [b'0'; 32];
    for (word_index, word) in id.into_iter().enumerate() {
        for nibble in 0..8 {
            let value = ((word >> (28 - nibble * 4)) & 0xf) as usize;
            serial[word_index * 8 + nibble] = b"0123456789ABCDEF"[value];
        }
    }
    serial
}

// The boot mapping can change as soon as GPNVM1 is cleared. Keep this entire
// handover, including its literal pool, in SRAM (ArduinoCore-sam's banzai).
#[unsafe(link_section = ".data.enter_bootloader")]
#[inline(never)]
pub fn enter_bootloader() -> ! {
    cortex_m::interrupt::disable();
    // Select the factory SAM-BA ROM without erasing the application here.
    // FFF checks the chip identity and performs the erase during the upload.
    while read(EFC0 + 8) & 1 == 0 {}
    write(EFC0 + 4, 0x5a00_010c); // Clear GPNVM1 (boot from ROM).
    while read(EFC0 + 8) & 1 == 0 {}
    cortex_m::asm::dsb();
    write(0x400e_1a00, 0xa500_0005); // Reset the processor and peripherals.
    loop {
        cortex_m::asm::nop();
    }
}
