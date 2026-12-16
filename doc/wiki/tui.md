# `fff`

```sh
fff
```

Open the interactive terminal interface on Windows, macOS, or Linux.

## Flags

| Flag | Value / type | Example | Description |
| --- | --- | --- | --- |
| `-h`, `--help` | — | `fff --help` | Show the command list. |
| `-V`, `--version` | — | `fff --version` | Print the installed version. |
| `--json` | — | `fff list --json` | Use JSON output with commands that support it. Supply a command to use this flag. |
| `--concise` | — | `fff list --concise` | Use brief plain text. Supply a command to use this flag. |
| `--no-questions-asked`, `--nqa`, `--force` | — | `fff detect --nqa` | Run a command unattended and accept supported confirmations. |
| `--offline` | — | `fff --offline` | Use embedded or local driver packages during device access repair. |

## Navigate the menus

Select **MCU Info** on a Due for USB status and recovery instructions without
resetting the board. Press **R** for an active read if supported.

**Flash Bootloader** installs bundled [FFF Bridge firmware](due.md) for
ATmega16U2-based Due, Uno R3 and Mega 2560 R3 boards. You can select a
running board with **Enter** to see how to prepare it. Selecting a board
leaves the firmware running. Follow the instructions for that connection
and check the target before installing. DFU updates the bridge application
only. Full loader installation requires a level-shifted wired ISP connection
and explicit confirmation with **Enter** on the final review screen.

Use the arrow keys to highlight an item and Enter to select it. Press **?** for help with the current step, Esc to go back and Ctrl+Q to quit.

## Search selection lists

- Press **/** or **Ctrl+F** to focus the **Search** bar above the list.
- Type part of a name, such as `RP2040`, `2560`, or `ATmega`. Results update as you type. Search ignores case, ranks closer matches first, and can match more than one word.
- Use Up and Down to highlight a result and Enter to select it. Tab moves focus out of the search field and keeps the filter. Esc clears the search.

Search is available for devices, board profiles, programmers, serial ports, files, CAN targets, and Katapult install profiles.

## Flash firmware

1. Select **Flash Firmware**. Choose the device or press **I** to identify it by reconnecting it. Use **B** for a supported USB bootloader that you will connect later.
2. Select a profile if prompted. Search by name, MCU or protocol. When **F5** appears, highlight the transport you want and press **F5** to read the controller. Check the exact model and bootloader layout.
3. Choose a firmware file. **Tab** lets you type a path. Press Tab again to complete it. For separate ESP binaries, use **+** on each BIN and **F** to review them together.
4. Review the device, write addresses, erase scope and verification. If a BIN needs an address, press **O** and enter the address from your build. Use **A** to change advanced settings. An upload via UF2 drive or Arduino DFU explicitly asks you to confirm flashing without readback.

The `Device:` line identifies the selected connection and processor. The review shows the protocol chosen for the upload. Press **?** for the selected board's bootloader instructions.

## Identify a controller from the profile list

**F5** works during Flash, Erase and Extract on supported connections. Use **I** in the device list to identify a physical connection by reconnecting it. Use **F5** in the profile list to query the chip on that connection. A serial or debug query can reset the board. The query does not write or erase flash.

For example, on a generic USB UART adapter, search for `esp`, highlight an ESP profile and press **F5**. The chip response determines which ESP profile to use. For an STM32 DFU bootloader, FFF shows the layouts matching its memory geometry and waits for your selection.

## Monitor serial data

The serial monitor shares its connection with the plotter. Press Tab in the monitor to switch views. See the [serial monitor guide](../../resources/help/monitor.md) for plotter controls and supported data formats.

[Back to the command overview](overview.md)
