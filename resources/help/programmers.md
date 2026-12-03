# External programmers

```sh
fff programmers
fff setup --check
fff flash atmega32u4 app.hex --protocol avr-programmer --programmer atmelice_isp --port usb:SERIAL --erase chip --yes
fff flash stm32f411ce app.elf --protocol swd --probe VID:PID:SERIAL
```

- Check voltage, wiring, and OS drivers. Use a unique selector when several adapters are attached.
- AVRDUDE lists ISP, UPDI, PDI, TPI, JTAG, and bootloader adapters. FFF checks the chip signature before writing. Catalog entries still need hardware validation.
- CMSIS-DAP v1/v2 and ST-Link are reference probe paths. Use `--protocol jtag` when supported by the board and probe.
- AVR chip erase removes flash bootloaders and can erase EEPROM according to the existing fuses. FFF leaves fuse settings unchanged.
