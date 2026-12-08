# `fff list`

```sh
fff list
```

Show connected firmware targets in the Device ID, Device, and Endpoint columns.
On Linux, Endpoint shows stable `/dev/serial/by-id/…` links when available. `--verbose` adds a separate TTY path column for native serial paths such as `/dev/ttyACM0`.
Use `--verbose` to add Owner Process and Board profile. On Linux, macOS, and Windows, FFF checks existing serial handles without opening the port. Owner Process shows the name and PID of each visible process that holds the endpoint. If the check is incomplete and finds no owner, the column shows Unknown.

On Linux, access to process file descriptors depends on the invoking account. Run `sudo fff list --v` if you need to inspect owners that are visible only with elevated permissions.

In a color terminal, yellow marks a serial endpoint with a visible owner and green marks a complete check with no holder. White indicates an unknown status. Red marks an access issue. These results are a snapshot. A process holding a port open may share it with others.

The JSON result includes `port_usage` for each device. Each entry has a `port`, a `status` of `in_use`, `free`, or `unknown`, its visible `owners`, and a `complete` flag. The device-level `port_owners` list contains the same visible owners without duplicates.

## Flags

| Flag | Value / type | Example | Description |
| --- | --- | --- | --- |
| `--verbose`, `--v` | — | `--verbose` | Show owner processes, board profiles, and Linux TTY paths. |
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
fff list --verbose
fff list --json
fff list --can
fff list --can --host printer
```

## Notes

Use the reported ID when several targets look alike. For CAN connection requirements, see the [Katapult guide](../../resources/help/katapult.md).

[Back to the command overview](overview.md)
