# Serial monitor

```sh
afk monitor --port COM4 --baud 115200 --line-ending cr-lf --timestamps --log session.log
```

- Select with `--port`, `--device`, or `--alias`. See `afk monitor --help` for framing and display options.
- Enter sends a line. Ctrl+C closes the CLI monitor. Logs append received data. Timestamps use Unix epoch milliseconds.
- DTR and RTS default to off. Opening or closing the port can still reset some boards.

| TUI key | Action |
| --- | --- |
| M | Open Monitor |
| F2 / F3 / F4 | Baud / text or hex / logging |
| F5 | Release the port and start Flash |
| Esc | Leave Monitor |

After Flash, AFK attempts to reconnect to the same USB attachment. A changed or ambiguous identity requires reselection.
