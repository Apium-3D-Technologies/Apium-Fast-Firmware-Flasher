![Fast Firmware Flasher logo](doc/resource/fff-logo.svg)

# Fast Firmware Flasher
FFF is an offline command-line and terminal utility for flashing, identifying,
erasing, and monitoring microcontrollers on Windows, macOS, and Linux.


### Quick Install

**Unix/Linux/macOS:**

```sh
curl -qfsSL --proto-redir '=https' https://raw.githubusercontent.com/Apium-3D-Technologies/Apium-Firmware-Kit/main/scripts/install.sh | bash
```

**Windows PowerShell:**

```powershell
iwr -useb https://raw.githubusercontent.com/Apium-3D-Technologies/Apium-Firmware-Kit/main/scripts/install.ps1 | iex
```

Review the [Unix installer](scripts/install.sh) or the [Windows installer](scripts/install.ps1).
On macOS and Linux, open a new terminal to load the PATH update. Run `fff --version` to check the installation.


### Quick start
1. Connect the board and run `fff`.
2. Select **Flash**, the device, and a local firmware image.
3. Check the target, connection, and flash scope in the preview, then start.

Use **MCU Info** to read chip identity, flash information, and supported status
fields from a selected connection. Use **Erase** to remove an application with
readback verification.
Inspect the available transports in the [board list](doc/supported_devices.md).

```sh
fff detect
fff mcu-info --device DEVICE_ID --allow-reset
fff flash image.uf2 --board pico --dry-run
fff erase --board pico --dry-run
```


### Build
To build from source follow the guide for your operating system:
- [How to build Windows](doc/How%20to%20Build%20-%20Windows.md)
- [How to build macOS](doc/How%20to%20Build%20-%20macOS.md)
- [How to build Linux](doc/How%20to%20Build%20-%20Linux.md)

> [!NOTE]
> For easy setup and workflow use [Task](https://taskfile.dev/docs/installation).
> 
> ```sh
> task setup
> task build
> ```

> [!TIP]
> To reduce local build storage:
> ```sh
> task setup -- --nodebug
> ```


### License
`Fast Firmware Flasher` is licensed under the [GNU General Public License, version 3 (GPL-3.0-only)](LICENSE). See the [third-party notices](resources/package/NOTICE.md).
