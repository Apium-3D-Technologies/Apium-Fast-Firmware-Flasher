# `fff boards`

```sh
fff boards
```

List profiles with their MCU and default upload protocol. Pass one profile ID to see its writable addresses, supported protocols and bootloader instructions. The actual connection can change the protocol, for example when using a debug probe.

## Arguments

| Argument | Value / type | Example | Description |
| --- | --- | --- | --- |
| `[ID]` | Board profile ID | `arduino-uno-r3` | Show this profile. Omit it to list all profiles. |

## Flags

| Flag | Value / type | Example | Description |
| --- | --- | --- | --- |
| `-s`, `--search` | One or more words | `--search "stm32 dfu"` | Find profiles by ID, name, MCU or supported protocol. All words must match. Matching ignores case. Omit the positional profile ID when searching. |
| `--json` | — | `--json` | Write one JSON result to standard output. |
| `--concise` | — | `--concise` | Use brief plain text and hide the progress bar. |
| `--no-questions-asked`, `--nqa`, `--force` | — | `--nqa` | Run unattended and accept supported confirmations. |
| `--offline` | — | `--offline` | Use embedded or local driver packages during access repair. |
| `-h`, `--help` | — | `fff boards --help` | Print command help. |

## Examples

```sh
fff boards --search rp2040
fff boards -s "stm32 dfu" --concise
fff boards arduino-uno-r3
fff boards pico --json
```

## Raspberry Pi Pico profiles

| MCU | No WiFi | WiFi |
| --- | --- | --- |
| RP2040 | Pico / Pico H (`pico`) | Pico W / Pico WH (`pico-w`) |
| RP2350 | Pico 2 with or without headers (`pico-2`) | Pico 2 W with or without headers (`pico-2-w`) |

[Back to the command overview](overview.md)
