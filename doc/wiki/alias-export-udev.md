# `fff alias export-udev`

```sh
fff alias export-udev <name>
```

Print a Linux udev rule for a stable serial link under `/dev/serial/by-fff/`.

## Arguments

| Argument | Value / type | Example | Description |
| --- | --- | --- | --- |
| `<NAME>` | Existing hardware alias | `workbench` | Select an alias for a connected serial device with a unique USB serial number. |

## Flags

| Flag | Value / type | Example | Description |
| --- | --- | --- | --- |
| `--json` | — | `--json` | Write one JSON result to standard output. |
| `--concise` | — | `--concise` | Use brief plain text and hide the progress bar. |
| `--no-questions-asked`, `--nqa`, `--force` | — | `--nqa` | Run unattended and accept supported confirmations. |
| `--offline` | — | `--offline` | Use embedded or local driver packages during access repair. |
| `-h`, `--help` | — | `fff alias export-udev --help` | Print command help. |

## Examples

```sh
fff alias export-udev workbench
fff alias export-udev workbench > 99-fff-workbench.rules
```

## Notes

To apply the rule, place the output in `/etc/udev/rules.d/`, reload udev rules, and reconnect the device.

[Back to the command overview](overview.md)
