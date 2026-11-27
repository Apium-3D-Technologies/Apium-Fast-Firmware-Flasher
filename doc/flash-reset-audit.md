# Flash and reset audit

Scope: 19 controllers, 33 board profiles. Software review and host-side tests;
physical validation is tracked separately in [hardware-validation.md](hardware-validation.md).
A verified write and a requested reset do not prove that an application started.

| Controller | Profiles | Flash and verification | Entry / application start |
| --- | --- | --- | --- |
| ATmega168 | Nano 168; external programmer | AVRDUDE signature, preserved pages, readback | Serial reset; ISP requires compatible existing fuses |
| ATmega328P | Uno R3; Nano 328P; external programmer | Same; Nano baud fallback | DTR reset; ISP fuse caveat |
| ATmega2560 | Mega 2560; external programmer | Same, including extended flash addresses | STK500v2 leave; DTR reset; ISP fuse caveat |
| ATmega4809 | Nano Every; external programmer | UPDI signature, page erase, readback | Every bridge uses 1200-baud entry; programmer releases target. Standalone reset requires RESET |
| ATmega32U4 | Leonardo; Micro; Pro Micro 8/16 MHz; external programmer | AVR109 single session; preserved pages and readback | 1200-baud entry, same USB location; Exit Bootloader starts application |
| SAM3X8E | Due Programming / Native | CHIPID, both-bank erase, page readback, GPNVM boot selection | Programming bridge erase/reset; Native needs cooperative CDC or manual ERASE/RESET; application-mode Native reset requires Programming USB or the RESET button |
| STM32F103C8 | Blue Pill C8 | ROM UART or SWD/JTAG; ID, capacity, readback | Manual ROM entry; UART GO or probe reset/run |
| STM32F103CB | Blue Pill CB | Same, with 128 KiB capacity check | Same |
| STM32F401CC | Black Pill F401 | UART, SWD/JTAG, ROM DFU; readback | Manual ROM entry; GO, DFU leave or probe reset/run |
| STM32F411CE | Black Pill F411 | Same, with controller-specific sectors | Same |
| STM32F446 | Nucleo; Octopus 32 KiB | UART / probe on Nucleo; DFU on Octopus; protected profile boundaries | Manual ROM entry; GO / DFU leave / probe reset/run |
| ESP32 | ESP32 serial | Detected chip/capacity; security checks; checksum verification | DTR/RTS boot entry and reset; manual BOOT fallback |
| ESP32-S2 | ESP32-S2 serial | Same | Same; native USB depends on the active firmware/ROM interface |
| ESP32-S3 | ESP32-S3 serial | Same | Same; USB Serial/JTAG reset handled by espflash |
| ESP32-C3 | ESP32-C3 serial | Same | Same |
| ESP32-C6 | ESP32-C6 serial | Same | Same |
| ESP32-H2 | ESP32-H2 serial | Same | Same |
| RP2040 | Pico; Pico W; Nano RP2040 Connect; SKR Pico | Picoboot USB family check, profile bounds, preserved 4 KiB sectors and readback; UF2 drive fallback remains unverified | Pico SDK-compatible USB reset entry; Nano 1200-baud fallback; ROM reboot after verification |
| RP2350 | Pico 2 | Picoboot preserved sectors and readback; ELF Arm validation, UF2 family/bounds; UF2 drive fallback remains unverified | SDK-compatible USB reset entry; ROM reboot after verification |

## Corrections

- AVR identity, preservation, erase, write and verification share one connection.
  Writes remain paused until preparation succeeds; cancellation kills the process
  before releasing its input barrier. Standalone erase reads back the full chip.
- Caterina reset exits its bootloader rather than stopping after the 1200-baud touch.
- DFU sets an explicit address for every transfer, including a short final block,
  and checks manifestation state before considering leave complete.
- Probe reset explicitly releases the halted core. ESP standalone reset opens with DTR inactive.
- Cortex-M images starting at the application base require valid RAM stack and
  Thumb reset vectors. Due also requires its reset handler in the image before chip erase.
  STM32 start requests check the vectors read back from flash; data-only updates
  can finish without starting an invalid application.
