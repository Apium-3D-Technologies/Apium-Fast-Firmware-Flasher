// SAM3X8E SRAM applet. Called by SAM-BA with a Cortex-M vector table.
// Only use ISP with an external 3.3 V / 5 V translator. No SAM flash writes.
#include <stdint.h>
#define REG(addr) (*(volatile uint32_t *)(addr))
#define A 0x400e0e00
#define C 0x400e1200
#define MOSI (1u << 26)
#define MISO (1u << 25)
#define SCK  (1u << 27)
#define RESET (1u << 29) // Due D10
#define RESULT REG(0x20001c00)
#define ARG REG(0x20001c04)
#define DATA ((volatile uint8_t *)0x20001d00)

static void delay(unsigned n) {
    while (n--) __asm volatile ("nop");
}

static uint32_t spi(uint32_t value) {
    for (unsigned i = 0; i < 32; ++i) {
        REG(A + 0x34) = SCK;
        if (value >> 31) REG(A + 0x30) = MOSI;
        else REG(A + 0x34) = MOSI;
        delay(180);
        REG(A + 0x30) = SCK;
        delay(180);
        value = (value << 1) | !!(REG(A + 0x3c) & MISO);
    }
    REG(A + 0x34) = SCK;
    return value;
}

static uint32_t signature(void) {
    uint32_t sig = 0;
    for (unsigned i = 0; i < 3; ++i)
        sig = (sig << 8) | (spi(0x30000000 | (i << 8)) & 255);
    return sig;
}

static int enable(void) {
    REG(C + 0x30) = RESET;
    delay(50000);
    REG(C + 0x34) = RESET;
    delay(700000);
    return ((spi(0xac530000) >> 8) & 255) == 0x53 && signature() == 0x1e9489;
}

__attribute__((section(".text.entry")))
void entry(void) {
    unsigned cmd = RESULT;
    unsigned addr = ARG;
    RESULT = 0;
    if (cmd == 0) { // RAM-only probe, no peripheral access
        RESULT = 0x46464631;
        return;
    }
    if (cmd == 1) {
        REG(0x400e0610) = (1 << 11) | (1 << 13);
        REG(A + 0x34) = MOSI | SCK;
        REG(A + 0x14) = MISO;
        REG(A + 0x10) = MOSI | SCK;
        REG(A) = MOSI | SCK | MISO;
        REG(C + 0x30) = RESET;
        REG(C + 0x10) = RESET;
        REG(C) = RESET;
        if (!enable()) return;
        ARG = (spi(0x58000000) & 255) | ((spi(0x58080000) & 255) << 8);
    } else if (cmd == 2 && addr <= 0x3f80 && !(addr & 127)) {
        for (unsigned i = 0; i < 128; ++i)
            DATA[i] = spi(0x20000000 | ((i & 1) << 27) | (((addr + i) >> 1) << 8));
    } else if (cmd == 3 && addr == 0xac800000 && signature() == 0x1e9489) {
        spi(0xac800000);
        delay(700000);
        if (!enable()) return;
    } else if (cmd == 4 && addr <= 0x3f80 && !(addr & 127) && signature() == 0x1e9489) {
        for (unsigned i = 0; i < 128; ++i)
            spi(0x40000000 | ((i & 1) << 27) | ((i >> 1) << 8) | DATA[i]);
        spi(0x4c000000 | ((addr >> 1) << 8));
        delay(300000);
    } else if (cmd == 5) {
        REG(A + 0x14) = MOSI | SCK;
        REG(C + 0x14) = RESET;
    } else if (cmd == 6) {
        for (unsigned i = 0; i < 512; ++i)
            if ((spi(0xa0000000 | (i << 8)) & 255) != 255) return;
    } else return;
    RESULT = 0x46464631;
}
