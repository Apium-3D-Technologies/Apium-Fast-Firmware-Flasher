# `fff wsl-bridge`

Run the command in PowerShell on the Windows host using the account that runs WSL.

```powershell
fff wsl-bridge
```

Keep a WSL 2 distribution running in a separate terminal. The bridge requires
usbipd-win 5 or later. Install it with
`winget install --interactive --exact dorssel.usbipd-win`.

Select one of the running WSL 2 distributions in the terminal menu. For
scripts, select it explicitly with `fff wsl-bridge --distribution Ubuntu`.
The selection tells usbipd which distribution to use for the attach command.
The attached USB device is visible across distributions that share the WSL 2 VM.

An administrator can share a device once with `usbipd bind --busid 4-4` using
its bus ID from `usbipd list`. Then run the bridge from the account that owns
the WSL distribution. A standard Windows account can attach shared devices and
devices covered by an administrator's usbipd AutoBind policy. When the WSL
account also has administrator rights, an elevated bridge can share new devices
as they arrive.

The bridge forwards supported USB boards and bootloaders, known USB-to-serial
adapters, and devices that advertise CDC-ACM or DFU. It handles devices already
connected when it starts and watches for later connections and reconnects.
The terminal shows local timestamps for connections, successful forwarding,
disconnections, and errors. The bridge retries individual failures while it
keeps watching.

To include hardware with a custom USB ID, repeat `--vid-pid` for each ID. Use
`usbipd list` to see the IDs, including the bootloader ID if it changes.

```powershell
fff wsl-bridge --vid-pid 1209:0001 --vid-pid 0483:df11
```

In WSL, use `fff list --verbose` to check the device paths. Serial devices
appear as `/dev/ttyACM*` or `/dev/ttyUSB*` when their Linux driver is loaded.
With a suitable udev rule, a stable link appears under `/dev/serial/by-id/`.

Ctrl+C stops monitoring. USB sharing settings and current attachments remain
in place. To return a device to Windows after stopping the bridge, use
`usbipd list` to get its bus ID and run `usbipd detach --busid 4-4` with that ID.

[Back to the command overview](overview.md)
