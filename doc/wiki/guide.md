# `fff guide`

```sh
fff guide <topic>
```

Read a built-in reference without an internet connection.

## Arguments

| Argument | Value / type | Example | Description |
| --- | --- | --- | --- |
| `<TOPIC>` | Topic name | `recovery` | Choose `recovery`, `monitor`, `programmers`, `offsets`, `architectures`, `permissions`, or `katapult`. |

## Flags

| Flag | Value / type | Example | Description |
| --- | --- | --- | --- |
| `--json[=pretty]`, `--json-pretty` | — | `--json=pretty` | Write one JSON result. Use `--json` for compact output. |
| `--concise`, `--c`, `--compact` | — | `--concise` | Show a short summary of the topic. |
| `--nqa`, `--no-questions-asked`, `--force` | — | `--nqa` | Run unattended and accept supported confirmations. |
| `-h`, `--help` | — | `fff guide --help` | Print command help. |

## Examples

```sh
fff guide recovery
fff guide offsets --concise
fff guide katapult --json
```

[Back to the command overview](overview.md)
