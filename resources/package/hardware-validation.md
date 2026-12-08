# Hardware validation

Record FFF version, host OS and architecture, board revision, MCU, bootloader version, transport, and result.

| Reference hardware | Exercise |
| --- | --- |
| Arduino Uno R3 | Upload Intel HEX over STK500v1, verify, and observe restart |
| Classic Nano ATmega328P | Repeat with both legacy 57600 and modern 115200 baud bootloaders |
| Classic Nano ATmega168 | Upload and verify at 19200 baud. Reject images overlapping the bootloader |
| Arduino Nano Every | Check USB detection, 1200-baud entry, ATmega4809 signature, page erase, readback, and sketch restart |
| Leonardo, Micro, Pro Micro 8/16 MHz | Check 1200-baud port switching, preserved partial pages, readback, repeat uploads and standalone application reset |
| Nano Every MuxTO BL and Arduino SAMD21 | Confirm the BOSSA application window, bootloader preservation, readback and application restart. Exercise the SAMD11 bootloader profile on an independent SWD connection. |
| AVR external programmers (ATtiny, ATmega, AVR DA/DB) | Check signature rejection, confirmed chip erase, blank readback, write verification and boot with the recorded fuse configuration |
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

This macOS run covered Programming USB. The Windows workbench results below include Native USB. Release checks cover executable format, linkage, CLI startup, and AVRDUDE extraction.

## Cross-platform setup acceptance

For each advertised combination, record the board profile, actual USB
adapter and interface, transport, host OS and architecture, FFF version,
operation and result. Run through `fff list`, `fff setup --check --offline`,
the applicable setup and the device operation. Repeat the operation without
network access or elevated privileges after setup.

On Windows, validate both CP210x and CH340 on a host without the vendor
packages. Repeat with healthy drivers already bound. Verify that Picoboot
uses the vendor interface and leaves the BOOTSEL storage interface usable.
Test a controller with a failed USB descriptor and record it as an
enumeration failure. On macOS, validate the distributed app and at least
one USB accessory approval. On Linux, test permission failure followed by
successful setup on a desktop and over SSH on Raspberry Pi OS Lite, on
both ARM64 and ARMv7. [Release setup inputs](host-setup.md)

The Windows 1.0.0 baseline detected a Pico in BOOTSEL with Picoboot
blocked by code 28 and a CP2102 without a COM port, also code 28. ESP32,
Uno and Mega answered chip queries. The Due passed SAM-BA upload and
readback over both ports. Blink ran on Programming USB. The application
failed to enumerate over Native USB with code 43. The workbench retest
below records the result with a corrected fixture.

The host-setup implementation was exercised on Windows x64 on
2026-12-02. The CP2102 appeared in `fff detect` with code 28 and without
a COM port. `fff setup` installed the pinned signed CP210x CAB offline
and bound the adapter to COM33. The repeat setup found it already
installed. `fff info esp8266 --port COM33 --allow-reset` identified
the ESP8266EX and 4 MiB flash without a button press. `fff reset esp8266`
then reported a successful reset request. The RP2040 BOOTSEL check showed
a mounted UF2 volume and a separate, blocked Picoboot interface 1.

### Windows x64 workbench, 2026-12-02

| Board and connection | Flash and backup evidence | Application and reset |
| --- | --- | --- |
| Raspberry Pi Pico, RP2040 BOOTSEL | FFF transferred 17,920 payload bytes via the mounted drive with Picoboot blocked (Code 28). Drive uploads have no flash readback or backup. | Onboard LED blink observed after the ROM restarted. |
| Funduinmo Uno, COM29 | Saved 32,256 application bytes, uploaded 190 Blink bytes and verified 256 bytes with AVRDUDE. | DTR reset requested and L blink observed. |
| Arduino Mega 2560, COM30 | Saved 253,952 application bytes. A sparse image exposed sequential page erasure in the bootloader. After correcting the uploader, all 253,952 bytes matched the original backup overlaid with Blink and a 16-byte marker at 0x10100. | Initial observation showed no blink. L blinked after a manual reset and again after a second FFF reset without a button press. |
| Arduino Nano Every, COM25 | Saved 49,152 bytes through the onboard UPDI programmer. A second full read matched the backup overlaid with the 246-byte Blink image. FFF performs the 1200-baud touch itself. | Reset requested and L blink observed. |
| ESP32, CH340 COM28 | Saved 4 MiB. The GPIO4 and GPIO2 images passed ESP device checksum verification across 143,360 and 147,456 bytes respectively. | After FFF reset, D2 blinked with the GPIO2 fixture. The serial monitor received eight HIGH and seven LOW messages. The GPIO4 fixture did not light D2. |
| ESP8266, CP2102 COM33 | Saved 4 MiB. The ROM signature identified the ESP8266, and FFF read back all 270,336 bytes covering the Blink image. | After FFF reset, the monitor received seven Blink messages at 115200 baud. GPIO2 LED blink was observed. |
| Arduino Due, Programming USB COM31 | An application was running. The read-only SAM-BA backup attempt stopped before erase. With erase consent, FFF uploaded the corrected Blink fixture and read back 10,496 bytes. | L blinked after FFF reset. |
| Same Due, Native USB COM34 | Windows enumerated the corrected application as USB 1209:0001 with PnP status OK and problem code 0. The packaged EXE identified COM34 and resolved `flash com34 … --yes --dry-run` to the Native SAM-BA profile. | The operator observed L blink while powered through Native USB. |

The sparse Mega test exercises the erase cursor of the Arduino STK500v2
bootloader. [Arduino bootloader implementation](https://github.com/arduino/ArduinoCore-avr/blob/master/bootloaders/stk500v2/stk500boot.c#L919-L941)
