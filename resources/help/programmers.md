# External programmers

`afk programmers` lists IDs in the bundled AVRDUDE catalog.
`afk doctor` lists debug probes and their selectors.

AVR example:
`afk flash application.hex --board atmega32u4 --protocol avr-programmer --programmer atmelice_isp --port usb:SERIAL --erase chip --yes`

ARM example:
`afk flash application.elf --board stm32f411ce --protocol swd --probe VID:PID:SERIAL`

Use `--protocol jtag` for a compatible JTAG connection. Supported probe drivers
come from the pinned probe-rs build; CMSIS-DAP v1/v2 and ST-Link are reference paths. A probe identifies its own USB
adapter first; the connected STM32 ID and capacity are checked before writing.

The AVRDUDE catalog includes ISP, UPDI, PDI, TPI, JTAG, bootloaders, and
platform-specific adapters. Catalog presence is not hardware validation or proof
that the adapter supports the selected MCU. AVRDUDE checks the device signature
before AFK issues an erase/write. Some adapters require OS-specific drivers.
Windows bundles use the static MinGW AVRDUDE build for USB backend coverage.
FTDI/libusb adapters can require a WinUSB-compatible driver binding. AFK does not
install drivers or change security configuration.

External AVR chip erase removes an existing bootloader and may erase EEPROM
according to the device's existing fuse settings. Fuses and lock bits are not
rewritten automatically. Hardware combinations remain unconfirmed until tested.
