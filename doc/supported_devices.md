# Supported Devices

| Device | Profile ID | Upload method | Firmware |
| --- | --- | --- | --- |
| Arduino Uno R3 | `arduino-uno-r3` | STK500v1 over serial | BIN, HEX, ELF |
| Arduino Nano (ATmega328P) | `arduino-nano-atmega328p` | STK500v1 at 115200 baud or 57600 baud for the old bootloader | BIN, HEX, ELF |
| Arduino Nano (ATmega168) | `arduino-nano-atmega168` | STK500v1 at 19200 baud | BIN, HEX, ELF |
| Arduino Nano Every | `arduino-nano-every` | Onboard JTAG2UPDI via USB | BIN, HEX, ELF |
| Arduino Mega 2560 | `arduino-mega-2560` | STK500v2 (Wiring) over serial | BIN, HEX, ELF |
| Arduino Due (Programming Port) | `arduino-due-programming` | SAM-BA over UART | BIN, HEX, ELF |
| Arduino Due (Native USB Port) | `arduino-due-native` | SAM-BA over USB serial | BIN, HEX, ELF |
| BTT Octopus v1.1 (STM32F446, 32 KiB bootloader) | `btt-octopus-v1.1-f446` | USB DFU | BIN, HEX, ELF |
| ST Nucleo-F446RE | `nucleo-f446re` | STM32 ROM UART | BIN, HEX, ELF |
| ESP32, S2, S3, C3, C6, H2 | `esp32`, `esp32-s2`, `esp32-s3`, `esp32-c3`, `esp32-c6`, `esp32-h2` | ESP serial bootloader | BIN |
| ESP8266 | `esp8266` | ESP8266 ROM UART with embedded Espressif stub | BIN |
| Raspberry Pi Pico / Pico H (RP2040) | `pico` | BOOTSEL drive or direct USB Picoboot | UF2; BIN, ELF, HEX via Picoboot |
| Raspberry Pi Pico W / Pico WH (RP2040) | `pico-w` | BOOTSEL drive or direct USB Picoboot | UF2; BIN, ELF, HEX via Picoboot |
| Arduino Nano RP2040 Connect | `arduino-nano-rp2040-connect` | 1200-baud bootloader entry or manual BOOTSEL drive or direct USB Picoboot | UF2; BIN, ELF, HEX via Picoboot |
| BTT SKR Pico v1.0 (RP2040) | `btt-skr-pico-v1.0` | BOOT jumper and BOOTSEL drive or direct USB Picoboot | UF2; BIN, ELF, HEX via Picoboot |
| Raspberry Pi Pico 2 and Pico 2 W (RP2350), with or without headers | `pico-2`, `pico-2-w` | Direct USB Picoboot or BOOTSEL drive | Arm UF2; BIN, ELF, HEX via Picoboot |
| Leonardo / Micro / Pro Micro (8 or 16 MHz) | `arduino-leonardo`, `arduino-micro`, `pro-micro-8mhz`, `pro-micro-16mhz` | AVR109/Caterina | BIN, HEX, ELF |
| Generic AVR, full flash | `atmega168`, `atmega328p`, `atmega2560`, `atmega4809`, `atmega32u4` | External AVRDUDE programmer; explicit chip erase | BIN, HEX, ELF |
| Blue Pill STM32F103C8/CB | `stm32f103c8`, `stm32f103cb` | ROM UART or SWD/JTAG | BIN, HEX, ELF |
| Black Pill STM32F401CC/F411CE | `stm32f401cc`, `stm32f411ce` | ROM UART, ROM DFU, or SWD/JTAG | BIN, HEX, ELF |

- Classic Nano boards with generic FTDI or CH340 bridges need a manual profile selection. Nano Every is detected by its Arduino USB ID. [Arduino AVR core](https://github.com/arduino/ArduinoCore-avr/blob/master/boards.txt) · [Arduino megaAVR core](https://github.com/arduino/ArduinoCore-megaavr/blob/master/boards.txt)
- RP BOOTSEL USB IDs identify the MCU family, not the exact board. Select the exact profile. `--protocol picoboot` verifies full sectors over USB and preserves neighboring bytes; the UF2 drive route requires `--allow-unverified`. See [Pico USB flashing](pico.md).
- Arduino Due uploads erase both flash banks. Confirm on the TUI review screen or pass `--erase chip --yes` in the CLI. [Arduino Due documentation](https://store.arduino.cc/products/arduino-due)

## Pending profiles

- **Classic AVR** — Uno R1/R2 and Pro Mini profiles, including ATmega168 variants.
- **Arduino and compatible boards** — Uno WiFi Rev2, Zero, Nano 33 IoT, MKR, Feather/Trinket M0, Uno R4 Minima/WiFi, Nano R4, and Nano 33 BLE/BLE Sense.
- **Klipper boards** — Other Octopus revisions, SKR Mini E3 and SKR 1.3/1.4/2/3, Manta M4P/M8P, Creality, EBB36/42, Duet, and Mellow Fly-DP5 (STM32F072). Katapult USB/CAN, SD-card uploads, and LPC1768/1769 mass storage are pending. [Fly-DP5 specifications](https://docs.3dmellow.com/en/docs/ProductDoc/MainBoard/fly-d/fly-dp5/)
- **Other targets** — Additional STM32 families beyond F103, F401, F411, and F446.

## Validation

New profiles and adapter combinations are hardware-unconfirmed until their test
matrix is completed. USB IDs select candidates; chip identity is checked through
the programming transport. DfuSe currently confirms flash geometry rather than
an independent silicon ID. Generic AVR chip erase removes an existing bootloader
and may erase EEPROM according to existing fuse settings.

Use `afk doctor`, `afk programmers`, and `afk guide recovery` for connection paths.

See the [flash/reset audit](flash-reset-audit.md) and
[hardware validation matrix](hardware-validation.md) for tested scope and remaining checks.
