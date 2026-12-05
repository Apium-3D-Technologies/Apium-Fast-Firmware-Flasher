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
| `--json` | — | `--json` | Write one JSON result to standard output. |
| `--concise` | — | `--concise` | Use brief plain text and hide the progress bar. |
| `--no-questions-asked`, `--nqa`, `--force` | — | `--nqa` | Run unattended and accept supported confirmations. |
| `--offline` | — | `--offline` | Use embedded or local driver packages during access repair. |
| `-h`, `--help` | — | `fff alias remove --help` | Print command help. |

## Examples

```sh
fff alias remove workbench
fff alias remove toolhead --json
```

[Back to the command overview](overview.md)
