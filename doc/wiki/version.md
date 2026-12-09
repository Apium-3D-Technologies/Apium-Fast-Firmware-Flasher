# `fff version`

```sh
fff version
```

Print the installed FFF version.

## Flags

| Flag | Value / type | Example | Description |
| --- | --- | --- | --- |
| `--json`, `--json-pretty` | — | `--json` | Print the same single plain-text line used for redirected output. |
| `--concise` | — | `--concise` | Print the version as `fff <version>`. |
| `--no-questions-asked`, `--nqa`, `--force` | — | `--nqa` | Run unattended and accept supported confirmations. |
| `--offline` | — | `--offline` | Use embedded or local driver packages during access repair. |
| `-h`, `--help` | — | `fff version --help` | Print command help. |

## Examples

```sh
fff version --concise
fff --version
fff -V
```

[Back to the command overview](overview.md)
