# `fff setup`

```sh
fff setup
```

Configure host drivers and device permissions. Use `--check` to preview the plan.

Setup uses installed, embedded or cached drivers by default, including on first launch.
To fetch missing official drivers on Windows or macOS, run `fff setup --allow-download`.
A setup check always stays local. Flashing and automatic access repair use only local packages.

## Flags

| Flag | Value / type | Example | Description |
| --- | --- | --- | --- |
| `--check` | — | `--check` | Show the setup plan without configuring the host. Conflicts with `--yes`. |
| `--prepare-all` | — | `--prepare-all` | Prepare all available supported packages and permissions, including for disconnected boards. |
| `--yes` | — | `--yes` | Confirm the setup plan for a script. |
| `--allow-download` | — | `--allow-download` | Allow setup to download missing official drivers on Windows and macOS. |
| `--package` | ID=path (repeatable, Windows) | `--package ch340=C:/drivers/ch340.cab` | Supply a local driver package for validation. |
| `--user` | Account name (Linux) | `--user operator` | Provision this account when running setup as root. |
| `--json[=pretty]`, `--json-pretty` | — | `--json=pretty` | Write one JSON result. Use `--json` for compact output. |
| `--concise`, `--c`, `--compact` | — | `--concise` | Use brief plain text and hide the progress bar. |
| `--nqa`, `--no-questions-asked`, `--force` | — | `--nqa` | Confirm the setup plan without prompting. Downloads still require `--allow-download`. |
| `-h`, `--help` | — | `fff setup --help` | Print command help. |

## Examples

```sh
fff setup --check
fff setup --yes --allow-download
```

## Notes

Driver or permission changes may require administrator approval. See the [device permissions guide](../../resources/help/permissions.md).

## Windows and WSL 2

The Windows build includes [`fff wsl-bridge`](wsl-bridge.md) for forwarding USB microcontrollers to WSL 2.

[Back to the command overview](overview.md)
