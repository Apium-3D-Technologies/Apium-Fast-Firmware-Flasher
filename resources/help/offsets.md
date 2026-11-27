# Firmware offsets

Run `afk boards <id>` for the exact writable range and default address.

| Image or board | Address |
| --- | --- |
| Raw BIN | Uses the profile default or `--offset ADDRESS`. |
| STM32 | Internal flash commonly starts at `0x08000000`. BTT Octopus F446 starts the application at `0x08008000`. |
| Pico BIN | Picoboot defaults to `0x10000000`. |
| Arduino Due | Starts at `0x00080000`. Uploads erase both banks. |
| HEX, ELF, UF2 | Carry addresses. ELF uses physical load addresses. UF2 also carries a family ID. |
| ESP | Offsets are relative to SPI flash. Merged images starting at zero use `--offset 0x0`. For split images, pass one `--segment ADDRESS=FILE` per file using the addresses from your build. |

Save settings in affected pages or sectors before flashing. Replace `IMAGE` and `PROFILE` to preview the image and erase ranges.

```sh
afk flash IMAGE --board PROFILE --dry-run
```
