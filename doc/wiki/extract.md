# `fff extract`

```sh
fff extract <board> <output>
```

Read firmware from a target that supports readback and save it to a new file.

## Arguments

| Argument | Value / type | Example | Description |
| --- | --- | --- | --- |
| `<BOARD>` | Board profile, device ID, alias, or port | `pico` | Select the device to read. |
| `<OUTPUT_PATH>` | New file path | `backup.fff` | Save a raw `.bin` or self-contained `.fff` backup in an existing directory. |

## Flags

| Flag | Value / type | Example | Description |
| --- | --- | --- | --- |
| `--manifest` | New JSON file path | `--manifest backup.json` | Also save the backup metadata separately. |
| `--device` | Device ID | `--device DEVICE_ID` | Select the exact ID shown by `fff list` or `fff detect`. |
| `--port` | Port name or path | `--port COM4` | Select a serial endpoint. |
| `--alias` | Alias name | `--alias workbench` | Select a saved device alias. |
| `--board` | Board profile ID | `--board pico` | Use a specific profile from `fff boards`. |
| `--protocol` | [Protocol](overview.md#protocol-values) | `--protocol picoboot` | Require a specific readback transport. |
| `--baud` | `auto` or positive integer (baud) | `--baud 115200` | Set the transfer speed. The default is `auto`. |
| `--programmer` | AVRDUDE programmer ID | `--programmer usbasp` | Read through an external AVR programmer. Requires `--port`. |
| `--probe` | VID:PID:SERIAL | `--probe 0d28:0204:ABC123` | Select a debug probe reported by `fff list`. |
| `--dry-run` | — | `--dry-run` | Preview the extraction without opening the programming interface or writing a backup. |
| `--json` | — | `--json` | Write one JSON result to standard output. |
| `--concise` | — | `--concise` | Use brief plain text and hide the progress bar. |
| `--kill-process`, `--kp` | — | `--nqa --kp` | Terminate visible owners of the selected serial port and continue. |
| `--no-questions-asked`, `--nqa`, `--force` | — | `--nqa` | Run unattended and accept supported confirmations. |
| `--offline` | — | `--offline` | Use embedded or local driver packages during access repair. |
| `-h`, `--help` | — | `fff extract --help` | Print command help. |

## Backup and restore

Use `.fff` to keep the firmware and its metadata in one file. Use `.bin` for raw bytes and `--manifest` to save a separate JSON manifest. Choose new filenames in an existing directory.

```sh
fff extract pico backup.fff
fff flash backup.fff --dry-run
fff flash backup.fff

fff extract pico backup.bin --manifest backup.json
fff flash backup.bin --manifest backup.json
```

The manifest supplies the profile, MCU, absolute start address, and default transport. Use a device selector when several boards are connected. Explicit board and offset settings must agree with the manifest, and an external manifest supplied with a `.fff` file must match its embedded manifest. FFF checks the payload size and SHA-256 before opening the programming interface. The backup covers the range available through the selected board and transport.

## Readback

FFF requests [Pico BOOTSEL](bootloader.md#pico-bootsel) automatically for Picoboot readback when supported.

> [!WARNING]
> Entering SAM-BA from normal Arduino Due USB can erase the firmware. Use an already active SAM-BA connection or a supported debug probe for readback.

```sh
fff extract arduino-due-programming backup.bin --probe 0d28:0204:ABC123
```

## Backup file format

A version 1 `.fff` container starts with `FFF BACKUP\n`, followed by the decimal JSON byte length and LF, the UTF-8 JSON, another LF, and the raw payload. The separate JSON manifest has the same fields.

| Key | Meaning |
| --- | --- |
| `schema_version` | Format version, currently `1`. |
| `board` | Board profile ID from `fff boards`. |
| `mcu` | MCU ID. |
| `protocol` | Readback transport. |
| `offset` | Absolute start address as a JSON integer. |
| `bytes` | Payload length in bytes. |
| `sha256` | Lowercase hexadecimal SHA-256 of the raw payload. |

[Back to the command overview](overview.md)
