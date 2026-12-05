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
| `--json` | — | `--json` | Write one JSON result to standard output. |
| `--concise` | — | `--concise` | Use brief plain text and hide the progress bar. |
| `--no-questions-asked`, `--nqa`, `--force` | — | `--nqa` | Run unattended and accept supported confirmations. |
| `--offline` | — | `--offline` | Use embedded or local driver packages during access repair. |
| `-h`, `--help` | — | `fff doctor --help` | Print command help. |

## Examples

```sh
fff doctor --json
fff doctor --device DEVICE_ID --active
```

[Back to the command overview](overview.md)
