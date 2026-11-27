# How to Build on Windows

## Prerequisites

- [Rustup](https://rust-lang.org/install/) with the x64 MSVC toolchain and [Task](https://taskfile.dev/docs/installation).
- Install the **Desktop development with C++** workload with MSVC and a Windows SDK. [Visual Studio Build Tools download](https://visualstudio.microsoft.com/downloads/#build-tools-for-visual-studio)
- If Windows lacks `curl.exe`, install it. [curl for Windows](https://curl.se/windows/)
- If setup builds AVRDUDE from source, add `cmake`, `win_flex.exe`, and `win_bison.exe` to `PATH`. [CMake download](https://cmake.org/download/) · [WinFlexBison releases](https://github.com/lexxmark/winflexbison/releases)

## Build

Run from the repository root in an x64 Developer PowerShell.

```powershell
rustup toolchain install
task setup
task build
task bundle
```

The Windows target is `x86_64-pc-windows-msvc`. The bundle writes `dist/apium_afk_windows_x86_64.exe`.
