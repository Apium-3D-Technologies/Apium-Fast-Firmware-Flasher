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
| `--json[=pretty]`, `--json-pretty` | — | `--json=pretty` | Write one JSON result. Use `--json` for compact output. |
| `--concise`, `--c`, `--compact` | — | `--concise` | Use brief plain text and hide the progress bar. |
| `--nqa`, `--no-questions-asked`, `--force` | — | `--nqa` | Run unattended and accept supported confirmations. |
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
