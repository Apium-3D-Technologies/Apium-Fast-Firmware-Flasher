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
fff bootloader COM25
fff bootloader arduino-due-programming --yes
```

## Notes

On Arduino Nano Every, FFF requests UPDI mode on the SAMD11 bridge. The serial port stays the same.

[Back to the command overview](overview.md)
