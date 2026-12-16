# `fff rename`

Open **Rename USB Device**, select a connection, and edit its USB manufacturer, product or serial number. Tab moves between editable fields. Enter shows the old and new values and where FFF will store them. Confirm to write. A saved USB descriptor travels with the hardware. The driver on each computer decides which label to display in its port list.

```sh
fff rename
fff rename usb:001:2 --show
fff rename usb:001:2 --manufacturer Apium --product "M220 Chamber Fan"
fff rename usb:001:2 --verify --product "M220 Chamber Fan" --json
```

Use the device ID from `fff list` on the current host. You can also select a unique board profile, device path or saved alias. For a product-only change, `fff rename <target> <name>` opens the same confirmation. The Klipper shorthand appends the MCU suffix, for example `fff rename arduino-due-native printer-main` yields `printer-main_sam3x8e`. With `--product`, supply the complete USB string.

| Option | Effect |
| --- | --- |
| `--show` | Read the currently reported strings, USB IDs, storage and field permissions. A missing string appears as unavailable. |
| `--manufacturer`, `--product`, `--serial` | Edit one or more strings together. Numeric vendor and product IDs stay fixed. |
| `--yes` | Apply reviewed values without the confirmation prompt. |
| `--verify` | Compare the specified fields with the device's current USB descriptors. Returns a nonzero exit code on mismatch. |
| `--json` | Return machine-readable results, including the reported strings and editable fields for `--show`. |

## Which connections support writing?

Support follows the interface actually connected. For example, a classic Nano or an ESP board can have different USB bridges across production runs. The installed sketch on a Nano with an FT232R can change independently of its USB name.

| Connection or board family | Editable fields and storage |
| --- | --- |
| FT232R and supported FT-X bridges | Manufacturer, product and enabled serial in validated EEPROM or MTP configuration. Available space is shared. A populated user area can restrict changes in length. |
| Unlocked CP2101, CP2102, CP2103 and CP2102N with a recognized configuration | Manufacturer, product and serial in the bridge configuration. FFF checks the part and matches stored descriptors to live USB values. |
| Arduino Uno / Mega 8U2 or 16U2 | Manufacturer and product in recognized Arduino USB-to-serial firmware. Enter DFU on the **USB interface chip** when prompted. FFF checks the installed bridge image before changing its descriptor pages. Serial comes from the chip. [Arduino DFU instructions](https://support.arduino.cc/hc/en-us/articles/4410804625682-Set-the-Atmega16U2-8U2-chip-on-UNO-Rev3-or-earlier-and-Mega-boards-to-DFU-mode) |
| Arduino Nano Every | Manufacturer and product in the recognized SAMD11 MuxTO bridge application. Enter MuxTO BL when prompted. The existing BOSSA backend requires a compatible MattairTech bossac. |
| Arduino Due Programming Port | Use `fff rename COM43 "Lab Due"` for the installed FFF Bridge. Use [fff info --mc Due --rename](due.md) with a recognized 16U2 application in DFU or via wired ISP. The stock serial port cannot enter bridge DFU on request. |
| Klipper over native USB on Arduino Due | Product in the installed SAM3X8E application. FFF enters SAM-BA through the Native USB port. |
| Klipper over native USB on RP2040, RP2350 or a catalogued STM32 with a matching ROM DFU map | Product in a recognized CDC descriptor table. FFF requests [Pico BOOTSEL](bootloader.md#pico-bootsel) automatically on supported RP2040 and RP2350 devices. If prompted, enter BOOTSEL or STM32 ROM DFU at the same port. Reinstalling application firmware can replace the name. |
| Other native applications, including AVR USB, SAMD, Nordic, ESP and Uno R4 | An unknown firmware layout is read-only. When using an external USB-to-serial adapter, inspect the adapter to determine support. |
| ROM bootloaders, dedicated programmers, debug probes, CAN and fixed, locked or unsupported USB bridges | Read-only or no USB descriptors exposed for the target. An external probe has its own identity. |

Raw USB configuration requires device access on the host. On Windows, FTDI can use its installed D2XX driver. Raw control transfers on other bridges can require WinUSB. Linux and WSL need USB device permissions. WSL also needs the USB device attached to the distribution.

On a Mega 2560 Rev3, open the editor while the board is running normally. After confirming the edit, briefly connect RESET and GND on the six-pin header next to the USB socket. The board's pushbutton resets the ATmega2560. In WSL the USB interface must reappear as `03eb:2fef` at the selected port. Keep the Windows `fff wsl-bridge` running or forward that DFU device with usbipd. [Arduino's illustrated DFU instructions](https://support.arduino.cc/hc/en-us/articles/4410804625682-Set-the-Atmega16U2-8U2-chip-on-UNO-Rev3-or-earlier-and-Mega-boards-to-DFU-mode)

## Reconnection and recovery

FFF saves the original configuration or application in `fff/rename-backups` under its configuration directory before programming. After readback, the rename menu checks the descriptors at the original USB port. If the reconnect prompt stays on screen, unplug the controller and plug it back into the same port. In WSL, make sure the reconnected controller is forwarded to the distribution again. The menu waits until it reads the expected manufacturer, product and serial, then shows the result automatically.

Press **Esc** while waiting to verify later. Press **V** on the result screen to retry, or run `fff rename <current-device-id> --verify` with the expected fields. The command-line rename waits up to 30 seconds before reporting pending verification. The verification itself is read-only and can also be run on a second computer.

A serial change can create a new COM assignment or invalidate an alias. Linux serial-by-id paths may also change with the manufacturer or product. Use `fff list` after reconnection to find the current path. For a name used only by the local FFF installation, use [FFF aliases](alias-set.md).

[Back to the command overview](overview.md)
