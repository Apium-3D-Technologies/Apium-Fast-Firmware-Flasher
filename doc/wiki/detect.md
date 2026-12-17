# `fff detect`

```sh
fff detect
fff detect --active <target>
```

Start the command, then plug in or reconnect a board. FFF reports the newly connected target and exits.

## Flags

| Flag | Value / type | Example | Description |
| --- | --- | --- | --- |
| `--raw-output` | — | `--raw-output` | Print only the port, drive path, or device ID. Conflicts with `--active`, `--json`, and `--json=pretty`. |
| `--timeout` | Nonnegative integer (ms) | `--timeout 10000` | Limit passive detection time. Zero expires immediately. Exit code 124 indicates a timeout. |
| `--identify` | — | `--identify` | Explicitly select passive detection, the default. Conflicts with `--active`. |
| `--active` | — | `--active` | Probe a target immediately. Supply a port, device ID or alias as the target or use an explicit selector. |
| `--device` | Device ID | `--device DEVICE_ID` | Select the exact ID shown by `fff list` or `fff detect`. |
| `--port` | Port name or path | `--port COM4` | Select a serial endpoint. |
| `--alias` | Alias name | `--alias workbench` | Select a saved device alias. |
| `--board` | Board profile ID | `--board pico` | Use a specific profile from `fff boards`. |
| `--protocol` | [Protocol](overview.md#protocol-values) | `--protocol stk500v1` | Set the programming transport for active detection. |
| `--allow-reset` | — | `--allow-reset` | Permit interruptions or resets while opening the programming connection. Requires `--active`. |
| `--programmer` | AVRDUDE programmer ID | `--programmer usbasp` | Read the AVR signature. Requires `--active` and an explicit `--port`. |
| `--json[=pretty]`, `--json-pretty` | — | `--json=pretty` | Write one JSON result. Use `--json` for compact output. |
| `--concise`, `--c`, `--compact` | — | `--concise` | Use brief plain text and hide the progress bar. |
| `--kill-process`, `--kp` | — | `--nqa --kp` | Terminate visible serial port owners during active detection. |
| `--nqa`, `--no-questions-asked`, `--force` | — | `--nqa` | Default passive detection to 30000 ms and allow resets in active detection. |
| `-h`, `--help` | — | `fff detect --help` | Print command help. |

## Examples

```sh
fff detect --raw-output --timeout 10000
fff detect --active COM4 --board arduino-uno-r3 --allow-reset
```

## Notes

Press Ctrl+C to stop waiting. For an immediate snapshot, use [`fff list`](list.md). Use one device selector for active detection. `--board` and `--protocol` also require `--active`.

[Back to the command overview](overview.md)
