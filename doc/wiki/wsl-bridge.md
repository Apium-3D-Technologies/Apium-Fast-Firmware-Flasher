# `fff wsl-bridge`

Run the command in PowerShell on the Windows host.

```powershell
fff wsl-bridge
```

Keep a WSL 2 distribution running in a separate terminal. The bridge requires
usbipd-win 5 or later.

```powershell
winget install --interactive --exact dorssel.usbipd-win
```

## Select a distribution

FFF uses the only available running WSL 2 distribution automatically. When
several are available, the terminal menu shows each target's Windows account
and distribution name. Run as Administrator to also see
distributions from other signed-in Windows users, including disconnected
desktop sessions. FFF uses the selected account's existing Windows session
for USB/IP, and it does not start stopped distributions.

For unattended runs with several targets, select a running distribution with
`--distribution`. Use `--windows-user` with the full Windows account name to
distinguish distributions with the same name.

```powershell
fff wsl-bridge --windows-user 'WORKSTATION\julian' --distribution Ubuntu
```

The attached USB device is visible across distributions that share the WSL 2 VM.

## Forward USB devices

An administrator can share a device once with `usbipd bind --busid 4-4` using
its bus ID from `usbipd list`. A standard Windows account can attach shared
devices and devices covered by an administrator's usbipd AutoBind policy to
its own WSL distributions. An elevated bridge can share new devices as they
arrive.

The bridge forwards supported USB boards and bootloaders, known USB-to-serial
adapters, and devices that advertise CDC-ACM or DFU. It handles devices already
connected when it starts and watches for later connections and reconnects.
The terminal shows local timestamps for connections, successful forwarding,
disconnections, and errors. The bridge retries individual failures while it
keeps watching. The live log does not support `--json` or `--json-pretty`.

To include hardware with a custom USB ID, repeat `--vid-pid` for each ID. Use
`usbipd list` to see the IDs, including the bootloader ID if it changes.

```powershell
fff wsl-bridge --vid-pid 1209:0001 --vid-pid 0483:df11
```

In WSL, use `fff list --verbose` to check the device paths. Serial devices
appear as `/dev/ttyACM*` or `/dev/ttyUSB*` when their Linux driver is loaded.
With a suitable udev rule, a stable link appears under `/dev/serial/by-id/`.

## Stop forwarding

Ctrl+C stops monitoring. USB sharing settings and current attachments remain
in place. To return a device to Windows after stopping the bridge, use
`usbipd list` to get its bus ID and run `usbipd detach --busid 4-4` with that ID.

[Back to the command overview](overview.md)
