# Device access and names

The executable uses operating-system USB and serial drivers. Run
`afk detect` to find the connected device and its current endpoints.

## Windows

Serial devices need a working Windows driver for their USB interface. If STM32
DFU is detected but cannot be opened, enter DFU mode and locate the matching
VID/PID and interface in Device Manager. Bind Microsoft's built-in WinUSB
driver to the DFU interface using your board vendor's driver instructions or
an approved USB driver installer. Reconnect in DFU mode and retry.

Pico direct USB flashing (`--protocol picoboot`) needs WinUSB on the ROM
PICOBOOT vendor interface. Compatible running firmware also needs access to its
Pico reset interface. AFK RP blink firmware advertises automatic WinUSB binding.
If manual binding is needed, select only that vendor interface and retain the
mass-storage/CDC drivers on their own interfaces.

WinUSB: https://learn.microsoft.com/en-us/windows-hardware/drivers/usbcon/automatic-installation-of-winusb

## Linux

Check access to the serial device and the USB device under /dev/bus/usb.
On many distributions the serial device belongs to dialout or uucp. Use
your distribution's device-group or udev instructions and start a new login
session after a group change. Mount a BOOTSEL volume with write access if your
desktop or headless system does not mount it automatically. Direct Picoboot
USB flashing needs USB permissions but no mounted drive.

Udev generates /dev/serial/by-id from device properties. Use a afk alias
in the TUI or with `afk flash --alias NAME`. Use
`afk alias export-udev NAME` to generate a separate, system-wide
/dev/serial/by-afk/NAME link for a serial device with a unique USB serial.
Install the printed rule in /etc/udev/rules.d, reload rules with
`sudo udevadm control --reload-rules`, and reconnect the device.

Systemd serial rule: https://github.com/systemd/systemd/blob/main/rules.d/60-serial.rules

## macOS

Use the /dev/cu.* callout endpoint for an attached serial device. Approve USB
accessory connections if prompted by macOS, and close terminal monitors or
editors that already have the serial endpoint open. BOOTSEL drives appear
under /Volumes when mounted.
