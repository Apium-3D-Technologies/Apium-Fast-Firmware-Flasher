# Hardware validation

Record AFK version, host OS and architecture, board revision, MCU, bootloader version, transport, and result.

| Reference hardware | Exercise |
| --- | --- |
| Arduino Uno R3 | Upload Intel HEX over STK500v1, verify, and observe restart |
| Classic Nano ATmega328P | Repeat with both legacy 57600 and modern 115200 baud bootloaders |
| Classic Nano ATmega168 | Upload and verify at 19200 baud. Reject images overlapping the bootloader |
| Arduino Nano Every | Check USB detection, 1200-baud entry, ATmega4809 signature, page erase, readback, and sketch restart |
| Leonardo, Micro, Pro Micro 8/16 MHz | Check 1200-baud port switching, preserved partial pages, readback, repeat uploads and standalone application reset |
| AVR external programmers (all five MCU profiles) | Check signature rejection, explicit chip erase, blank readback, write verification and boot with the recorded fuse configuration |
| Blue Pill C8/CB; Black Pill F401/F411 | Check UART identity/capacity, SWD/JTAG, F4 DFU, short final blocks and start after BOOT0 removal |
| Arduino Mega 2560 | Upload and verify data above address 0x10000 |
| Arduino Due | Test both ports, chip-unique CDC serials, automatic 1200-baud re-entry, repeated Native USB uploads, readback across the flash-bank boundary, and reboot from flash |
| BTT Octopus v1.1 STM32F446 | Enter USB DFU manually, preserve the 32 KiB bootloader, and verify readback |
| ST Nucleo-F446RE | Enter ROM UART, test sector erase and explicit chip erase, and compare readback |
| ESP32, S2, S3, C3, C6, H2 | Exercise automatic and manual entry, merged and split images, and checksum verification |
| ESP8266 | Verify ROM identity, the embedded stub, JEDEC size, preserved sectors, split and merged BIN uploads, and full blank readback |
| Pico, Pico W, Pico 2, and Pico 2 W | Direct USB Picoboot: SDK-reset entry, ELF/BIN/UF2 uploads, preserved sparse sectors and image restart. Check capacity detection, blank readback and that erase stays in BOOTSEL. Repeat with two attached devices and no mounted drive |
| Arduino Nano RP2040 Connect | Test automatic entry, manual REC fallback, and target selection with a second RP2040 attached |
| BTT SKR Pico v1.0 | Test BOOT jumper, board-specific Klipper UF2, and restart with the jumper removed |

## Checks on every host

- Detect the target with blank flash, in ROM/bootloader, and with an application installed. Record how you entered each state.
- Attach two similar devices. Check identity across reconnects, cancellation while waiting, and recovery after interruption.
- Windows · Test DFU and PICOBOOT WinUSB binding. Linux · Check USB and serial permissions, including the mounted BOOTSEL path.
- Isolate loads. For electrical validation, record schematic revision, isolation, and pin measurements during power-on, reset, bootloader entry, erase, deactivation, and power interruption.

## Recorded result

| Date and setup | Result |
| --- | --- |
| 2026-11-27 · macOS arm64 · AFK 0.1.0 working tree · Due SAM3X8E Programming USB (`2341:003d`) | Blink passed chip identity, readback (10,496 bytes), and reset request. Board revision and ROM version were not recorded. |

- Programming USB serial: `03536373332351703291`
- Blink SHA-256: `6c49a99db3ff9a225eccb1ef713df7307b466f65677a491a38ac502077b15126`

Native USB, standalone erase, and other host/controller/transport combinations await hardware validation. Release checks cover executable format, linkage, CLI startup, and AVRDUDE extraction.