- Direct Picoboot uses the built-in Rust libraries on all six release targets.
  It reads all touched sectors before erasing, preserves omitted bytes and verifies
  whole sectors. The exact external flash capacity remains profile-based. See [Pico guide](pico.md).
- RP erase ranges use 4 KiB sectors. Sparse UF2 does not preserve omitted pages
  within a touched sector. A failed filesystem flush reports an unknown upload result.
- Readback evidence survives a later restart failure.
- Due handling requires no custom firmware protocol. Standard 1200-baud Native
  entry can erase firmware and is never substituted for application reset.

## Software checks

- AVRDUDE 8.3 in-memory dryboot/dryrun: all five AVR controllers, page-preserving
  upload, chip erase/upload, standalone erase/blank readback, and cancellation at
  the preparation barrier. Mega includes a write above 0x10000. No hardware is opened.
- DFU transport model: changing transfer sizes, readback addresses, manifestation,
  disconnect, invalid states and truncated replies.
- Cortex-M vector bounds; SAM chip identity, bank selection and USB read lengths;
  UART ACK/NACK and checksums; probe algorithm availability; ESP security refusal;
  CLI dry runs, consent checks and target-transition ambiguity.
- Release builds check target architecture and linkage. Runtime tests on a host
  do not establish USB-driver or hardware compatibility on another host.

Validated on macOS arm64: 78 project tests, 10 Due firmware tests, 119 image
preflights across all 33 profiles, and all 25 Blink build variants. Six release
targets are built; native runtime smoke testing here covers macOS arm64.

## Hardware limits

- A controller without a working bootloader needs its supported ROM interface or
  an external programmer/debug probe. USB enumeration alone cannot identify every
  board or make firmware without USB support reappear.
- STM32 DFU checks advertised flash geometry; it cannot independently establish the
  exact silicon identity. UART and debug transports additionally read chip identity
  and capacity. Clear BOOT0 for subsequent normal boots; UART GO is a jump, not a
  complete hardware reset. Firmware must initialize VTOR and peripherals correctly.
- AVR ISP erase keeps existing fuses. BOOTRST pointing at an erased bootloader,
  clock fuses or lock settings may require a separate, reviewed configuration.
  For USB programmers, use a supported unique serial selector or connect only one
  matching programmer; a generic `usb` selector does not establish adapter identity.
- Direct Picoboot checks the ROM USB family but does not independently measure
  external flash capacity or confirm application startup. Physical Pico validation
  is pending.
- UF2 cannot independently confirm capacity, written bytes or application startup.
  AFK requires explicit unverified-upload consent. BOOTSEL/REC straps may need removal.
- DTR/RTS reset requires working reset wiring. Native USB, missing CDC support,
  protection, power loss and damaged bootloaders can require manual recovery.
  AFK does not automatically unlock protection or rewrite security fuses.

## Protocol references

- [AVRDUDE 8.3 AVR109 transport](https://github.com/avrdudes/avrdude/blob/v8.3/src/butterfly.c)
- [Arduino Caterina](https://github.com/arduino/ArduinoCore-avr/blob/master/bootloaders/caterina/Caterina.c)
- [SAM3X8E memory definitions](https://github.com/arduino/ArduinoCore-sam/blob/master/system/CMSIS/Device/ATMEL/sam3xa/include/sam3x8e.h)
- [ST AN3156: USB DFU](https://www.st.com/resource/en/application_note/cd00264379.pdf)
- [ST AN3155: USART bootloader](https://www.st.com/resource/en/application_note/an3155-usart-protocol-used-in-the-stm32-bootloader-stmicroelectronics.pdf)
- [ST AN2606: ROM entry](https://www.st.com/resource/en/application_note/an2606-stm32-microcontroller-system-memory-boot-mode-stmicroelectronics.pdf)
- [espflash reset implementation](https://github.com/esp-rs/espflash/blob/v4.7.0/espflash/src/connection/reset.rs)
- [RP2040 datasheet](https://datasheets.raspberrypi.com/rp2040/rp2040-datasheet.pdf)
- [RP2350 UF2 loader](https://github.com/raspberrypi/pico-bootrom-rp2350/blob/master/src/nsboot/usb_virtual_disk.c)
