# `fff boards`

```sh
fff boards
```

List board profiles. Pass one profile ID to see its flash layout, programming transport, and bootloader instructions.

## Arguments

| Argument | Value / type | Example | Description |
| --- | --- | --- | --- |
| `[ID]` | Board profile ID | `arduino-uno-r3` | Show this profile. Omit it to list all profiles. |

## Flags

| Flag | Value / type | Example | Description |
| --- | --- | --- | --- |
| `--json` | — | `--json` | Write one JSON result to standard output. |
| `--concise` | — | `--concise` | Use brief plain text and hide the progress bar. |
| `--no-questions-asked`, `--nqa`, `--force` | — | `--nqa` | Run unattended and accept supported confirmations. |
| `--offline` | — | `--offline` | Use embedded or local driver packages during access repair. |
| `-h`, `--help` | — | `fff boards --help` | Print command help. |

## Examples

```sh
fff boards arduino-uno-r3
fff boards pico --json
```

[Back to the command overview](overview.md)
