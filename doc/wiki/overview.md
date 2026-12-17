# Fast Firmware Flasher command overview

```sh
fff
fff list
fff help flash
```

Run `fff` in a terminal to open the interactive interface, or choose a command below. FFF runs on Windows, macOS, and Linux. See the [installation instructions](../../README.md#quick-install).

Use `fff flash -h` for common options and `fff flash --help` for the full list and examples.

FFF uses local files for device operations. Only `fff update` and [`fff setup --allow-download`](setup.md) can download files.

## Get started

| Command | Use it to |
| --- | --- |
| [`fff`](tui.md) | Open the interactive terminal interface. |
| [`fff setup`](setup.md) | Configure drivers and device permissions. |
| [`fff help`](help.md) | Show command syntax and options. |
| [`fff version`](version.md) | Print the installed version. |
| [`fff update`](version.md#fff-update) | Check for a release and choose whether to install it. |
| [`fff guide`](guide.md) | Read a built-in reference topic. |
| [`fff wsl-bridge`](wsl-bridge.md) | Forward USB devices from Windows to WSL 2. |

## Find and inspect devices

| Command | Use it to |
| --- | --- |
| [`fff list`](list.md) | List connected targets and their IDs. |
| [`fff detect`](detect.md) | Identify a newly connected board or actively probe one target. |
| [`fff info`](info.md) | Read MCU information from a connected target. |
| [`fff boards`](boards.md) | List board profiles or show one profile's flash layout. |
| [`fff programmers`](programmers.md) | List AVRDUDE programmer IDs. |
| [`fff doctor`](doctor.md) | Diagnose USB, serial, probe, and programmer access. |

## Work with firmware and serial ports

| Command | Use it to |
| --- | --- |
| [`fff flash`](flash.md) | Upload firmware or restore a firmware backup. |
| [`fff erase`](erase.md) | Erase application flash or the full chip where supported. |
| [`fff extract`](extract.md) | Read firmware into a new backup file. |
| [`fff reset`](reset.md) | Reset a controller. |
| [`fff bootloader`](bootloader.md) | Enter bootloader or onboard programming mode. |
| [`fff info --mc Due`](due.md) | Identify Arduino Due USB connections and service the 16U2 bridge. |
| [`fff monitor`](monitor.md) | Receive and send serial data. |

When an operation needs a serial port on Windows, Linux, or macOS, FFF lists the visible processes holding that port by name and PID. In an interactive terminal or the TUI, confirm to terminate the listed processes and continue the same operation. Declining stops the operation.

Use the global `--kill-process` flag (alias `--kp`) to authorize termination without a prompt. With `--nqa` alone, FFF reports the occupied port and exits. For example, `fff reset COM4 --board arduino-uno-r3 --nqa --kp` authorizes termination for that reset. Passive discovery and dry runs leave port owners running.

## Manage device names

| Command | Use it to |
| --- | --- |
| [`fff alias`](alias.md) | Find the commands for managing saved device names. |
| [`fff alias list`](alias-list.md) | Show saved aliases. |
| [`fff alias set`](alias-set.md) | Save an alias for a device. |
| [`fff alias rename`](alias-rename.md) | Change a saved alias. |
| [`fff alias remove`](alias-remove.md) | Remove a saved alias. |
| [`fff alias export-udev`](alias-export-udev.md) | Generate a Linux serial symlink rule. |
| [`fff alias help`](alias-help.md) | Display help for alias commands. |
| [`fff rename`](rename.md) | Inspect and edit persistent USB manufacturer, product and serial strings on supported connections. |

## Maintain Klipper and Katapult

| Command | Use it to |
| --- | --- |
| [`fff list --can`](list.md) | Discover Klipper CAN and Katapult targets. |
| [`fff flash --can`](flash.md) | Update Klipper or install Katapult. |
| [`fff can-status`](can-status.md) | Check an existing remote job. |
| [`fff can-restore`](can-restore.md) | Restore the board's saved boot region in STM32 ROM DFU. |

## Command notation

Replace `<target>`, `<port>`, and similar placeholders with your own values. Square brackets in argument tables indicate optional arguments. Quote a file path that contains spaces.

Put the target directly after the command. Use a board profile, port, device ID or saved alias. For active detection, use a physical device selector such as `fff detect --active COM4`.

```sh
fff info COM4
fff flash workbench firmware.bin
fff erase pico --dry-run
fff monitor COM4 --format 8N1
fff reset workbench
```

A profile selects the board layout. Combine it with a physical selector when needed, as in `fff flash COM4 firmware.bin --board esp32`. If an alias has the same name as a profile, use `--alias NAME` to select the alias. Use only one physical selector per command. Run `fff help <command>` for explicit selectors and advanced options.

Where supported, use `--json` for compact JSON and `--json=pretty` for indented JSON with syntax highlighting in a color terminal. Redirected output stays valid JSON. Run `fff list --json=pretty` to inspect the device list. The [version](version.md), [serial monitor](monitor.md), and [WSL bridge](wsl-bridge.md) pages describe their output formats.

## Existing scripts

Older spellings still work. Use one spelling per setting.

| Preferred form | Compatible spelling |
| --- | --- |
| `--json=pretty` | `--json-pretty` |
| `--kill-process` | `--kp` |
| `list --verbose` | `--v` |
| `flash --show-device-path` | `--sdp` |
| `info --mc Due` | `--micro-controller Due` |
| `info --mc Due --update FILE` | `--restore FILE` |
| `--concise` | `--c` or `--compact` |
| `--nqa` | `--no-questions-asked` or `--force` |
| `flash --verify required` | `--require-verify` |
| `flash --verify optional` | `--allow-unverified` |
| `monitor --format 7E2` | `--data-bits 7 --parity even --stop-bits 2` |

## Protocol values

`--protocol` accepts `avr109`, `avr-programmer`, `swd`, `jtag`, `stk500v1`, `stk500v2`, `jtag2updi`, `stm32-dfu`, `arduino-dfu`, `stm32-uart`, `sam-ba`, `bossac`, `esp`, `uf2`, and `picoboot`. The available transports depend on the command, board, and connection.
