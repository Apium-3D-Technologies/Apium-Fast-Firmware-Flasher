# `fff doctor`

```sh
fff doctor
```

Diagnose USB devices, serial ports, debug probes, and the bundled programmer.

## Flags

| Flag | Value / type | Example | Description |
| --- | --- | --- | --- |
| `--device` | Device ID | `--device DEVICE_ID` | Limit diagnostics to this target. |
| `--active` | — | `--active` | Open the selected serial port. Requires `--device` and may reset the board. |
| `--json[=pretty]`, `--json-pretty` | — | `--json=pretty` | Write one JSON result. Use `--json` for compact output. |
| `--concise`, `--c`, `--compact` | — | `--concise` | Use brief plain text and hide the progress bar. |
| `--nqa`, `--no-questions-asked`, `--force` | — | `--nqa` | Run unattended and accept supported confirmations. |
| `-h`, `--help` | — | `fff doctor --help` | Print command help. |

## Examples

```sh
fff doctor --json
fff doctor --device DEVICE_ID --active
```

[Back to the command overview](overview.md)
