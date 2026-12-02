# Blink test firmware

```sh
task build-firmware -- --list
task build-firmware -- --rp2350-pico-2-w --sam3x8e
task build-firmware
```

Images go to `test-firmware/out/firmware_blink_<selector>.<extension>`. All targets emit BIN, HEX and ELF. Pico targets also emit UF2.

## Setup on a new machine

Install Git, Rustup, Task, `curl`, and the host development tools. On Linux,
install a C build toolchain, Bash, `tar`, `bzip2`, and `xz`. On macOS, install the
Xcode Command Line Tools and, on Apple Silicon, Rosetta for Arduino's AVR GCC.
On Windows amd64, install the Visual Studio Build Tools with C++ and the Windows SDK.

```sh
task setup -- --firmware-only
task build-firmware
```

`task setup` prepares both the FFF application and firmware. Use
`task setup -- --app-only` to prepare just the application. The
[application build guides](How%20to%20Build%20-%20Linux.md) list additional tools
for the platform and release target.

The first firmware build can also set up its own toolchains. It needs network
access to fetch the pinned Rust components, dependencies, and compiler archives.
Cargo uses the checked-in lockfiles. Compiler archives are verified against
[pinned SHA-256 checksums](../resources/firmware-toolchains.toml) and kept in
`test-firmware/target/toolchains/`. The build uses those paths directly and works
from a fresh shell without an Arduino installation or an `espup` export script.

All 26 targets are supported on Apple Silicon macOS, glibc Linux amd64 or arm64,
and Windows amd64. The pinned Xtensa Rust release has no Intel macOS or Linux
armv7 host compiler. On those hosts, select individual non-Xtensa targets, or
use a supported Linux host for the entire set.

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

- **Due** · Requires `--erase chip --yes`. Blink exposes **FFF Arduino Due Blink** with a unique USB serial. Use Programming USB if Native USB is absent.
- **Pico** · Use Picoboot. Blink exposes a Pico SDK-compatible reset interface and WinUSB descriptors. [Pico guide](pico.md)
- **Octopus F446** · Image starts at `0x08008000`. **ESP** · Use the merged BIN with `--offset 0x0`.
- **ATmega32U4** · Blink has no application USB interface. Double-tap RESET for Caterina or use ISP.
- Due and Pico fixtures use [USB VID/PID 1209:0001](https://pid.codes/1209/0001/) for private tests only.
