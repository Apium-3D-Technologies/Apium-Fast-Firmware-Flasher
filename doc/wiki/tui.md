# `fff`

```sh
fff
```

Open the interactive terminal interface on Windows, macOS, or Linux.

## Flags

| Flag | Value / type | Example | Description |
| --- | --- | --- | --- |
| `-h`, `--help` | — | `fff --help` | Show the command list. |
| `-V`, `--version` | — | `fff --version` | Print the installed version. |
| `--json` | — | `fff list --json` | Use JSON output with commands that support it. Supply a command to use this flag. |
| `--concise` | — | `fff list --concise` | Use brief plain text. Supply a command to use this flag. |
| `--no-questions-asked`, `--nqa`, `--force` | — | `fff detect --nqa` | Run a command unattended and accept supported confirmations. |
| `--offline` | — | `fff --offline` | Use embedded or local driver packages during device access repair. |

## Examples

```sh
fff
fff --offline
```

## Notes

Use the arrow keys to select a menu item and Enter to open it. For example, choose **Flash Firmware**, select the target and firmware file, then review the operation before starting it. Use Esc to go back and Ctrl+Q to quit.

The serial monitor shares its connection with the plotter. Press Tab in the monitor to switch views. See the [serial monitor guide](../../resources/help/monitor.md) for plotter controls and supported data formats.

[Back to the command overview](overview.md)
