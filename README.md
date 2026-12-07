![ApiumLogo](doc/resource/apium_logo.png?raw=true)

# Apium Fast Firmware Flasher
`fff` is a command-line and terminal utility for identifying, flashing, erasing, and monitoring microcontrollers on Windows, macOS, and Linux.


![](doc/resource/showcase.gif)


### Quick Install
**Linux & macOS:**

```sh
curl -qfsSL --proto-redir '=https' https://raw.githubusercontent.com/Apium-3D-Technologies/Apium-Fast-Firmware-Flasher/main/scripts/install.sh | bash
```

**Windows (x64):** Download `fff_vX.Y.Z_windows_amd64.msi` from the
[latest release](https://github.com/Apium-3D-Technologies/Apium-Fast-Firmware-Flasher/releases/latest).
It installs `fff` for all users and adds it to the system PATH.
Select **Desktop shortcut** in the installer to open the FFF TUI from the desktop.
After installation, open a new terminal and run `fff --version`.

**Windows (PowerShell per-user install):**

```powershell
iwr -useb https://raw.githubusercontent.com/Apium-3D-Technologies/Apium-Fast-Firmware-Flasher/main/scripts/install.ps1 | iex
```

> [!WARNING]
> Review the [Unix installer script](scripts/install.sh) or the [Windows installer script](scripts/install.ps1) before running it.
> The install commands will execute the scripts directly on your machine!


---


### Build

Follow the guide for your operating system for prerequisites and source build instructions.

- [How to build Windows](doc/How%20to%20Build%20-%20Windows.md)
- [How to build macOS](doc/How%20to%20Build%20-%20macOS.md)
- [How to build Linux](doc/How%20to%20Build%20-%20Linux.md)

> [!NOTE]
> Prepare and build FFF from the repository root.
> 
> ```sh
> task setup -- --app-only
> task build
> ```

> [!TIP]
> To reduce local build storage:
> ```sh
> task setup -- --nodebug
> ```


### License
`Apium Fast Firmware Flasher` is licensed under the GNU General Public License, version 3 [(GPL-3.0-only)](LICENSE).

See the [NOTICE.md](resources/package/NOTICE.md).
