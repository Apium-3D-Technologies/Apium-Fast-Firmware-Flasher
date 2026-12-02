# Firmware offsets

Run `fff boards <id>` for the exact writable range and default address.

| Image or board | Address |
| --- | --- |
| Raw BIN | Uses the profile default or `--offset ADDRESS`. |
| STM32 | Internal flash commonly starts at `0x08000000`. BTT Octopus F446 starts the application at `0x08008000`. |
| Pico BIN | Picoboot defaults to `0x10000000`. |
| Arduino Due | Starts at `0x00080000`. Uploads erase both banks. |
| HEX, ELF, UF2 | Carry addresses. ELF uses physical load addresses. UF2 also carries a family ID. |
| ESP | Offsets are relative to SPI flash. Merged images starting at zero use `--offset 0x0`. For split images, pass one `--segment ADDRESS=FILE` per file using the addresses from your build. |

For ESP32-family builds, `fff flash esp32 build/flasher_args.json --dry-run`
previews the write and erase ranges from ESP-IDF's manifest. Keep the
manifest alongside its referenced files. Encryption and options requiring
bootloader header changes are rejected before writing.

Save settings in affected pages or sectors before flashing. Replace `IMAGE` and `PROFILE` to preview the image and erase ranges.

```sh
fff flash PROFILE IMAGE --dry-run
```
