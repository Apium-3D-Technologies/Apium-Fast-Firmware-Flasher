# `fff list`

```sh
fff list
```

Show connected firmware targets, their device IDs and ports or drives, and any access problems.

## Flags

| Flag | Value / type | Example | Description |
| --- | --- | --- | --- |
| `--can` | — | `--can` | Use Klipper CAN and Katapult targets. |
| `--host` | SSH host alias or user@hostname | `--host printer` | Connect to the Linux printer host using OpenSSH. |
| `--can-interface` | SocketCAN interface or USB adapter ID | `--can-interface can0` | Select an exact CAN interface or adapter. IDs appear in `fff list --can`. |
| `--can-bitrate` | Integer, 10000–1000000 bits/s | `--can-bitrate 1000000` | Set the actual bus bitrate for a directly attached USB-CAN adapter. |
| `--maintenance` | — | `--maintenance` | Confirm Klipper is stopped for direct desktop CAN maintenance. |
| `--json` | — | `--json` | Write one JSON result to standard output. |
| `--concise` | — | `--concise` | Use brief plain text and hide the progress bar. |
| `--no-questions-asked`, `--nqa`, `--force` | — | `--nqa` | Run unattended and accept supported confirmations. |
| `--offline` | — | `--offline` | Use embedded or local driver packages during access repair. |
| `-h`, `--help` | — | `fff list --help` | Print command help. |

## Examples

```sh
fff list --json
fff list --can
fff list --can --host printer
```

## Notes

Use the reported ID when several targets look alike. For CAN connection requirements, see the [Katapult guide](../../resources/help/katapult.md).

[Back to the command overview](overview.md)
