# Serial monitor

```sh
fff monitor --port COM4 --restore --line-ending cr-lf --timestamps --log session.log
```

- Select with `--port`, `--device`, or `--alias`. See `fff monitor --help` for framing and display options.
- By default, FFF shows the current rate while trying common baud rates first, followed by less common rates, until it receives readable text. Use `--baud RATE` for a fixed rate, for silent or binary devices, or for rates outside the automatic scan.
- With `--restore`, FFF keeps the session open across a reset or unplug and reconnects when the device returns. It tries the last detected baud rate first. It uses the USB serial number when available, otherwise the same USB socket for an identified USB device or the same port path for a port without USB identity. Input typed while the connection is unavailable is discarded.
- Enter sends a line. Ctrl+C closes the CLI monitor. Logs append received data. Timestamps use Unix epoch milliseconds.
- Use `--timeout MS` for a bounded session. With `--nqa` (also `--force`), the monitor only receives and defaults to 30000 ms. It exits with code 124 if it never connected at a fixed or detected baud rate.
- DTR defaults to on so boards such as the Arduino Mega restart their sketch when the monitor opens or reconnects. Use `--no-dtr` if that reset is undesirable. RTS defaults to off. Opening or closing the port can still reset some boards.

| TUI key | Action |
| --- | --- |
| M | Open Monitor |
| F2 | Select Auto (the current rate is shown), a preset rate, or Custom for a positive number |
| F3 / F4 | Text or hex / logging |
| F5 | Release the port and start Flash |
| Esc | Leave Monitor |

After Flash, FFF attempts to reconnect to the same serial device. It uses the USB serial number when available, otherwise the same USB socket. A changed or ambiguous identity requires reselection.
