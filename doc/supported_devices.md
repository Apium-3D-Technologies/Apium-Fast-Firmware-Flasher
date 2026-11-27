# Supported devices

```sh
afk boards           # List all profiles
afk boards pico-2-w  # Show one profile and its flash layout
afk detect           # Find attached devices
```

| Family | Boards | Flash transport and formats |
| --- | --- | --- |
| AVR | Uno R3, classic Nano, Mega 2560 | Serial STK500 · BIN, HEX, ELF |
| AVR | Nano Every, Leonardo, Micro, Pro Micro | JTAG2UPDI or AVR109 · BIN, HEX, ELF |
| AVR | ATmega168/328P/4809/2560/32U4 | External AVRDUDE programmer · BIN, HEX, ELF |
| SAM3X8E | Arduino Due, both USB ports | SAM-BA · BIN, HEX, ELF |
| STM32 | Blue Pill F103C8/CB, Black Pill F401CC/F411CE, Nucleo-F446RE, BTT Octopus v1.1 F446 | ROM UART, USB DFU, or SWD/JTAG, depending on profile · BIN, HEX, ELF |
| ESP | ESP8266, ESP32, S2, S3, C3, C6, H2 | Serial ROM loader · BIN |
| RP2040 / RP2350 | Pico, Pico W, Pico 2, Pico 2 W, Nano RP2040 Connect, BTT SKR Pico | Picoboot · BIN, HEX, ELF, UF2. BOOTSEL drive · UF2 |

- Generic USB-serial adapters and shared BOOTSEL IDs require an exact board selection. Check a classic Nano's MCU and bootloader baud rate in `afk boards <id>`.
- Due uploads clear both flash banks. Confirm in the TUI or pass `--erase chip --yes`.
- STM32 DFU reports flash geometry. UART and debug transports can read chip identity.
- External AVR full erase removes flash bootloaders. EEPROM handling depends on existing fuses.

[Pico guide](pico.md) · [Recovery](../resources/help/recovery.md) · [Hardware validation](../resources/package/hardware-validation.md)
