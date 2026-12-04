# Blink test firmware

```sh
task build-firmware -- --list
task build-firmware -- --rp2350-pico-2-w --sam3x8e
task build-firmware
```

Images go to `test-firmware/out/` and are named after the board or controller.
For example, `atmega2560` builds `arduino_mega_2560.hex` and `atmega328p` builds
`arduino_nano_atmega328p.hex`. Use `--list` to see the filename stem for each
selector. All targets emit BIN, HEX and ELF. Pico targets also emit UF2.

The ESP8266 4 MiB test fixture uses the Arduino framework. Build it with
`pio run -d test-firmware/esp8266` and use FFF to flash
`test-firmware/target/esp8266/esp8266/esp8266.bin` at offset zero.
It uses the same blink pattern and console output as the Rust fixtures.

## Blink pattern and serial output

Every image repeats three short pulses (150 ms) followed by three long pulses
(600 ms). The LED is off for 200 ms between pulses, 600 ms between the short and
long groups, and 1000 ms before the pattern repeats. The console sends
`LED ON` and `LED OFF` when the LED changes state. Set the serial monitor to
38400 baud, 8N1. Each blink log line starts with a decimal line number in square
brackets. After boot the first line is `[0] FFF START`. Each LED transition emits
its state and a separate `FFF STATUS seq=XXXXXXXX` line with the existing
eight-digit hexadecimal transition counter. Both counters start again at zero
after a reset. A console that reconnects after startup may miss the first lines.

```text
[0] FFF START
[1] LED ON
[2] FFF STATUS seq=00000000
[3] LED OFF
[4] FFF STATUS seq=00000001
```

```sh
fff monitor --port COM4 --baud 38400
```

| Target | Console |
| --- | --- |
| ATmega168, ATmega328P, ATmega2560, Nano Every | Board's USB serial bridge |
| Leonardo and Pro Micro | UART1 on TX/D1 and RX/D0 (TXO and RXI on Pro Micro) through a USB-to-TTL adapter |
| Arduino Due | Programming USB or Native USB CDC |
| RP2040 and RP2350 fixtures | Native USB CDC alongside the Pico reset interface |
| Nucleo F446RE | ST-LINK virtual COM port, USART2 TX on PA2 and RX on PA3 |
| Blue Pill, Black Pill and Octopus F446 | USART1 TX on PA9 and RX on PA10 through a 3.3 V USB-to-TTL adapter |
| ESP32, ESP32-S2, ESP8266 | UART0 through the onboard bridge where fitted, or a 3.3 V USB-to-TTL adapter |
| ESP32-C3/C6/H2/S3 | UART0 and native USB Serial/JTAG; USB output never blocks without a host |

For adapter connections, cross TX and RX between the board and adapter and
connect GND to GND. Match the adapter's logic level to the board. The ESP UART0
TX/RX pairs are GPIO1/GPIO3 on ESP32 and ESP8266, GPIO43/GPIO44 on ESP32-S2/S3,
GPIO21/GPIO20 on ESP32-C3, GPIO16/GPIO17 on ESP32-C6, and GPIO24/GPIO23 on ESP32-H2.

## Serial Plotter

Send `plotter` followed by Enter in the FFF Serial Monitor, then press **Tab** to
open the Serial Plotter. The firmware switches its serial output from blink logs
to four named measurements every 250 ms. `sin` and `cos` complete a cycle every
eight seconds. `drift` moves gradually and `sensor` fluctuates more quickly.

```text
sin:0 cos:100 drift:3 sensor:31
sin:20 cos:98 drift:5 sensor:28
```

The LED continues to blink. Reset the board to resume the blink logs.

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

All 27 Rust firmware targets are supported on Apple Silicon macOS, glibc Linux amd64 or arm64,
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
| ESP32 family | External LED with resistor on GPIO4 |
| `esp32-gpio2` (classic ESP32) / ESP8266 | GPIO2 |

## Flash and reconnect

- **Due** · Flashing authorizes the required erase of both banks; standalone erase still requires confirmation. Blink exposes **FFF Arduino Due Blink** with a unique USB serial. Use Programming USB if Native USB is absent.
- **Pico** · Use Picoboot. Blink exposes a Pico SDK-compatible reset interface and WinUSB descriptors. [Pico guide](pico.md)
- **Octopus F446** · Image starts at `0x08008000`. **ESP** · Use the merged BIN with `--offset 0x0`.
- **ATmega32U4** · Blink has no application USB interface. Double-tap RESET for Caterina or use ISP.
- Due and Pico fixtures use [USB VID/PID 1209:0001](https://pid.codes/1209/0001/) for private tests only.
