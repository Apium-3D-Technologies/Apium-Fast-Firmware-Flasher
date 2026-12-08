# Build FFF on Windows

## Prerequisites

- Install [Rustup](https://rust-lang.org/install/), [Task](https://taskfile.dev/docs/installation), and [Visual Studio Build Tools](https://visualstudio.microsoft.com/downloads/#build-tools-for-visual-studio) with **Desktop development with C++** and a Windows SDK.
- Make sure [`curl.exe`](https://curl.se/windows/) is available. Building AVRDUDE from source also needs CMake and WinFlexBison on `PATH`.
- Building the MSI also needs the [.NET SDK](https://dotnet.microsoft.com/download), WiX 5.0.2 and its UI extension.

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

$env:DOTNET_ROLL_FORWARD = 'Major'
$wixDir = Join-Path (Get-Location) 'target\wix'
dotnet tool install wix --tool-path $wixDir --version 5.0.2
$env:Path = "$wixDir;$env:Path"
wix extension add WixToolset.UI.wixext/5.0.2
task bundle
```

The Rust target is `x86_64-pc-windows-msvc`. The build writes `target/fff/build/fff_windows_amd64.exe` and the bundle produces `dist/fff_windows_amd64.exe` and `dist/fff_windows_amd64.msi`.
To run the extensionless `fff` copy from the repository root in PowerShell, use `Start-Process -FilePath .\fff -ArgumentList '--version' -NoNewWindow -Wait`.

The MSI installs for all users and requires administrator approval. To include
the optional public desktop shortcut in an unattended deployment, run this from
an elevated PowerShell.

```powershell
msiexec.exe /i dist/fff_windows_amd64.msi /qn /norestart 'ADDLOCAL=Cli,DesktopShortcut'
```

Run `task install` to build and install this checkout. It updates the first FFF
executable on PATH in a managed user directory, including Cargo's bin directory.
If an unrelated command shadows FFF, the task reports its path. On a first
installation that adds a new PATH entry, open a new PowerShell window.
