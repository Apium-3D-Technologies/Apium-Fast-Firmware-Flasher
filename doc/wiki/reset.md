# `fff reset`

```sh
fff reset <board>
```

Reset a connected controller using the method supported by its board and connection.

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
| `--programmer` | AVRDUDE programmer ID | `--programmer usbasp` | Reset through a supported ISP programmer. Use `--board` and `--port` to select the profile and endpoint. |
| `--dry-run` | — | `--dry-run` | Preview the reset without opening the programming interface. |
| `--json` | — | `--json` | Write one JSON result to standard output. |
| `--concise` | — | `--concise` | Use brief plain text and hide the progress bar. |
| `--kill-process`, `--kp` | — | `--nqa --kp` | Terminate visible owners of the selected serial port and continue. |
| `--no-questions-asked`, `--nqa`, `--force` | — | `--nqa` | Run unattended and accept supported confirmations. |
| `--offline` | — | `--offline` | Use embedded or local driver packages during access repair. |
| `-h`, `--help` | — | `fff reset --help` | Print command help. |

## Examples

```sh
fff reset arduino-uno-r3
fff reset esp8266 --port COM4
fff reset --alias workbench
```

## Notes

Use the Programming Port to reset a running Arduino Due.

For supported native USB Klipper on RP2040/RP2350, FFF requests [BOOTSEL](bootloader.md#pico-bootsel) over USB serial and restarts the installed firmware through Picoboot. Firmware with a direct Pico SDK reset interface can restart the application over that interface.

[Back to the command overview](overview.md)
