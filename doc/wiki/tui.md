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

## Navigate the menus

Use the arrow keys to highlight an item and Enter to select it. Press Esc to go back and Ctrl+Q to quit.

## Search selection lists

- Press **/** or **Ctrl+F** to focus the **Search** bar above the list.
- Type part of a name, such as `RP2040`, `2560`, or `ATmega`. Results update as you type. Search ignores case, ranks closer matches first, and can match more than one word.
- Use Up and Down to highlight a result and Enter to select it. Tab moves focus out of the search field and keeps the filter. Esc clears the search.

Search is available for devices, board profiles, programmers, serial ports, files, CAN targets, and Katapult install profiles.

## Flash firmware

1. Select **Flash Firmware**, then choose the device and board profile as prompted.
2. Select a firmware file and review the operation before starting it.

The top of the panel shows `Board:` followed by the selected device ID. A dash appears while a physical device has yet to be selected or resolved.

## Monitor serial data

The serial monitor shares its connection with the plotter. Press Tab in the monitor to switch views. See the [serial monitor guide](../../resources/help/monitor.md) for plotter controls and supported data formats.

[Back to the command overview](overview.md)
