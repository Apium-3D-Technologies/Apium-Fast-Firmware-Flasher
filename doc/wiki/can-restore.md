# `fff can-restore`

```sh
fff can-restore <backup.bin>
```

Restore a saved boot region to the original board while it is connected locally in STM32 ROM DFU.

## Arguments

| Argument | Value / type | Example | Description |
| --- | --- | --- | --- |
| `<BACKUP>` | Boot-region backup BIN path | `backup.bin` | Keep the matching JSON manifest next to the file. |

## Flags

| Flag | Value / type | Example | Description |
| --- | --- | --- | --- |
| `--device` | Exact ROM DFU device ID | `--device DEVICE_ID` | Select the original board if several DFU devices are connected. |
| `--yes` | — | `--yes` | Confirm Klipper is stopped and approve overwriting the boot region. Required without interactive prompts. |
| `--json` | — | `--json` | Write one JSON result to standard output. |
| `--concise` | — | `--concise` | Use brief plain text and hide the progress bar. |
| `--no-questions-asked`, `--nqa`, `--force` | — | `--nqa` | Run unattended. Also pass `--yes` to approve the restore. |
| `--offline` | — | `--offline` | Use embedded or local driver packages during access repair. |
| `-h`, `--help` | — | `fff can-restore --help` | Print command help. |

## Examples

```sh
fff can-restore backup.bin
fff can-restore backup.bin --device DEVICE_ID --yes
```

## Notes

Stop Klipper and disconnect heaters and motors before restoring. FFF verifies the backup checksum and the original MCU identity. See the [Katapult guide](../../resources/help/katapult.md).

[Back to the command overview](overview.md)
