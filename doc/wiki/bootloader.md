# `fff bootloader`

```sh
fff bootloader <board>
```

Switch a connected board into its supported bootloader or onboard programming mode.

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
| `--yes` | — | `--yes` | Confirm entry on Arduino Due, where the operation can erase firmware. |
| `--allow-klipper-takeover` | — | `--allow-klipper-takeover` | Allow temporary release of the selected Linux USB port held by Klipper. |
| `--json` | — | `--json` | Write one JSON result to standard output. |
| `--concise` | — | `--concise` | Use brief plain text and hide the progress bar. |
| `--kill-process`, `--kp` | — | `--nqa --kp` | Terminate visible owners of the selected serial port and continue. |
| `--no-questions-asked`, `--nqa`, `--force` | — | `--nqa` | Run unattended and accept supported confirmations. |
| `--offline` | — | `--offline` | Use embedded or local driver packages during access repair. |
| `-h`, `--help` | — | `fff bootloader --help` | Print command help. |

## Examples

```sh
fff bootloader pico
fff bootloader --board pico --device usb:001:1.3.1.2 --json
fff bootloader COM25
fff bootloader arduino-due-programming --yes
```

## Pico BOOTSEL

FFF requests BOOTSEL automatically over the Pico SDK USB reset interface or, for supported native USB Klipper firmware on RP2040 and RP2350, over USB serial. Both the CLI and the TUI use the same entry logic for operations that need Picoboot.

If FFF asks for manual entry, hold **BOOTSEL** while reconnecting the board to the same USB port. When several Picos are connected, use the device ID from [`fff list`](list.md) to select the intended board before starting. If the JSON result's `entry` is `"ready"`, FFF found the bootloader already active.

## Other boards

On Arduino Nano Every, FFF requests UPDI mode on the SAMD11 bridge. The serial port stays the same.

> [!WARNING]
> Entering the bootloader on an Arduino Due can erase the installed firmware. To read it back, see [`fff extract`](extract.md).

[Back to the command overview](overview.md)
