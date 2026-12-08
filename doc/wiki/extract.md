# `fff extract`

```sh
fff extract <board> <output>
```

Read firmware from a target that supports readback and save it to a new file.

## Arguments

| Argument | Value / type | Example | Description |
| --- | --- | --- | --- |
| `<BOARD>` | Board profile, device ID, alias, or port | `pico` | Select the device to read. |
| `<OUTPUT_PATH>` | New file path | `backup.fff` | Save a raw `.bin` or self-contained `.fff` backup in an existing directory. |

## Flags

| Flag | Value / type | Example | Description |
| --- | --- | --- | --- |
| `--manifest` | New JSON file path | `--manifest backup.json` | Also save the backup metadata separately. |
| `--device` | Device ID | `--device DEVICE_ID` | Select the exact ID shown by `fff list` or `fff detect`. |
| `--port` | Port name or path | `--port COM4` | Select a serial endpoint. |
| `--alias` | Alias name | `--alias workbench` | Select a saved device alias. |
| `--board` | Board profile ID | `--board pico` | Use a specific profile from `fff boards`. |
| `--protocol` | [Protocol](overview.md#protocol-values) | `--protocol picoboot` | Require a specific readback transport. |
| `--baud` | `auto` or positive integer (baud) | `--baud 115200` | Set the transfer speed. The default is `auto`. |
| `--programmer` | AVRDUDE programmer ID | `--programmer usbasp` | Read through an external AVR programmer. Requires `--port`. |
| `--probe` | VID:PID:SERIAL | `--probe 0d28:0204:ABC123` | Select a debug probe reported by `fff list`. |
| `--json` | — | `--json` | Write one JSON result to standard output. |
| `--concise` | — | `--concise` | Use brief plain text and hide the progress bar. |
| `--kill-process`, `--kp` | — | `--nqa --kp` | Terminate visible owners of the selected serial port and continue. |
| `--no-questions-asked`, `--nqa`, `--force` | — | `--nqa` | Run unattended and accept supported confirmations. |
| `--offline` | — | `--offline` | Use embedded or local driver packages during access repair. |
| `-h`, `--help` | — | `fff extract --help` | Print command help. |

## Examples

```sh
fff extract pico backup.fff
fff extract pico backup.bin --manifest backup.json
fff extract arduino-due-programming backup.bin --probe 0d28:0204:ABC123
```

## Notes

On Arduino Due, use an already active SAM-BA connection or a supported debug probe. Entering SAM-BA from normal Due USB can erase the firmware.

See the [firmware backup guide](../firmware-backups.md) for formats and restore examples.

[Back to the command overview](overview.md)
