# Connection and recovery

```sh
fff list
fff setup --check
fff detect --active --device ID
fff detect --active --device ID --board PROFILE --allow-reset
fff flash PROFILE image.bin --dry-run
```

- Run `fff list` for the current connections. To identify one board among several, start `fff detect` and reconnect only that board. Press Ctrl+C to stop waiting.
- Passive USB discovery identifies connections. Shared bootloader IDs and generic USB-UART adapters need a board profile.
- Active serial or debug identification with `fff detect` needs `--allow-reset`.
- `--dry-run` with a profile checks the local image and memory plan without opening hardware. `--report FILE` writes a new JSON report.

To inspect reported access problems, run `fff list`. Run `fff setup --check`
to inspect host drivers and device permissions.

| Board or connection | Recovery path |
| --- | --- |
| Arduino Due | Check `fff info --mc Due`. For either port use `fff flash due firmware.bin`. For Native recovery start `fff flash arduino-due-native firmware.bin --wait-for-bootloader 60`. ERASE removes the application. If necessary, hold ERASE briefly, release it and press RESET. A 1200-baud request can also erase flash. |
| Leonardo / Micro / Pro Micro | FFF requests Caterina at 1200 baud. If USB is absent, double-tap RESET. Use ISP if Caterina is missing. |
| Nano Every | `fff bootloader COM25` requests UPDI programming mode on the onboard SAMD11 bridge with a 1200-baud touch. USB identity and COM port stay the same. No target flash or fuse writes are performed. Use `fff reset COM25` to request application restart. Flash and erase enter programmer mode automatically. |
| STM32 | Use BOOT0 and RESET for the board's ROM transport, or use SWD/JTAG. Clear BOOT0 before normal startup. |
| Pico | FFF requests BOOTSEL over the Pico SDK reset interface or over USB serial for supported Klipper RP2040/RP2350 firmware. If the ROM bootloader does not appear, use BOOTSEL on the same USB port when prompted. Use Picoboot for verified erase. |
| AVR programmer | Use the full-controller profile and an exact programmer. See `fff guide programmers`. |

To enter a supported bootloader, replace `ID` with the detected device ID. Add `--yes` for the Due, since entry can erase flash.

```sh
fff bootloader --device ID
```

**Rename USB Device** opens the USB descriptor editor. Select a controller to inspect its manufacturer, product, serial and storage. Confirm to write the supported fields. When prompted, unplug the controller and reconnect it to the same USB port. In WSL, forward it again if needed. FFF verifies the descriptors automatically. Press **Esc** to verify later. On Klipper, a product change can change the Linux serial-by-id path used in printer.cfg. Use `fff rename <target> --show` to inspect a connection and `--verify --product <expected>` to check it again.

Use these operations while the printer is idle. MCU Info may reset the board or leave it in its bootloader. For a Due, select an already active SAM-BA endpoint. Add `--no-reset` to require an already active compatible ROM connection.

```sh
fff info BOARD
fff info BOARD --no-reset
```

## Erase

```sh
fff erase arduino-due-programming --dry-run --json
fff erase pico --yes
fff erase esp32 --port COM4 --mode full --yes --report erase.json
fff erase arduino-uno-r3 --port COM4 --allow-inactive-firmware --yes
```

| Mode | Effect |
| --- | --- |
| Application (usual default) | Clears the reviewed range and preserves flash bootloader regions where supported. ESP requires a reviewed layout for this mode. |
| Full | Clears flash bootloaders and stored settings. Factory ROM remains. ESP and Pico full erase require detected capacity. AVR full erase requires an external programmer or a supported onboard programming interface. Existing AVR fuses determine EEPROM handling. |
| Deactivation firmware (Uno R3) | Installs an idle image and verifies the application range. Requires separate consent. The image stays installed. |

Nano Every and Nucleo-F446RE default to **Full**: their separate SAMD11 UPDI and ST-LINK programmers remain available after the target controller is erased. Other profiles retain **Application** unless explicitly reviewed for a full-erase default. A separate USB-to-serial bridge alone does not qualify. Use `fff boards PROFILE` to see the default, `--mode` to override it, and `--dry-run` to review the range. Confirmation is still required.

- Isolate motors, heaters, and other loads. Verified flash contents alone cannot establish safe electrical behavior.
- Confirm real operations with `--yes` or **E** in the TUI. The report shows the verified range and end state.
- Due erase covers both banks and retains ROM SAM-BA. UF2 drive copy offers no verified erase.
- After an interruption, re-identify the target and retry explicitly. FFF leaves protection settings, fuses, option bytes, and eFuses untouched.

## Linux ports held by Klipper

- `--allow-klipper-takeover` or explicit TUI approval can reconnect the selected, recognized USB device when only Klipper holds its serial port.
- Use this while the printer is idle. The connection drops and Klipper may need a restart.
- FFF needs process visibility and permission to write the USB `authorized` attribute. Other processes keep their ports.

See `fff guide permissions`, `fff guide offsets`, and `fff guide monitor`.
