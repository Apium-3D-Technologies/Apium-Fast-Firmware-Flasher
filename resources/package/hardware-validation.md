# Hardware validation

The release workflow verifies executable architecture, linkage, CLI startup,
and AVRDUDE extraction. A version tag matching Cargo.toml publishes the
artifacts automatically. Record hardware testing separately using this guide.

`task bundle` writes `apium_afk_<platform>_<architecture>` assets to `dist/`.
Windows uses an `.exe` and Linux uses a `.bin` executable. macOS produces a
local `.app` bundle and a corresponding `.app.zip` release attachment.

Record the host operating system and architecture, board revision, MCU,
bootloader version, afk version, and result for each tested combination.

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

On Windows, verify DFU before and after WinUSB binding. On Linux, exercise
serial permissions, USB permissions, and a mounted BOOTSEL volume. On each host,
identify one device while two similar devices are connected, then unplug both
and finish in a second round. Check cancellation while waiting and error
handling for an interrupted upload using recoverable test hardware.

## Observed locally: 2026-11-27

- Host: macOS arm64; AFK 0.1.0 working tree; Due SAM3X8E. Board revision and
  ROM version were not recorded.
- Programming USB `2341:003d`, serial `03536373332351703291`: corrected Blink
  upload passed chip identity, flash readback and reset request (10,496 bytes
  verified). Blink SHA-256:
  `6c49a99db3ff9a225eccb1ef713df7307b466f65677a491a38ac502077b15126`.
- Native USB, standalone erase, other hosts and other controller/transport
  combinations remain unconfirmed until separately exercised on hardware.

For each controller record identification with blank flash, in ROM/bootloader,
and with an application installed. Record the connection or programmer needed
to move between those states.

For any claimed electrical behavior, measure each critical output on the
specific board revision during power-on, reset, bootloader entry, erase,
deactivation (if applicable), and power interruption. Record the schematic
revision, load-isolation method, and measurements. Keep actuators disconnected
until these checks pass. Flash readback proves the contents of the selected
range.

See `doc/flash-reset-audit.md` in the source checkout for protocol references.
