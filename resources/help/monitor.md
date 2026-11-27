# Serial monitor

`afk monitor --port COM4 --baud 115200 --line-ending cr-lf`

Selectors: `--port`, `--device`, or `--alias`. Options: `--data-bits 5..8`,
`--stop-bits 1|2`, `--parity none|even|odd`, `--line-ending none|lf|cr-lf`,
`--hex`, `--timestamps`, and `--log FILE`. Logs append readable received data.
Timestamps use Unix epoch milliseconds. UTF-8 split across reads is preserved;
terminal control sequences are escaped. The display queue is bounded and reports
lost display chunks; logging occurs before display buffering.

DTR and RTS default to false. `--dtr` and `--rts` explicitly assert them.
Opening or closing a serial endpoint can still reset some hardware through its
driver or wiring. The monitor never probes reset sequences automatically.

Enter sends a line. Ctrl+C exits the CLI monitor. JSON output is unavailable for
this streaming command. In the TUI use M, then F2 for baud, F3 for text/hex,
F4 for logging, F5 for flash, and Esc to return home. The monitor releases its target
before flashing and attempts to reconnect afterward. A changed USB identity
requires explicit reselection; unrelated devices are not opened automatically.
Reconnect requires the same USB location, IDs, and serial. Devices without a
USB serial or identifiable attachment require reselection after disconnect.
