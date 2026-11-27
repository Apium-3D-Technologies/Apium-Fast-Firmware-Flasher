# Flash a Pico over USB

1. Select the exact board with `afk boards`. BOOTSEL identifies the controller family.
2. Connect in BOOTSEL, or let AFK enter it from compatible running firmware.
3. Use Picoboot for verified writes and erase. It needs USB access.

```sh
afk flash blink.uf2 --board pico
afk flash blink.bin --board pico-2-w --dry-run
afk erase --board pico --yes
afk bootloader --device DEVICE_ID --board pico
afk reset --device DEVICE_ID --board pico
```

| Path | What to expect |
| --- | --- |
| Picoboot (default) | BIN, HEX, Arm ELF, or UF2. BIN defaults to `0x10000000`. AFK preserves neighboring bytes and verifies touched sectors. |
| BOOTSEL drive | UF2 only. Choose **Allow unverified UF2** under **Advanced** or pass `--protocol uf2 --allow-unverified`. Touched sectors may lose neighboring data. |
| Erase | Application mode checks the profile range. `--mode full` requires measured or provisioned capacity. AFK reads back the erased range and leaves the MCU in BOOTSEL. |

- Automatic entry uses the Pico SDK reset interface. Nano RP2040 Connect can also use 1200-baud entry.
- For manual entry, use the board's BOOTSEL/REC button or jumper. Use `--wait-for-bootloader 30` with Flash if you need more time.
- Isolate connected loads before erase. A successful readback verifies flash contents. A restart request alone cannot establish application behavior.
- On Windows, bind WinUSB to the intended vendor interface. On Linux, check USB access. [USB permissions](../resources/help/permissions.md)

[Build a Blink image](test-firmware.md) · [Pico SDK reset interface](https://github.com/raspberrypi/pico-sdk/blob/master/src/common/pico_usb_reset_interface_headers/include/pico/usb_reset_interface.h)
