# Firmware backups

```sh
fff extract pico backup.fff
fff flash backup.fff --dry-run
fff flash backup.fff

fff extract pico backup.bin --manifest backup.json
fff flash backup.bin --manifest backup.json
```

By default, extraction to `.bin` produces the original raw bytes. Use `.fff` to store the metadata and firmware in one file. Use `--manifest` to write the same metadata to a separate JSON file alongside either output. Both extraction paths require new filenames.

On restore, the manifest supplies the board profile, MCU, absolute flash start address and default transport. Use `--device`, `--port`, `--alias` or `--probe` to identify the physical target when needed. An explicit `--protocol` can select another supported transport. An explicit board or offset must agree with the manifest. When flashing a `.fff` with `--manifest`, both manifests must agree. FFF checks the payload size and SHA-256 before opening hardware.

## Version 1 format

The header is `FFF BACKUP\n`, the decimal UTF-8 byte length of the JSON followed by LF, the UTF-8 JSON, and another LF. The exact raw firmware bytes follow immediately. The separate JSON file contains these same fields.

| Key | Meaning |
| --- | --- |
| `schema_version` | Format version, currently `1` |
| `board` | ID from `fff boards` |
| `mcu` | FFF controller ID |
| `protocol` | Readback transport |
| `offset` | Absolute start address as a JSON integer |
| `bytes` | Payload length in bytes |
| `sha256` | Lowercase hexadecimal SHA-256 of the raw payload |

The backup captures the range exposed by the selected board and transport. Normal flash protection and erase rules still apply. The SHA-256 checks the payload for corruption.
