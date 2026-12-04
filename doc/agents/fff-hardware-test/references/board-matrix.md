# Board matrix

Run the eight steps in [`SKILL.md`](../SKILL.md). Rust fixtures are in `test-firmware/out/`. From the repository root, `task build-firmware -- --list` lists selectors and filename stems, and `task build-firmware -- --SELECTOR` builds the selected image. Use `38400` baud, 8N1 for the current Blink consoles. The baud listed for a bootloader is for programming. [Fixture build and wiring](../../../test-firmware.md)

| Board | FFF profile and transport | Fixture selector and filename | Erase mode and expected dump |
| --- | --- | --- | --- |
| Arduino Uno | `arduino-uno-r3`, `stk500v1` | `atmega328p`, `arduino_nano_atmega328p.hex` | `application`, 32,256 bytes from `0x0` |
| Arduino Mega | `arduino-mega-2560`, `stk500v2` | `atmega2560`, `arduino_mega_2560.hex` | `application`, 253,952 bytes from `0x0`. Verify through the last application page, including addresses above `0x10000`. |
| Arduino Due | `arduino-due-programming` and `arduino-due-native`, `sam-ba` | `sam3x8e`, `arduino_due.bin` at `0x00080000` | `application`, 524,288 bytes from `0x00080000` across both banks |
| Classic Arduino Nano | `arduino-nano-atmega328p`, `stk500v1` | `atmega328p`, `arduino_nano_atmega328p.hex` | `application`, 30,720 bytes from `0x0` |
| Arduino Nano Every | `arduino-nano-every`, `jtag2updi` | `atmega4809`, `arduino_nano_every.hex` | `full`, 49,152 bytes from `0x0`. The 1200-baud touch enters the onboard programmer. Test `fff reset` separately for the application. |
| ESP32 | `esp32`, `esp` | `esp32-gpio2`, `esp32_gpio2.bin` at `0x0` | `full`, detected physical flash size from `0x0` |
| ESP32-C3 Mini | `esp32-c3`, `esp` | `esp32-c3`, `esp32_c3.bin` at `0x0` | `full`, detected physical flash size from `0x0` |
| ESP8266 | `esp8266`, `esp` | `test-firmware/target/esp8266/esp8266/esp8266.bin` at `0x0` | `full`, 4 MiB from `0x0` for this fixture |
| Raspberry Pi Pico / Pico H (RP2040) | `pico`, `picoboot` | `rp2040`, `pico.uf2` | `application`, 2 MiB from `0x10000000` |

For serial targets pass the currently resolved serial port. For operations that expose `--protocol`, select the matrix transport explicitly. When a board offers stable identity only on one interface, confirm its physical USB path at each transition. Use the [profile definitions](../../../../resources/boards.toml) for expected MCU and application bounds.

### Classic Nano

The Windows reference was ATmega328P at 115200 baud. Start with that profile and check the returned signature. If synchronization fails on a confirmed ATmega328P board with an old bootloader, try 57600. Record the successful programming baud and use it for flash, extract and erase. For a confirmed ATmega168 use `arduino-nano-atmega168`, `arduino_nano_atmega168.hex` and 19200 baud. Its application dump is 14,336 bytes from `0x0`. An ambiguous board or USB bridge match must be resolved before writes.

### Arduino Due

1. **Info.** Use a known active SAM-BA endpoint or use the current Blink fixture's non-erasing Native USB handover. The qualifying application identifies as `FFF Arduino Due Blink`, `1209:0001`, device release `0x0102`. The Native ROM identifies as `03eb:6124`. Pin the physical Windows port and match the ROM endpoint after reconnect. If the in-command handover fails and the matching ROM is already active, retry Info on that exact endpoint. If neither safe path is available, mark Info blocked. The ordinary Programming-port ROM entry and the ERASE button can erase installed firmware.
2. **Flash, observe and reset.** For steps 2–4 use `arduino-due-programming` and the Programming USB port. The authorized Blink flash can request the necessary erase. Use that same application's serial console to capture the restart. The Native USB application connection has no firmware-independent FFF reset.
3. **Extract.** Switch to Native USB after reset is verified. Record the Native Blink console and identity. Run `fff extract arduino-due-native DUMP_PATH --port NATIVE_APP_PORT --protocol sam-ba --json` to trigger the fixture's non-erasing handover. In WSL be ready to attach the new ROM USB identity within FFF's 30-second handover window. FFF pairs the app and ROM by their Linux USB location during that window. USB/IP can assign a new Linux location even at the same physical Windows port. If the operation times out and the matching ROM is already active, re-resolve it and retry extraction there with a fresh output path. Record the ROM endpoint and MCU UID and compare with any UID read in step 1. An unsuccessful read blocks erase.
4. **Erase and restore.** Use `arduino-due-native` with the freshly confirmed ROM endpoint for both steps. Rescan after erase and pass the exact `--device ID` or `--port PORT` for restore, including when both Due ports are visible. After verify and restart, return to the Native USB Blink console for step 8.

### ESP boards

- Use `--offset 0x0` for the merged BIN in step 2 and for each extracted dump in step 7. Use the detected flash size from the hardware evidence, since the profile may describe a wider range. If security settings block readback, stop the test before erase.
- For ESP32-C3 Mini prefer the board's native USB Serial/JTAG if that is the fixture connection. Record any switch of USB mode and use its current serial port. A UART-based test can instead use the connected UART0 bridge or adapter. Use the same physical board for programming and observation.
- For ESP8266 build the PlatformIO fixture with `pio run -d test-firmware/esp8266` if `esp8266.bin` is missing or stale. Confirm the 4 MiB flash capacity first. The current fixture uses 38400 baud. An older image that only emits legacy messages cannot provide the requested sequence and reset evidence.

### Raspberry Pi Pico

- Start step 1 with the RP2040 in BOOTSEL and use `fff info pico --device ROM_ID --protocol picoboot --no-reset --json`. The live `controller_family` of `rp2040` is sufficient in this mode. Record measured capacity when available. Use explicit `--protocol picoboot` for flash, extract, erase and restore. The UF2 file in step 2 is a firmware format. This round trip requires direct USB verification, extract and erase.
- Attach the BOOTSEL and application identities as needed. For the standard RP2040 Pico, BOOTSEL is `2e8a:0003`. Repo Blink currently uses `1209:0001` and provides a CDC console and reset interface. The VID:PID is shared with the Due fixture, so also identify the board by product and physical connection. Re-resolve the application endpoint after flash or reset.
- In step 5 allow the Blink fixture's Pico reset interface to enter BOOTSEL. If USB reattachment delays the handover, record the interruption and continue on the confirmed ROM endpoint. Use manual BOOTSEL for a separately recorded fallback when necessary. Erase leaves BOOTSEL active. Restore the extracted BIN through Picoboot at `0x10000000`, then reattach the Blink application for step 8. [Pico transport details](../../../pico.md)
