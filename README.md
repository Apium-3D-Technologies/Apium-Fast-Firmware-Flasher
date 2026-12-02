![ApiumLogo](doc/resource/apium_logo.png?raw=true)

# Apium Fast Firmware Flasher
`fff` is a command-line and terminal utility for identifying, flashing, erasing, and monitoring microcontrollers on Windows, macOS, and Linux.


### Quick Install
**Linux & macOS:**

```sh
curl -qfsSL --proto-redir '=https' https://raw.githubusercontent.com/Apium-3D-Technologies/Apium-Firmware-Kit/main/scripts/install.sh | bash
```

**Windows (PowerShell):**

```powershell
iwr -useb https://raw.githubusercontent.com/Apium-3D-Technologies/Apium-Firmware-Kit/main/scripts/install.ps1 | iex
```

> [!WARNING]
> Review the [Unix installer](scripts/install.sh) or the [Windows installer](scripts/install.ps1) before running it.
> The install commands will execute the scripts directly on your machine!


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
`Apium Fast Firmware Flasher` is licensed under the GNU General Public License, version 3 [(GPL-3.0-only)](LICENSE). See the [third-party notices](resources/package/NOTICE.md).
