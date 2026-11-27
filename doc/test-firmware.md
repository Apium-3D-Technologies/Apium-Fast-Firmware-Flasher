# Blink test firmware

The independent `test-firmware/` Rust workspace compiles and packages small images for
hardware tests with `afk`.

## Prerequisites

- [Rustup](https://rust-lang.org/install/) and [Task](https://taskfile.dev/docs/installation).
- For AVR, put [AVR GCC](https://www.microchip.com/en-us/tools-resources/develop/microchip-studio/gcc-compilers) with device startup files and avr-libc on `PATH`.
- For Xtensa ESP32, S2, and S3, install [espup](https://github.com/esp-rs/espup/releases), run `espup install --targets esp32,esp32s2,esp32s3`, and load the environment it prints.

```sh
rustup target add thumbv6m-none-eabi thumbv7m-none-eabi thumbv7em-none-eabihf thumbv8m.main-none-eabihf riscv32imc-unknown-none-elf riscv32imac-unknown-none-elf
rustup toolchain install nightly-2026-09-01 --profile minimal --component rust-src
```

Install only the targets and tools you need for a single-board build.

## Build

```sh
task build-firmware -- --list
task build-firmware -- --rp2040
task build-firmware -- --sam3x8e
task build-firmware -- --atmega328p --stm32f446-octopus
task build-firmware -- --all
```

The first `--` passes the controller arguments through Go Task. Output goes
to the ignored `test-firmware/out/firmware_blink_<controller>.<extension>` path.

| Selectors | Formats | Blink pin |
| --- | --- | --- |
| `atmega168`, `atmega328p`, `atmega2560`, `atmega4809` | BIN, HEX, ELF | Arduino onboard D13 LED |
| `sam3x8e` | BIN, HEX, ELF | Due onboard D13 LED |
| `stm32f446` | BIN, HEX, ELF | Nucleo onboard LD2 (PA5) |
| `stm32f446-octopus` | BIN, HEX, ELF | External LED with resistor on EXP1 pin 1 (PE8) |
| `rp2040`, `rp2350` | BIN, HEX, ELF, UF2 | Pico/Pico 2 onboard LED (GPIO25) |
| `rp2040-pico-w` | BIN, HEX, ELF, UF2 | External LED with resistor on GPIO15 |
| `rp2040-nano-connect` | BIN, HEX, ELF, UF2 | Nano Connect onboard LED (GPIO6) |
| `rp2040-skr-pico` | BIN, HEX, ELF, UF2 | SKR Pico onboard RGB LED (GPIO24) |
| `esp32`, `esp32-s2`, `esp32-s3`, `esp32-c3`, `esp32-c6`, `esp32-h2` | BIN, HEX, ELF | External LED with resistor on GPIO4 |

| `atmega32u4` | BIN, HEX, ELF | Leonardo/Micro D13 (PC7) |
| `pro-micro-16mhz`, `pro-micro-8mhz` | BIN, HEX, ELF | Pro Micro TX LED (PD5) |
| `stm32f103c8`, `stm32f103cb`, `stm32f401cc`, `stm32f411ce` | BIN, HEX, ELF | Blue/Black Pill PC13 LED |

Select the matching board profile. The Octopus image starts at `0x08008000`.
ESP images include the bootloader and partition table. Use `--offset 0x0`
or set the flash address to `0x0` in the TUI. UF2 uploads need
`--allow-unverified` in the CLI. Due uploads need `--erase chip --yes`.
Use `--protocol picoboot` with RP ELF, BIN, UF2 or HEX images; the TUI selects
Picoboot for physical Pico USB devices. Use BIN with ESP profiles in `afk`.
Every RP format is validated during the build. See [Pico USB flashing](pico.md).
ELF files retain symbols for debugging. ESP HEX contains the merged flash image.

## Arduino Due native USB

Blink exposes USB-CDC as **AFK Arduino Due Blink**, with a unique chip serial number.
AFK selects the Due Native USB profile and enters SAM-BA automatically for uploads.
Onboard D13 blinks every 500 ms. Windows 10/11, macOS, and Linux use their CDC driver.

If an older blink image has disabled Native USB, install this image once through
the **Programming USB port**. Alternatively, hold ERASE briefly, release it, press
RESET, then select the detected USB bootloader. ERASE removes the existing firmware.
RP blink images expose a Pico SDK-compatible USB reset interface for automatic
BOOTSEL entry and application reset, including WinUSB descriptors for Windows.
Other blink targets currently need manual bootloader entry for another upload.

USB `1209:0001` is a shared [pid.codes private-test PID](https://pid.codes/1209/0001/),
not a universally unique ID. Use it only for private tests, never in redistributed,
sold, or manufactured devices.

ATmega32U4 blink intentionally has no USB application interface. Double-tap RESET
for Caterina after flashing, or use ISP recovery. STM32 blink can always be
replaced through the documented ROM transport or an external debug probe.
