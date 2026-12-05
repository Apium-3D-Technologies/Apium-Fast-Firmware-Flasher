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
| `--json` | — | `--json` | Write one JSON result to standard output. |
| `--concise` | — | `--concise` | Show a short summary of the topic. |
| `--no-questions-asked`, `--nqa`, `--force` | — | `--nqa` | Run unattended and accept supported confirmations. |
| `--offline` | — | `--offline` | Use embedded or local driver packages during access repair. |
| `-h`, `--help` | — | `fff guide --help` | Print command help. |

## Examples

```sh
fff guide recovery
fff guide offsets --concise
fff guide katapult --json
```

[Back to the command overview](overview.md)
