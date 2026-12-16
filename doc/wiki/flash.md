# `fff flash`

```sh
fff flash [board] <firmware>
```

With one recognized device, start with `fff flash firmware.bin --dry-run`. Check the board, addresses and erase ranges. Remove `--dry-run` to upload. A live upload can reset a device during identification.

If the connection does not identify a unique flash layout, run `fff boards --search <MCU>` and choose the exact profile. Use `fff flash pico blink.uf2 --dry-run` to preview a file offline. With multiple boards, add an exact ID or port from `fff list`.

## Automatic selection

FFF checks the current connection and firmware for each command. It does not remember a previously selected board. Use `--device`, `--port` or `--alias` to select a physical target. Use `--board` for the layout and `--protocol` to restrict the connection.

| Evidence | What FFF can use |
| --- | --- |
| ESP-IDF manifest or recognized ESP image header | The chip ID narrows serial identification to ESP. Separate `--segment` headers must agree. |
| UF2 family ID | Matching controllers and USB bootloaders. A shared RP2040 family ID cannot distinguish board models. |
| ELF machine type or Intel HEX addresses | Exclude incompatible programming protocols and memory ranges. |
| MCU signature or factory ID | Match the controller and compatible profiles. FFF asks for a layout if protected regions may differ. |
| STM32 DFU geometry | Narrow the list of compatible layouts. Confirm the board even if only one catalog entry remains. |

With no device selector, `fff flash build/flasher_args.json --dry-run` can preview a unique profile offline. The JSON plan reports `identity_source` as `firmware`. The preview does not confirm the connected chip or its flash capacity.

Live identification can interrupt a running application. On an unknown serial port FFF can try ESP and STK500 handshakes. An addressed HEX image can narrow the serial path to STM32 UART. Use `--protocol` to allow only one handshake. A confirmed ATmega328P with an unknown STK500v1 board uses the conservative 30 KiB upload window. RP2040 and RP2350 in BOOTSEL use conservative 2 MiB and 4 MiB upload profiles respectively when identified over PICOBOOT. These fallback profiles do not select a standalone erase or backup range.

## Arguments

| Argument | Value / type | Example | Description |
| --- | --- | --- | --- |
| `[BOARD]` | Board profile, device ID, alias, or port | `pico` | In the two-argument form, select the target before the firmware path. |
| `<FIRMWARE>` | Local file path | `blink.uf2` | Use a supported BIN, HEX, ELF, UF2, FFF backup, or ESP-IDF flasher_args.json. Omit the positional arguments with `--segment`. |

## Flags

