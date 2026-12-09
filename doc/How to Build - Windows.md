# Build FFF on Windows

### Prerequisites
- Install [Rustup](https://rust-lang.org/install/), [Task](https://taskfile.dev/docs/installation), and [Visual Studio Build Tools](https://visualstudio.microsoft.com/downloads/#build-tools-for-visual-studio) with **Desktop development with C++** and a **Windows SDK**
- Make sure [`curl.exe`](https://curl.se/windows/) is available
- Building AVRDUDE from source also needs [CMake](https://cmake.org/download/) and [WinFlexBison](https://github.com/lexxmark/winflexbison/releases) on `PATH`
- MSI bundling requires [.NET SDK](https://dotnet.microsoft.com/download), [WiX 5.0.2](https://www.nuget.org/packages/wix/5.0.2) and the [WiX UI extension 5.0.2](https://www.nuget.org/packages/WixToolset.UI.wixext/5.0.2)


**Install via `winget` in PowerShell**
```powershell
winget install --id Microsoft.VisualStudio.2022.BuildTools --exact `
  --override "--wait --passive --norestart --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"
winget install --id Rustlang.Rustup --exact
winget install --id Task.Task --exact
winget install --id cURL.cURL --exact
```


### Build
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

### Bundle Windows `.msi` installer
```powershell
msiexec.exe /i dist/fff_windows_amd64.msi /qn /norestart 'ADDLOCAL=Cli,DesktopShortcut'
```

For ARM64, install the Visual Studio C++ ARM64 build tools and use this target:

```powershell
rustup target add aarch64-pc-windows-msvc
task bundle -- --target aarch64-pc-windows-msvc
```

This produces `dist/fff_windows_arm64.exe` and `dist/fff_windows_arm64.msi`.
The release workflow builds the offline WinUSB helper and tests MSI installation
and removal on native Windows ARM64.
