# Architectures

Use `afk boards` to find the exact profile, then `afk boards <id>` for the flash layout.

| Family | Architecture or transport |
| --- | --- |
| Classic AVR | STK500v1/v2 for classic Arduino boards. Nano uses 115200/57600 baud on ATmega328P or 19200 on ATmega168. |
| Nano Every | ATmega4809 with onboard JTAG2UPDI. |
| Arduino Due | SAM3X8E (Cortex-M3), SAM-BA on both USB ports. |
| STM32 | F103 (Cortex-M3) and F401/F411/F446 (Cortex-M4). Transport depends on the profile. |
| ESP | ESP8266 and ESP32/S2/S3 use Xtensa. ESP32-C3/C6/H2 use RISC-V. |
| Pico | RP2040 (Cortex-M0+) and RP2350 (Cortex-M33 or RISC-V). AFK's Pico ELF profiles target Arm. |

Picoboot supports verified BIN, HEX, ELF and UF2 uploads. BOOTSEL drive uploads require explicit consent for unverified writes.
