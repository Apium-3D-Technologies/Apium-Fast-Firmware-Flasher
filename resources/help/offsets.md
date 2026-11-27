# Firmware offsets

Use `afk boards <id>` to inspect the selected profile's writable flash range,
default address, and upstream configuration. An address is absolute in the
selected transport's address space.

- Raw BIN carries no address. Use the exact profile default or pass
  `--offset 0x...`. STM32 internal flash commonly begins at `0x08000000`.
  Firmware linked behind a 32 KiB bootloader starts at `0x08008000` on the
  supported BTT Octopus STM32F446 profile.
- Pico BIN images use absolute flash addresses, defaulting to `0x10000000` with
  `--protocol picoboot`. ELF and UF2 supply their own addresses.
- Arduino Due firmware starts at `0x00080000`. Uploading erases both flash banks.
- Intel HEX records and ELF load segments supply addresses. The ELF loader uses
  physical load addresses. UF2 carries block addresses and a family identifier.
- ESP addresses are offsets into SPI flash. For an image explicitly merged from
  offset zero, pass `--offset 0x0`. Use repeated
  `--segment ADDRESS=FILE` for a bootloader, partition table, and application.
  Read the addresses from your build output. They depend on the chip and image.
- Normal erase affects the sectors or pages touched by the image. Save any
  settings stored in those sectors before replacing the firmware.

References

- Klipper bootloaders: https://github.com/Klipper3d/klipper/blob/master/docs/Bootloaders.md
- STM32 bootloader modes: https://www.st.com/resource/en/application_note/an2606-stm32-microcontroller-system-memory-boot-mode-stmicroelectronics.pdf
- ESP flashing tools: https://docs.espressif.com/projects/esptool/en/latest/
- Raspberry Pi Pico family: https://www.raspberrypi.com/documentation/microcontrollers/pico-series.html
