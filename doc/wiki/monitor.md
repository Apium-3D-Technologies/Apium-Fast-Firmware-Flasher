# `fff monitor`

```sh
fff monitor --port <port>
```

Open a serial stream. FFF tries common baud rates first unless you set a fixed rate.

## Arguments

| Argument | Value / type | Example | Description |
| --- | --- | --- | --- |
| `[BOARD]` | Board profile, device ID, alias, or port | `arduino-uno-r3` | Select a target as an alternative to an explicit selector. |

## Flags

| Flag | Value / type | Example | Description |
| --- | --- | --- | --- |
| `--device` | Device ID | `--device DEVICE_ID` | Select the exact ID shown by `fff list` or `fff detect`. |
| `--port` | Port name or path | `--port COM4` | Select a serial endpoint. |
| `--alias` | Alias name | `--alias workbench` | Select a saved device alias. |
| `--board` | Board profile ID | `--board arduino-uno-r3` | Use a specific profile from `fff boards`. |
| `--baud` | Positive integer (baud) | `--baud 115200` | Use a fixed baud rate. |
| `--restore` | — | `--restore` | Reconnect when the device returns after a reset or unplug. |
| `--data-bits` | Integer, 5–8 | `--data-bits 7` | Set data bits. The default is 8. |
| `--stop-bits` | Integer, 1–2 | `--stop-bits 2` | Set stop bits. The default is 1. |
| `--parity` | `none`, `even`, or `odd` | `--parity even` | Set parity. The default is `none`. |
| `--line-ending` | `none`, `lf`, or `cr-lf` | `--line-ending lf` | Set the ending for sent lines. The default is `cr-lf`. |
| `--hex` | — | `--hex` | Display received bytes in hexadecimal. |
| `--timestamps` | — | `--timestamps` | Include timestamps in Unix epoch milliseconds. |
| `--dtr` | — | `--dtr` | Assert DTR on open, the default. This can reset some boards. |
| `--no-dtr` | — | `--no-dtr` | Open the port without asserting DTR. Conflicts with `--dtr`. |
| `--rts` | — | `--rts` | Assert RTS on open. The default is off. |
| `--allow-klipper-takeover` | — | `--allow-klipper-takeover` | Allow temporary release of the selected Linux USB port held by Klipper. |
| `--log` | Log file path | `--log session.log` | Append received data to a file. |
| `--timeout` | Positive integer (ms) | `--timeout 5000` | Limit the session. Exit 124 if the connection never opens at a fixed or detected baud rate. |
| `--json`, `--json-pretty` | — | — | Unsupported for a live serial stream. Use `--log` to capture data. |
| `--concise` | — | `--concise` | Use brief plain text and hide the progress bar. |
| `--kill-process`, `--kp` | — | `--nqa --kp` | Terminate visible owners of the selected serial port and continue. |
| `--no-questions-asked`, `--nqa`, `--force` | — | `--nqa` | Run receive-only. The session defaults to a 30000 ms timeout. |
| `--offline` | — | `--offline` | Use embedded or local driver packages during access repair. |
| `-h`, `--help` | — | `fff monitor --help` | Print command help. |

## Examples

```sh
fff monitor --port COM4
fff monitor arduino-uno-r3 --baud 115200 --restore
fff monitor --port COM4 --baud 115200 --timeout 5000 --log session.log --nqa
```

## Notes

Press Enter to send a line and Ctrl+C to close the monitor. Use a fixed rate for silent or binary devices. See the [serial monitor guide](../../resources/help/monitor.md).

[Back to the command overview](overview.md)
