# Architectures

Run `afk boards` to see the available profiles. Each profile describes a
specific MCU, transport, and flash layout.

- AVR ATmega168, ATmega328P, and ATmega2560 use serial STK500v1 or STK500v2 (Wiring).
  The classic Nano uses 115200 or 57600 baud with ATmega328P and 19200 baud with ATmega168.
- Arduino Nano Every uses ATmega4809. A 1200-baud touch switches the onboard USB bridge
  to JTAG2UPDI. Uploads verify flash and preserve fuse settings.
- Arduino Due uses the Cortex-M3 SAM3X8E. Both USB ports reach its SAM-BA ROM monitor.
- STM32F446 uses the ARM Cortex-M4 instruction set. The supported profiles
  target the ROM USB DFU or UART loader with different flash layouts.
- ESP32 and ESP32-S2/S3 use Xtensa. ESP32-C3/C6/H2 use RISC-V. Select the
  variant before uploading. The serial loader checks the attached chip.
- RP2040 uses Arm Cortex-M0+. RP2350 supports Arm Cortex-M33 and RISC-V.
  Select firmware built for the exact board and intended architecture.
  Direct USB `--protocol picoboot` supports ELF, BIN, HEX and UF2 with readback.
  The ELF profiles target Arm. BOOTSEL drive uploads remain unverified.

References

- Arduino AVR profiles: https://github.com/arduino/ArduinoCore-avr/blob/master/boards.txt
- Arduino megaAVR profiles: https://github.com/arduino/ArduinoCore-megaavr/blob/master/boards.txt
- Espressif chip and protocol reference: https://docs.espressif.com/projects/esptool/en/latest/
- Raspberry Pi hardware reference: https://www.raspberrypi.com/documentation/microcontrollers/
