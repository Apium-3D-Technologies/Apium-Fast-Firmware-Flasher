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

## `fff update`

When a stable update is available, FFF shows the installed and available versions.
Use the arrow keys or Y/N to select **Yes** or **No**, then press Enter.
**No** is the default. Esc also cancels. FFF downloads the package only after
confirmation and runs `fff version` from the new installation when it finishes.

- `fff update --check` only checks, even with `--nqa`.
- Without an interactive terminal, or with `--json` or `--concise`, FFF only checks by default.
- `fff update --nqa` (aliases `--no-questions-asked` and `--force`) accepts the update without prompting. JSON output stays a single document.

[Back to the command overview](overview.md)
