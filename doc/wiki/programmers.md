# `fff programmers`

```sh
fff programmers
```

List the AVRDUDE programmer IDs available in the installed FFF bundle.

## Flags

| Flag | Value / type | Example | Description |
| --- | --- | --- | --- |
| `--json[=pretty]`, `--json-pretty` | — | `--json=pretty` | Write one JSON result. Use `--json` for compact output. |
| `--concise`, `--c`, `--compact` | — | `--concise` | Use brief plain text and hide the progress bar. |
| `--nqa`, `--no-questions-asked`, `--force` | — | `--nqa` | Run unattended and accept supported confirmations. |
| `-h`, `--help` | — | `fff programmers --help` | Print command help. |

## Examples

```sh
fff programmers --concise
fff programmers --json
```

## Notes

Use an ID with `--programmer` on a supported AVR command. See the [AVR programmer guide](../../resources/help/programmers.md) for board and port selection.

[Back to the command overview](overview.md)
