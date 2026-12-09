# Supported devices

```sh
fff boards           # List all profiles
fff boards pico-2-w  # Show one profile and its flash layout
fff list             # Show currently connected devices and their ports
fff detect           # Wait for the next board you plug in or reconnect
fff info --device DEVICE_ID --json
```

| Family | Boards | Flash transport and formats |
| --- | --- | --- |
| AVR | Uno R3, classic Nano, Mega 2560 | Serial STK500 · BIN, HEX, ELF |
| AVR | Nano Every, Leonardo, Micro, Pro Micro | JTAG2UPDI or AVR109 · BIN, HEX, ELF |
| AVR | Profiled ATtiny, ATmega and AVR DA/DB parts (see `fff boards`) | External AVRDUDE programmer · BIN, HEX, ELF |
| SAMD11 | Nano Every MuxTO bridge | BOSSA for the bridge application. Separate SWD profile for the 4 KiB bootloader |
| SAMD21 | Arduino Zero Native USB, MKR Zero, MKR WiFi 1010, Nano 33 IoT | Arduino BOSSA with 1200-baud entry and application readback |
| SAM3X8E | Arduino Due, both USB ports | SAM-BA · BIN, HEX, ELF |
| Renesas RA4M1 | Arduino Uno R4 Minima | Arduino USB DFU alt 0 · BIN, HEX, ELF |
| STM32 | Blue Pill F103C8/CB, Black Pill F401CC/F411CE, Nucleo-F446RE, BTT Octopus v1.1 F446 | ROM UART, USB DFU, or SWD/JTAG, depending on profile · BIN, HEX, ELF |
| STM32 | BTT SKR Mini E3 v3.0, EBB36/42 v1.2, Octopus Pro F429/H723, Manta M8P v2.0 | SWD for SKR Mini E3 and ROM USB DFU for the other boards · BIN, HEX, ELF |
| STM32F4 | STM32F405RG and STM32F407VG | ROM UART, USB DFU or SWD/JTAG. Select the exact profile when both parts match the reported device ID and capacity. |
| ESP | ESP8266, ESP32, S2, S3, C2, C3, C5, C6, C61, H2, P4 | Serial ROM loader · BIN or addressed BIN segments. ESP32-family builds also accept ESP-IDF `flasher_args.json`. |
| RP2040 / RP2350 | Pico, Pico W, Pico 2, Pico 2 W, Nano RP2040 Connect, BTT SKR Pico | Picoboot · BIN, HEX, ELF, UF2. BOOTSEL drive · UF2 |
| SAMD21 / SAMD51 / nRF52840 | Adafruit Feather M0 Express, Feather M4 Express, Feather nRF52840 Express (S140 v6) | UF2 drive · UF2. SWD · BIN, HEX, ELF with readback |
| Nordic | nRF52832 xxAA, nRF52833 xxAA, nRF52840 xxAA | SWD full-flash profiles, including any installed radio stack |

The new BOSSA, AVR and SWD routes have offline test coverage. Physical validation depends on board revision and programmer. The [programmer guide](../resources/help/programmers.md) shows how to select a memory region and preview an operation.

- Flashing through generic USB-serial adapters or shared BOOTSEL IDs requires an exact board selection. Check a classic Nano's MCU and bootloader baud rate in `fff boards <id>`.
- Due uploads clear both flash banks as part of the flash command. A separate erase still requires confirmation.
- **MCU Info** displays live hardware readings with their sources. Supported fields depend on the connection. For example, STM32 DFU reports ROM flash geometry, while UART and debug probes can read the silicon ID. An AVR bootloader signature comes from the bootloader.
- MCU Info starts as soon as you select the device and any required port, profile, or transport. The read can interrupt the application and leave the board in its bootloader. Use `fff info --no-reset` to limit the read to an already active compatible ROM connection. On Arduino Due, select an already active SAM-BA connection.
- External AVR full erase removes flash bootloaders. EEPROM handling depends on existing fuses.
- The new BTT profiles, Uno R4 Minima, ESP32-C5 and ESP32-P4 still need hardware validation. Choose the exact MCU, board revision and bootloader layout. EBB ROM DFU profiles cover firmware linked at flash base or after an existing 8 KiB Katapult. The update runs through USB ROM DFU.
- On the Uno R4 Minima, double-tap RESET to enter Arduino DFU and run `fff flash arduino-uno-r4-minima sketch.bin --allow-unverified`. Arduino DFU finishes the write by restarting the board. Readback is available through `fff extract` when the bootloader advertises DFU upload. On Windows, the DFU interface needs WinUSB access.
- The Adafruit Feather profiles need hardware validation. Double-tap RESET to mount the UF2 drive and use `fff flash BOARD sketch.uf2 --allow-unverified`. FFF checks the bootloader identity, UF2 family and application bounds.

[Firmware backups](wiki/extract.md#backup-and-restore) · [Recovery](../resources/help/recovery.md) · [Hardware validation](../resources/package/hardware-validation.md)
