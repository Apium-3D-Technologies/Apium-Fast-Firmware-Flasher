# External programmers

```sh
fff programmers
fff setup --check
fff info --programmer usbasp --port usb:001:104
fff flash app.hex --programmer usbasp --port usb:001:104 --yes
fff extract usb:001:104 chip.fff --programmer usbasp
fff flash atmega32u4 app.hex --protocol avr-programmer --programmer atmelice_isp --port usb:SERIAL --erase chip --yes
fff flash stm32f411ce app.elf --protocol swd --probe VID:PID:SERIAL
```

- Check voltage, wiring, and OS drivers. Use a unique selector when several adapters are attached.
- AVRDUDE lists ISP, UPDI, PDI, TPI, JTAG, and bootloader adapters. FFF checks the chip signature before writing. Catalog entries still need hardware validation.
- CMSIS-DAP v1/v2 and ST-Link are reference probe paths. Use `--protocol jtag` when supported by the board and probe.
- AVR chip erase removes flash bootloaders and can erase EEPROM according to the existing fuses. FFF leaves fuse settings unchanged.

Use the programmer address from your system. With a physical programmer, FFF reads the AVR signature to select a full-controller profile. An offline preview needs a chip name when the connection alone cannot identify the target.

## Nano Every

| Connection | Target and address range | Backend |
| --- | --- | --- |
| Normal Nano Every USB port | ATmega4809 sketch flash, 48 KiB | Embedded AVRDUDE, onboard UPDI |
| MuxTO BL (`2341:5058`) | SAMD11 bridge application, `0x1000..0x4000` | MattairTech BOSSA |
| SWD wired to the bridge, profile `arduino-nano-every-muxto-bootloader` | SAMD11 bootloader, `0x0000..0x1000` | probe-rs |

```sh
fff extract arduino-nano-every-muxto bridge.fff --dry-run
fff extract arduino-nano-every-muxto bridge.fff
fff flash arduino-nano-every-muxto MuxTO.bin --dry-run
```

FFF looks for BOSSA beside the FFF executable, in the Arduino board package, then on PATH. Set `FFF_BOSSAC` to select an executable. Use MattairTech bossac for MuxTO and Arduino bossac 1.7.0-arduino3 for the Arduino SAMD21 profiles. The helper must report the expected chip and the exact application window. An upload erases that window and FFF reads it back before requesting reset.
