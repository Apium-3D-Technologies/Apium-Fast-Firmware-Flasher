# `fff alias remove`

```sh
fff alias remove <name>
```

Delete a saved device alias.

## Arguments

| Argument | Value / type | Example | Description |
| --- | --- | --- | --- |
| `<NAME>` | Existing alias | `workbench` | Select the alias to remove. |

## Flags

| Flag | Value / type | Example | Description |
| --- | --- | --- | --- |
| `--json[=pretty]`, `--json-pretty` | — | `--json=pretty` | Write one JSON result. Use `--json` for compact output. |
| `--concise`, `--c`, `--compact` | — | `--concise` | Use brief plain text and hide the progress bar. |
| `--nqa`, `--no-questions-asked`, `--force` | — | `--nqa` | Run unattended and accept supported confirmations. |
| `-h`, `--help` | — | `fff alias remove --help` | Print command help. |

## Examples

```sh
fff alias remove workbench
fff alias remove toolhead --json
```

[Back to the command overview](overview.md)
