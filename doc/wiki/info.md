# `fff info`

```sh
fff info <board>
```

Read MCU information from a connected target.

## Arduino Due USB and bridge

Use `fff info --mc Due` (also `--micro-controller Due`) to inspect the
USB connections without opening a serial port. Add `--port COM34` to
show just one. For an active chip read use `fff info due --port COM34`.
See [Arduino Due](due.md) for the wiring and recovery requirements.

| Additional flag | Purpose |
| --- | --- |
| `--status` | Show passive USB status, the default. |
| `--check FILE` | Check an application offline. Optionally add `--bootloader FILE`. |
| `--isp-test --port PORT` | Test the RAM helper on Native SAM-BA without driving pins. |
| `--dfu --port PORT` | Ask a provisioned FFF Due Bridge to enter DFU. |
| `--backup` | Read and save the ATmega16U2 flash visible to the selected transport. |
| `--flash-bootloader` | Install the bundled bridge. Wired ISP also installs FFF Loader. |
| `--update FILE` or `--restore FILE` | Verify and install a supported image. Only wired ISP accepts a separate `--bootloader FILE` for writing. |
| `--rename PRODUCT` | Edit the product of a recognized stock image. Use `fff rename` for a running FFF Bridge. |
| `--bridge-license` | Print the bundled LUFA license. |

For backup, installation, update and stock rename, select an active DFU
endpoint with `--device ID` or a level-shifted ISP connection with
`--wired --port PORT`. The latter requires a Native SAM-BA endpoint.
Only pass `--yes` after checking the physical target.

## Arguments

| Argument | Value / type | Example | Description |
| --- | --- | --- | --- |
| `[BOARD]` | Board profile, device ID, alias, or native path | `pico` | Select a target by exact ID or unique path suffix. Matching ignores case when unique. |

## Flags

| Flag | Value / type | Example | Description |
| --- | --- | --- | --- |
| `--auto` | — | `--auto` | Allow a clear close match, or select the only readable device. |
| `--device` | Device ID | `--device DEVICE_ID` | Select the exact ID shown by `fff list` or `fff detect`. |
| `--port` | Port name or path | `--port COM4` | Select a serial endpoint. |
| `--alias` | Alias name | `--alias workbench` | Select a saved device alias. |
| `--board` | Board profile ID | `--board pico` | Use a specific profile from `fff boards`. |
| `--probe` | VID:PID:SERIAL | `--probe 0d28:0204:ABC123` | Select a debug probe reported by `fff list`. |
| `--protocol` | [Protocol](overview.md#protocol-values) | `--protocol picoboot` | Override the programming transport. |
| `--programmer` | AVRDUDE programmer ID | `--programmer usbasp` | Use an external AVR programmer. Requires `--board` and `--port`. |
| `--dry-run` | — | `--dry-run` | Preview the selected operation without opening the programming interface. |
| `--no-reset` | — | `--no-reset` | Skip resets and temporary probes. Connect in Pico BOOTSEL or STM32 DFU first. |
| `--allow-reset` | — | `--allow-reset` | Explicit spelling for the default reset behavior. Conflicts with `--no-reset`. |
| `--json` | — | `--json` | Write one JSON result to standard output. |
| `--concise` | — | `--concise` | Use brief plain text and hide the progress bar. |
| `--kill-process`, `--kp` | — | `--nqa --kp` | Terminate visible owners of the selected serial port and continue. |
| `--no-questions-asked`, `--nqa`, `--force` | — | `--nqa` | Run unattended and accept supported confirmations. |
| `--offline` | — | `--offline` | Use embedded or local driver packages during access repair. |
| `-h`, `--help` | — | `fff info --help` | Print command help. |

## Examples

```sh
fff info pico
fff info pico --no-reset
fff info COM4 --board esp8266
fff info --auto --no-reset
```

## Notes

FFF may reset the board or leave it in the bootloader. It requests [Pico BOOTSEL](bootloader.md#pico-bootsel) automatically when supported and resets are allowed. Use `--board` or `--protocol` if a generic adapter leaves the controller unidentified.

On Windows, Linux, and macOS, MCU Info shows the names and PIDs of visible serial port owners and asks whether to terminate them and continue. Use `--kp` to authorize termination in advance. With `--nqa` alone, an occupied port stops the read. JSON errors include the owners under `error.details.port_owners`.

Use `--probe` with `--board` and, if overriding the transport, with SWD or JTAG. With an explicit AVR programmer protocol, use `--programmer` and `--protocol avr-programmer` together.

[Back to the command overview](overview.md)
