# `fff alias set`

```sh
fff alias set <name> --device <id>
```

Save a name for a USB, serial, or CAN target.

## Arguments

| Argument | Value / type | Example | Description |
| --- | --- | --- | --- |
| `<NAME>` | Alias name | `workbench` | Use 1–48 lowercase letters, digits, hyphens, or underscores. Start with a letter or digit. |

## Flags

| Flag | Value / type | Example | Description |
| --- | --- | --- | --- |
| `--device` | Exact device ID (required) | `--device DEVICE_ID` | Select the ID from `fff list`, `fff detect`, or `fff list --can`. |
| `--host` | SSH host alias or user@hostname | `--host printer` | Scope a CAN alias to the specified Linux printer host. |
| `--json[=pretty]`, `--json-pretty` | — | `--json=pretty` | Write one JSON result. Use `--json` for compact output. |
| `--concise`, `--c`, `--compact` | — | `--concise` | Use brief plain text and hide the progress bar. |
| `--nqa`, `--no-questions-asked`, `--force` | — | `--nqa` | Run unattended and accept supported confirmations. |
| `-h`, `--help` | — | `fff alias set --help` | Print command help. |

## Examples

```sh
fff alias set workbench --device DEVICE_ID
fff alias set toolhead --device can:can0:112233aabbcc --host printer
```

[Back to the command overview](overview.md)
