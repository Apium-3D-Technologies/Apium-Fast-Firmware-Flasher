# `fff version`

```sh
fff version
```

Print the installed FFF version.

## Flags

| Flag | Value / type | Example | Description |
| --- | --- | --- | --- |
| `--json`, `--json=pretty`, `--json-pretty` | — | `--json` | Print the same single plain-text line used for redirected output. |
| `--concise`, `--c`, `--compact` | — | `--concise` | Print the version as `fff <version>`. |
| `--nqa`, `--no-questions-asked`, `--force` | — | `--nqa` | Run unattended and accept supported confirmations. |
| `-h`, `--help` | — | `fff version --help` | Print command help. |

## Examples

```sh
fff version --concise
fff --version
fff -V
```

[Back to the command overview](overview.md)
