# Serial monitor

```sh
fff monitor COM4 --restore --line-ending cr-lf --timestamps --log session.log
```

- Put the port, device ID, board profile or alias after `monitor`. Use `--format 7E2` for seven data bits, even parity and two stop bits. The default is `8N1`.
- By default, FFF shows the current rate while trying common baud rates first, followed by less common rates, until it receives readable text. Use `--baud RATE` for a fixed rate, for silent or binary devices, or for rates outside the automatic scan.
- With `--restore`, FFF keeps the session open across a reset or unplug and reconnects when the device returns. It tries the last detected baud rate first. It uses the USB serial number when available, otherwise the same USB socket for an identified USB device or the same port path for a port without USB identity. Input typed while the connection is unavailable is discarded.
- Enter sends a line. Ctrl+C closes the CLI monitor. Logs append received data. Timestamps use Unix epoch milliseconds.
- Use `--timeout MS` for a bounded session. With `--nqa`, the monitor only receives and defaults to 30000 ms. It exits with code 124 if it never connected at a fixed or detected baud rate.
- DTR defaults to on so boards such as the Arduino Mega restart their sketch when the monitor opens or reconnects. Use `--no-dtr` if that reset is undesirable. RTS defaults to off. Opening or closing the port can still reset some boards.

| TUI key | Action |
| --- | --- |
| M | Open Monitor |
| Tab | Switch between the Monitor and Plotter on the same connection |
| Down | Open Monitor actions |
| B after Down, or Ctrl+B | Select Auto, a preset rate, or a custom baud rate |
| X after Down, or Ctrl+X | Switch between text and hex |
| L after Down, or Ctrl+L | Configure logging |
| F after Down, or Ctrl+F | Release the port and start Flash for the connected board |
| Esc | Close the menu or leave Monitor |

After Flash, FFF attempts to reconnect to the same serial device. It uses the USB serial number when available, otherwise the same USB socket. A changed or ambiguous identity requires reselection.

## Serial Plotter

Open the Monitor for a board and press **Tab**. The plotter already collects samples in the background, including while the Monitor shows hex. The horizontal axis counts samples. Up and Down select a channel, Enter shows or hides it, Space freezes or resumes the view, and C clears the chart. Up to 16 channels can be shown at once. Tab or Esc returns to the Monitor.

| Output | Channels |
| --- | --- |
| `temp:23.4 humidity:56`, `temp=23.4, humidity=56` | `temp`, `humidity` |
| `{"temp":23.4,"humidity":56,"state":"ready"}` | `temp`, `humidity` |
| CSV header `temp,humidity` followed by numeric rows | `temp`, `humidity` |
| `23.4,56`, `23,4;56` or `23.4 56` | `CH1`, `CH2` |

Numeric tables require three rows of the same shape. A prefix such as `>`, `[DATA]` or `telemetry:` identifies an explicit measurement and skips that confirmation. Ordinary log lines are skipped. Prefixes like `[INFO]` keep diagnostics separate from measurements when both contain numbers.

Press **P** to supply a regular expression for custom firmware output. For `ADC[2] => 1847 (3.21 V)`, use `ADC\[2\] => (?P<adc>\d+) \((?P<voltage>[\d.]+) V\)`. The pattern matches the complete trimmed line, and each named capture is a channel. Save an empty pattern to return to auto detection.
