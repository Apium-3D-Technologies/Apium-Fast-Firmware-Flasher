# `fff erase`

```sh
fff erase <board>
```

Erase firmware on a connected controller. Preview the intended range with `--dry-run`.

## Arguments

| Argument | Value / type | Example | Description |
| --- | --- | --- | --- |
| `[BOARD]` | Board profile, device ID, alias, or port | `pico` | Select the target or leave selection to FFF. |

## Flags

| Flag | Value / type | Example | Description |
| --- | --- | --- | --- |
| `--device` | Device ID | `--device DEVICE_ID` | Select the exact ID shown by `fff list` or `fff detect`. |
| `--port` | Port name or path | `--port COM4` | Select a serial endpoint. |
| `--alias` | Alias name | `--alias workbench` | Select a saved device alias. |
| `--board` | Board profile ID | `--board pico` | Use a specific profile from `fff boards`. |
| `--protocol` | [Protocol](overview.md#protocol-values) | `--protocol esp` | Require a specific erase transport. |
| `--programmer` | AVRDUDE programmer ID | `--programmer usbasp` | Use with `--protocol avr-programmer`, a full-controller profile, and `--port`. |
| `--probe` | VID:PID:SERIAL | `--probe 0d28:0204:ABC123` | Select a debug probe reported by `fff list`. |
| `--mode` | `application` or `full` | `--mode full` | Override the board profile's erase mode. |
| `--yes` | — | `--yes` | Confirm the erase, including application-only erase. |
| `--allow-inactive-firmware` | — | `--allow-inactive-firmware` | Permit verified deactivation firmware in the application area on supported targets. |
| `--allow-klipper-takeover` | — | `--allow-klipper-takeover` | Allow temporary release of the selected Linux USB port held by Klipper. |
| `--dry-run` | — | `--dry-run` | Preview the erase without opening a programming connection. |
| `--report` | New JSON file path | `--report result.json` | Save the operation report. |
| `--baud` | `auto` or positive integer (baud) | `--baud 115200` | Set the transfer speed. The default is `auto`. |
| `--wait-for-bootloader` | Integer, 1–600 seconds | `--wait-for-bootloader 30` | Wait for the target to enter bootloader mode. |
| `--json` | — | `--json` | Write one JSON result to standard output. |
| `--concise` | — | `--concise` | Use brief plain text and hide the progress bar. |
| `--kill-process`, `--kp` | — | `--nqa --kp` | Terminate visible owners of the selected serial port and continue. |
| `--no-questions-asked`, `--nqa`, `--force` | — | `--nqa` | Run unattended and accept supported confirmations. |
| `--offline` | — | `--offline` | Use embedded or local driver packages during access repair. |
| `-h`, `--help` | — | `fff erase --help` | Print command help. |

## Examples

```sh
fff erase pico --dry-run
fff erase esp32 --mode full --yes
```

## Notes

FFF usually defaults to application erase. Reviewed profiles with independent programmers, such as Arduino Nano Every, can default to full erase. In scripts, confirm a write with `--yes` or an unattended flag.

Pico erase uses Picoboot. FFF requests [BOOTSEL](bootloader.md#pico-bootsel) automatically when supported.

[Back to the command overview](overview.md)
