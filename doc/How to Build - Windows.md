# Build FFF on Windows

## Prerequisites

- Install [Rustup](https://rust-lang.org/install/), [Task](https://taskfile.dev/docs/installation), and [Visual Studio Build Tools](https://visualstudio.microsoft.com/downloads/#build-tools-for-visual-studio) with **Desktop development with C++** and a Windows SDK.
- Make sure [`curl.exe`](https://curl.se/windows/) is available. Building AVRDUDE from source also needs CMake and WinFlexBison on `PATH`.

Install the prerequisites with WinGet in PowerShell.

```powershell
winget install --id Microsoft.VisualStudio.2022.BuildTools --exact `
  --override "--wait --passive --norestart --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"
winget install --id Rustlang.Rustup --exact
winget install --id Task.Task --exact
winget install --id cURL.cURL --exact
```

## Build

Run from the repository root in x64 Developer PowerShell.

```powershell
rustup toolchain install
task setup -- --app-only
task build
task bundle
```

The Rust target is `x86_64-pc-windows-msvc`. The build writes `target/fff/build/fff_windows_amd64.exe`, and the bundle copies it to `dist/` with an `fff_windows_amd64.zip` archive.

Run `task install` to build and install this checkout. It updates the first FFF
executable on PATH in a managed user directory, including Cargo's bin directory.
If an unrelated command shadows FFF, the task reports its path. On a first
installation that adds a new PATH entry, open a new PowerShell window.
