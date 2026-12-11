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

FFF can reset a running Arduino Due through the Programming Port or through Native USB when it detects Klipper on a SAM3X8E. For Native USB with Klipper, FFF uses SAM-BA to restart the installed firmware without erasing flash and waits for Klipper to reconnect. For other firmware on Native USB, use the Programming Port or the RESET button.

For supported native USB Klipper on RP2040/RP2350, FFF requests [BOOTSEL](bootloader.md#pico-bootsel) over USB serial and restarts the installed firmware through Picoboot. Firmware with a Pico SDK reset interface can restart the application directly. If the direct request stalls, FFF tries BOOTSEL on the same USB connection and restarts the installed firmware from there.

For `Pico SSR Control`, the BOOTSEL fallback uses a 1200-baud touch on the selected serial port.

Use `--kp` if another process owns the selected Pico serial port. This also applies when FFF sends the reset over the separate USB reset interface. In the TUI, confirm when FFF asks whether to terminate the process.

[Back to the command overview](overview.md)
