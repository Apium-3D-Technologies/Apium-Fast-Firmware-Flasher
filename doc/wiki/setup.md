# `fff setup`

```sh
fff setup
```

Configure host drivers and device permissions. Use `--check` to preview the plan.

## Flags

| Flag | Value / type | Example | Description |
| --- | --- | --- | --- |
| `--check` | — | `--check` | Show the setup plan without configuring the host. Conflicts with `--yes`. |
| `--prepare-all` | — | `--prepare-all` | Prepare all available supported packages and permissions, including for disconnected boards. |
| `--yes` | — | `--yes` | Confirm the setup plan for a script. |
| `--allow-download` | — | `--allow-download` | Permit official driver downloads in unattended setup. Conflicts with `--offline`. |
| `--package` | ID=path (repeatable, Windows) | `--package ch340=C:/drivers/ch340.cab` | Supply a local driver package for validation. |
| `--user` | Account name (Linux) | `--user operator` | Provision this account when running setup as root. |
| `--json` | — | `--json` | Write one JSON result to standard output. |
| `--concise` | — | `--concise` | Use brief plain text and hide the progress bar. |
| `--no-questions-asked`, `--nqa`, `--force` | — | `--nqa` | Accept the setup plan and permit downloads unless `--offline` is set. |
| `--offline` | — | `--offline` | Use embedded or local driver packages during access repair. |
| `-h`, `--help` | — | `fff setup --help` | Print command help. |

## Examples

```sh
fff setup --check --offline
fff setup --yes --allow-download
```

## Notes

Driver or permission changes may require administrator approval. See the [device permissions guide](../../resources/help/permissions.md).

## Windows and WSL 2

The Windows build includes [`fff wsl-bridge`](wsl-bridge.md) for forwarding USB microcontrollers to WSL 2.

[Back to the command overview](overview.md)