| Flag | Value / type | Example | Description |
| --- | --- | --- | --- |
| `--device` | Device ID | `--device DEVICE_ID` | Select the exact ID shown by `fff list` or `fff detect`. |
| `--port` | Port name, path, or programmer USB endpoint | `--port COM4` | Select an endpoint. External AVR programmers also accept `usb` or `usb:SERIAL`. |
| `--alias` | Alias name | `--alias workbench` | Select a saved device alias. |
| `--board` | Board profile ID | `--board pico` | Use a specific profile from `fff boards`. |
| `--protocol` | [Protocol](overview.md#protocol-values) | `--protocol picoboot` | Require a specific programming transport. |
| `--programmer` | AVRDUDE programmer ID | `--programmer usbasp` | Use with `--protocol avr-programmer`, a full-controller profile, and `--port`. |
| `--probe` | VID:PID:SERIAL | `--probe 0d28:0204:ABC123` | Select a debug probe reported by `fff list`. |
| `--dry-run` | — | `--dry-run` | Validate the image and preview the write and erase ranges without opening the programming connection. |
| `--report` | New JSON file path | `--report result.json` | Save the operation report. |
| `--baud` | `auto` or positive integer (baud) | `--baud 115200` | Set the transfer speed. The default is `auto`. |
| `--offset` | 32-bit decimal or hex address | `--offset 0x08008000` | Set the absolute address for a raw BIN. Conflicts with `--segment`. |
| `--segment` | 32-bit decimal or hex address=file (repeatable) | `--segment 0x1000=boot.bin` | Supply separate ESP image files. Use `--board`. |
| `--manifest` | Backup JSON file path | `--manifest backup.json` | Load a raw backup's board, MCU, address, and checksum. |
| `--erase` | `page` or `chip` | `--erase chip` | Erase touched pages or sectors, or request full-chip erase. |
| `--yes` | — | `--yes` | Confirm full-chip erase or a Katapult bootloader installation. |
| `--allow-unverified` | — | `--allow-unverified` | Allow a transport without immediate readback, such as a UF2 drive or Arduino DFU. Interactive uploads can ask for confirmation. Previews need no confirmation. |
| `--require-verify` | — | `--require-verify` | Require device verification. Conflicts with `--allow-unverified`. |
| `--allow-klipper-takeover` | — | `--allow-klipper-takeover` | Allow temporary release of the selected Linux USB port held by Klipper. |
| `--kill-process`, `--kp` | — | `--nqa --kp` | Terminate visible owners of the selected serial port and continue. Required for unattended process termination. |
| `--wait-for-bootloader` | Integer, 1–600 seconds | `--wait-for-bootloader 30` | Wait for the target to enter bootloader mode. |
| `--can` | — | `--can` | Use Klipper CAN and Katapult targets. |
| `--host` | SSH host alias or user@hostname | `--host printer` | Connect to the Linux printer host using OpenSSH. |
| `--can-interface` | SocketCAN interface or USB adapter ID | `--can-interface can0` | Select an exact CAN interface or adapter. IDs appear in `fff list --can`. |
| `--can-bitrate` | Integer, 10000–1000000 bits/s | `--can-bitrate 1000000` | Set the actual bus bitrate for a directly attached USB-CAN adapter. |
| `--maintenance` | — | `--maintenance` | Confirm Klipper is stopped for direct desktop CAN maintenance. |
| `--can-uuid` | 12 hexadecimal digits | `--can-uuid 112233aabbcc` | Select an exact Klipper CAN UUID. |
| `--allow-klipper-stop` | — | `--allow-klipper-stop` | Allow stopping the owning Klipper service after FFF verifies that the printer is idle. |
| `--install-katapult` | Bootloader image path | `--install-katapult katapult.bin` | Install Katapult via STM32 ROM DFU before writing Klipper. Use `--device` if several DFU targets are present. |
| `--katapult-config` | Build .config path | `--katapult-config .config` | Supply the configuration for `--install-katapult`. |
| `--allow-unconfirmed-build` | — | `--allow-unconfirmed-build` | Permit Katapult installation without build configuration. Requires `--install-katapult` and `--yes`. |
| `--json` | — | `--json` | Write one JSON result to standard output. |
| `--concise` | — | `--concise` | Use brief plain text and hide the progress bar. |
| `--no-questions-asked`, `--nqa`, `--force` | — | `--nqa` | Run unattended. Allows unverified uploads unless `--require-verify` is set. |
| `--offline` | — | `--offline` | Use embedded or local driver packages during access repair. |
| `-h`, `--help` | — | `fff flash --help` | Print command help. |

## Examples

```sh
fff flash pico blink.uf2 --dry-run
fff flash arduino-uno-r3 sketch.hex --port COM4
fff flash blink.uf2 --board pico --require-verify
fff flash --board esp32 --segment 0x1000=boot.bin --segment 0x10000=app.bin
fff flash backup.fff
fff flash backup.bin --manifest backup.json
fff flash klipper.bin --can --host printer
```

## Notes

The terminal preview groups adjacent erase sectors. JSON retains each individual sector. Use `--require-verify` to reject any upload without readback, including in previews.

Use [`fff flash due firmware.bin`](due.md) for either Arduino Due USB port. If both are connected, choose the port or supply `--port`. SAM-BA uploads erase both banks. A request for `--erase page` is rejected. External AVR programmers require a full-controller profile and confirmation of chip erase.

A firmware-only invocation can use `--board`, a detected device with a known profile, or the metadata in a `.fff` backup. Explicit board and offset settings must agree with backup metadata. For a Katapult dry run, specify the profile with `--board`.

FFF requests [Pico BOOTSEL](bootloader.md#pico-bootsel) automatically when supported. Use `--require-verify` to prevent Pico uploads from falling back to a BOOTSEL drive.

See [firmware backup and restore](extract.md#backup-and-restore), the [offsets guide](../../resources/help/offsets.md), and the [Katapult guide](../../resources/help/katapult.md).

[Back to the command overview](overview.md)
