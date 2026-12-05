# `fff alias`

```sh
fff alias list
```

Manage saved names that you can use to select a device in FFF.

## Arguments

| Argument | Value / type | Example | Description |
| --- | --- | --- | --- |
| `<COMMAND>` | Alias subcommand | `list` | Choose `list`, `set`, `rename`, `remove`, `export-udev`, or `help`. |

## Flags

| Flag | Value / type | Example | Description |
| --- | --- | --- | --- |
| `--json` | — | `--json` | Write one JSON result to standard output. |
| `--concise` | — | `--concise` | Use brief plain text and hide the progress bar. |
| `--no-questions-asked`, `--nqa`, `--force` | — | `--nqa` | Run unattended and accept supported confirmations. |
| `--offline` | — | `--offline` | Use embedded or local driver packages during access repair. |
| `-h`, `--help` | — | `fff alias --help` | Print command help. |

## Examples

```sh
fff alias list
fff alias set workbench --device DEVICE_ID
fff flash blink.uf2 --alias workbench
```

## Notes

See [`list`](alias-list.md), [`set`](alias-set.md), [`rename`](alias-rename.md), [`remove`](alias-remove.md), [`export-udev`](alias-export-udev.md), and [`help`](alias-help.md).

[Back to the command overview](overview.md)
