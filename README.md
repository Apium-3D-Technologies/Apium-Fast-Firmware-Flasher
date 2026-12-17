![ApiumLogo](doc/resource/apium_logo.png?raw=true)

# Apium Fast Firmware Flasher
`fff` is a command-line and terminal utility for identifying, flashing, erasing, and monitoring microcontrollers on Windows, macOS, and Linux.


![](doc/resource/showcase.gif)


### Quick Install
**Linux & macOS:**
```sh
curl -qfsSL --proto-redir '=https' https://raw.githubusercontent.com/Apium-3D-Technologies/Apium-Fast-Firmware-Flasher/main/scripts/install.sh | bash
```

**Windows (PowerShell per-user install):**
```powershell
iwr -useb https://raw.githubusercontent.com/Apium-3D-Technologies/Apium-Fast-Firmware-Flasher/main/scripts/install.ps1 | iex
```

> [!WARNING]
> Review the [Unix installer script](scripts/install.sh) or the [Windows installer script](scripts/install.ps1) before running it.
> The install commands will execute the scripts directly on your machine!


---


### Usage
Run `fff` to open the terminal interface or `fff --help` to list CLI commands.

- [Terminal interface](doc/wiki/tui.md)
- [Command reference](doc/wiki/overview.md)


### Build
Follow the guide for your operating system for prerequisites and source build instructions.

- [How to build Windows](doc/How%20to%20Build%20-%20Windows.md)
- [How to build macOS](doc/How%20to%20Build%20-%20macOS.md)
- [How to build Linux](doc/How%20to%20Build%20-%20Linux.md)

> [!NOTE]
> Prepare and build FFF from the repository root.
> 
> ```sh
> task setup -- --app-only --nodebug
> task build
> ```

Run `task uninstall -- --dry-run` to preview which local commands from
`task install` or `task dev` would be removed. Run `task uninstall` to remove them.
Quick Install and package manager installations, settings, PATH entries and
build outputs are kept. Older copies without an installation record must
match a build in this checkout.


### License
`Apium Fast Firmware Flasher` is licensed under the GNU General Public License, version 3 [(GPL-3.0-only)](LICENSE).

See the [NOTICE.md](resources/package/NOTICE.md) for third-party dependencies and assets.
