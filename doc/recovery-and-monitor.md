# Recovery and serial monitor

## Prerequisites

Use a matching [probe-rs supported probe](https://probe.rs/docs/getting-started/probe-setup/)
for SWD/JTAG, or an [AVRDUDE programmer](https://github.com/avrdudes/avrdude)
for ISP/UPDI and other AVR programming modes. Check voltage and wiring.

```sh
afk doctor
afk programmers
afk flash app.elf --board stm32f103c8 --protocol swd --probe SELECTOR
afk flash app.hex --board atmega32u4 --protocol avr-programmer --programmer usbasp --port usb --erase chip --yes
afk flash app.bin --board stm32f411ce --dry-run --json
afk monitor --port COM4 --baud 115200 --timestamps --log session.log
```

TUI: M opens the monitor; F5 releases its port and starts firmware selection.
D opens diagnostics; P lists AVR programmers. Runtime details are available with
`afk guide recovery`, `afk guide programmers`, and `afk guide monitor`.

Chip erase removes bootloader content. Security unlock, fuses, option bytes, and
eFuses are never changed automatically. New hardware combinations remain
unconfirmed until tested on the corresponding host and adapter.

## Erase

Use the **Erase** menu or `afk erase` to clear flash without a firmware file.
The default `--mode application` preserves the bootloader areas explicitly
reviewed in the selected profile. `--mode full` also removes flash bootloaders.
The Due's factory SAM-BA bootloader lives in ROM and always remains available.

```sh
afk erase --board arduino-due-native --dry-run --json
afk erase --board arduino-due-programming --port /dev/cu.usbmodem1101 --yes
afk erase --board esp32 --port COM4 --mode full --yes --report erase.json
```

Erase requires confirmation, uses a native erase command and verifies the complete
erased range by readback. Unsupported connections stay visible and gray in every
device selection. UF2 and STK500/Caterina upload connections do not provide an AFK
standalone erase operation. ESP preservation is disabled without a reviewed layout;
full erase uses detected capacity. AVR chip erase may affect EEPROM according to
EESAVE and clear hardware lock bits. See `afk guide recovery` for examples and
transport limitations. Erase does not start an empty application: reflash afterward.
