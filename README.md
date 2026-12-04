![ApiumLogo](doc/resource/apium_logo.png?raw=true)

# Apium Fast Firmware Flasher
`fff` is a command-line and terminal utility for identifying, flashing, erasing, and monitoring microcontrollers on Windows, macOS, and Linux.

For Klipper targets, see the [CAN and Katapult guide](resources/help/katapult.md) or run `fff guide katapult`.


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


---


### Prerequisites

- **All platforms:** [Rustup](https://rustup.rs/) (Rust and Cargo), [Task](https://taskfile.dev/docs/installation).
- **Windows:** [Visual Studio Build Tools](https://visualstudio.microsoft.com/downloads/#build-tools-for-visual-studio) with **Desktop development with C++** and a Windows SDK, plus [curl](https://curl.se/windows/).
- **macOS:** [Xcode Command Line Tools](https://developer.apple.com/documentation/xcode/installing-the-command-line-tools/) (`xcode-select --install`).
- **Linux:** Debian/Ubuntu `build-essential curl cmake flex bison pkg-config` and [Zig 0.15.2](https://ziglang.org/download/#0.15.2), [cargo-zigbuild 0.24.1](https://github.com/rust-cross/cargo-zigbuild/releases/tag/v0.24.1).

**Windows (PowerShell)**

```powershell
winget install --id Microsoft.VisualStudio.2022.BuildTools --exact `
  --override "--wait --passive --norestart --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"
winget install --id Rustlang.Rustup --exact
winget install --id Task.Task --exact
winget install --id cURL.cURL --exact
```

**macOS (with [Homebrew](https://brew.sh/))**

```sh
xcode-select --install
curl --proto '=https' --tlsv1.2 -fsSL https://sh.rustup.rs | sh
brew install go-task cmake pkgconf flex bison
```

**Linux / WSL (Debian or Ubuntu)**

```sh
sudo apt update
sudo apt install build-essential curl cmake flex bison pkg-config xz-utils
curl --proto '=https' --tlsv1.2 -fsSL https://sh.rustup.rs | sh
sh -c "$(curl -fsSL https://taskfile.dev/install.sh)" -- -d -b "$HOME/.local/bin"
. "$HOME/.cargo/env"
export PATH="$HOME/.local/bin:$PATH"

# Static musl builds on x86_64 or ARM64
zig_archive="zig-$(uname -m)-linux-0.15.2"
curl -fsSL "https://ziglang.org/download/0.15.2/$zig_archive.tar.xz" | tar -xJf - -C "$HOME/.local"
export PATH="$HOME/.local/$zig_archive:$PATH"
cargo install cargo-zigbuild --version 0.24.1 --locked
```

### Build
To build from source follow the guide for your operating system:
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
