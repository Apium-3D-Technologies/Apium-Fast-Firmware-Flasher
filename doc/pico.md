# Flash a Pico over USB

1. Select the exact board with `fff boards`. BOOTSEL identifies the controller family.
2. Connect the running Pico and run `fff flash pico blink.uf2`. FFF tries the USB reset before asking you to enter BOOTSEL by hand.
3. Use Picoboot for verified writes and erase. It needs USB access.

```sh
fff flash pico blink.uf2
fff flash pico blink.uf2 --require-verify
fff flash pico-2-w blink.bin --dry-run
fff erase pico --yes
fff bootloader pico --device DEVICE_ID
fff reset pico --device DEVICE_ID
```

| Path | What to expect |
| --- | --- |
| Picoboot (default) | BIN, HEX, Arm ELF, or UF2. BIN defaults to `0x10000000`. FFF preserves neighboring bytes and verifies touched sectors. |
| BOOTSEL drive | UF2 with no device readback. FFF can use this path automatically for a compatible UF2 when Picoboot is unavailable. If selecting the drive explicitly, pass `--protocol uf2 --allow-unverified`. Use `--require-verify` to require device readback and disable this fallback. |
| Erase | Application mode checks the profile range. `--mode full` requires measured or provisioned capacity. FFF reads back the erased range and leaves the MCU in BOOTSEL. |

- Automatic entry uses the Pico SDK reset interface. Nano RP2040 Connect can also use 1200-baud entry.
- If automatic entry is unavailable or the bootloader does not appear within ten seconds, hold BOOTSEL/REC while reconnecting the board, or use its BOOT jumper. Flash waits 30 seconds for manual entry by default. Use `--wait-for-bootloader` to change the wait.
- Isolate connected loads before erase. A successful readback verifies flash contents. A restart request alone cannot establish application behavior.
- On Windows, bind WinUSB to the intended vendor interface. On Linux, check USB access. [USB permissions](../resources/help/permissions.md)

[Build a Blink image](test-firmware.md) · [Pico SDK reset interface](https://github.com/raspberrypi/pico-sdk/blob/master/src/common/pico_usb_reset_interface_headers/include/pico/usb_reset_interface.h)
