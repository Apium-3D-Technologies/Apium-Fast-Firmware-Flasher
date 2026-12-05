# `fff rename`

```sh
fff rename <usb-board> <new-name>
```

Change the USB product name of an Arduino Due running supported Klipper firmware on its Native USB port.

## Arguments

| Argument | Value / type | Example | Description |
| --- | --- | --- | --- |
| `<USB_BOARD>` | Native USB profile, device ID, or alias | `arduino-due-native` | Select the connected Native USB target. |
| `<NEW_NAME>` | 1–118 ASCII letters, digits, underscores, or hyphens | `printer-main` | Set the USB product name. |

## Flags

| Flag | Value / type | Example | Description |
| --- | --- | --- | --- |
| `--yes` | — | `--yes` | Confirm the firmware update and device restart. |
| `--json` | — | `--json` | Write one JSON result to standard output. |
| `--concise` | — | `--concise` | Use brief plain text and hide the progress bar. |
| `--no-questions-asked`, `--nqa`, `--force` | — | `--nqa` | Run unattended and accept supported confirmations. |
| `--offline` | — | `--offline` | Use embedded or local driver packages during access repair. |
| `-h`, `--help` | — | `fff rename --help` | Print command help. |

## Examples

```sh
fff rename arduino-due-native printer-main
fff rename workshop-due printer-main --yes
```

## Notes

Use [`fff alias set`](alias-set.md) to create a local device name in FFF.

[Back to the command overview](overview.md)
