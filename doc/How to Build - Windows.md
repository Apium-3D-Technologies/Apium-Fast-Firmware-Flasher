# Build AFK on Windows

- Install [Rustup](https://rust-lang.org/install/), [Task](https://taskfile.dev/docs/installation), and [Visual Studio Build Tools](https://visualstudio.microsoft.com/downloads/#build-tools-for-visual-studio) with **Desktop development with C++** and a Windows SDK.
- Make sure `curl.exe` is available. Building AVRDUDE from source also needs CMake and WinFlexBison on `PATH`.

Run from the repository root in x64 Developer PowerShell.

```powershell
rustup toolchain install
task setup
task build
task bundle
```

Target: `x86_64-pc-windows-msvc`. Bundle output: `dist/apium_afk_windows_x86_64.exe` and `.zip`.
