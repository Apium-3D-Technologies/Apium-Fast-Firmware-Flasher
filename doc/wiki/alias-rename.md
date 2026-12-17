# `fff alias rename`

```sh
fff alias rename <old> <new>
```

Change the name of a saved device alias.

## Arguments

| Argument | Value / type | Example | Description |
| --- | --- | --- | --- |
| `<OLD>` | Existing alias | `workbench` | Select the alias to rename. |
| `<NEW>` | New alias | `bench` | Use 1–48 lowercase letters, digits, hyphens, or underscores. Start with a letter or digit. |

## Flags

| Flag | Value / type | Example | Description |
| --- | --- | --- | --- |
| `--json[=pretty]`, `--json-pretty` | — | `--json=pretty` | Write one JSON result. Use `--json` for compact output. |
| `--concise`, `--c`, `--compact` | — | `--concise` | Use brief plain text and hide the progress bar. |
| `--nqa`, `--no-questions-asked`, `--force` | — | `--nqa` | Run unattended and accept supported confirmations. |
| `-h`, `--help` | — | `fff alias rename --help` | Print command help. |

## Examples

```sh
fff alias rename workbench bench
fff alias rename bench workshop --json
```

[Back to the command overview](overview.md)
