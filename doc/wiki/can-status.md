# `fff can-status`

```sh
fff can-status <id> --host <host>
```

Read the progress or result of an existing remote Katapult job.

## Arguments

| Argument | Value / type | Example | Description |
| --- | --- | --- | --- |
| `<ID>` | Remote job ID | `can-JOBID` | Use the job ID printed by FFF if the SSH connection drops. |

## Flags

| Flag | Value / type | Example | Description |
| --- | --- | --- | --- |
| `--host` | SSH host alias or user@hostname (required) | `--host printer` | Query the Linux printer host where the job started. |
| `--json` | — | `--json` | Write one JSON result to standard output. |
| `--concise` | — | `--concise` | Use brief plain text and hide the progress bar. |
| `--no-questions-asked`, `--nqa`, `--force` | — | `--nqa` | Run unattended and accept supported confirmations. |
| `--offline` | — | `--offline` | Use embedded or local driver packages during access repair. |
| `-h`, `--help` | — | `fff can-status --help` | Print command help. |

## Examples

```sh
fff can-status can-JOBID --host printer
fff can-status can-JOBID --host printer --json
```

## Notes

Use the same SSH target as the original flash. See the [Katapult guide](../../resources/help/katapult.md) for remote setup.

[Back to the command overview](overview.md)
