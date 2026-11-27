# Blink test firmware

```sh
task build-firmware -- --list
task build-firmware -- --rp2350-pico-2-w --sam3x8e
task build-firmware -- --all
```

Images go to `test-firmware/out/firmware_blink_<selector>.<extension>`. All targets emit BIN, HEX and ELF. Pico targets also emit UF2.

## Toolchains

| Family | Requirement |
| --- | --- |
| AVR | AVR GCC and avr-libc on `PATH`, plus the nightly toolchain below. |
| Arm | Install the Rust targets needed for your board: `thumbv6m-none-eabi`, `thumbv7m-none-eabi`, `thumbv7em-none-eabihf`, or `thumbv8m.main-none-eabihf`. |
| ESP | Xtensa uses [espup](https://github.com/esp-rs/espup/releases) for ESP32/S2/S3. RISC-V uses `riscv32imc-unknown-none-elf` or `riscv32imac-unknown-none-elf`. |

```sh
rustup toolchain install nightly-2026-09-01 --profile minimal --component rust-src
```

## Where to look for the blink

| Selectors | LED |
| --- | --- |
| `atmega168`, `atmega328p`, `atmega2560`, `atmega4809`, `sam3x8e` | D13 |
| `atmega32u4` / `pro-micro-16mhz`, `pro-micro-8mhz` | D13 (PC7) / TX (PD5) |
| `stm32f103c8`, `stm32f103cb`, `stm32f401cc`, `stm32f411ce` | PC13 |
| `stm32f446` / `stm32f446-octopus` | LD2 (PA5) / external on EXP1 pin 1 (PE8) |
| `rp2040`, `rp2350` | GPIO25 |
| `rp2040-pico-w`, `rp2350-pico-2-w` | External LED with resistor on GPIO15 |
| `rp2040-nano-connect` / `rp2040-skr-pico` | GPIO6 / onboard RGB on GPIO24 |
| `esp32` variants | External LED with resistor on GPIO4 |

## Flash and reconnect

- **Due** · Requires `--erase chip --yes`. Blink exposes **AFK Arduino Due Blink** with a unique USB serial. Use Programming USB if Native USB is absent.
- **Pico** · Use Picoboot. Blink exposes a Pico SDK-compatible reset interface and WinUSB descriptors. [Pico guide](pico.md)
- **Octopus F446** · Image starts at `0x08008000`. **ESP** · Use the merged BIN with `--offset 0x0`.
- **ATmega32U4** · Blink has no application USB interface. Double-tap RESET for Caterina or use ISP.
- Due and Pico fixtures use [USB VID/PID 1209:0001](https://pid.codes/1209/0001/) for private tests only.
