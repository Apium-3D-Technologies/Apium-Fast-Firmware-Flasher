# How to Build on macOS

## Prerequisites

- [Rustup](https://rust-lang.org/install/) and [Task](https://taskfile.dev/docs/installation).
- Run `xcode-select --install` to install the compiler and build tools. [Apple Command Line Tools](https://developer.apple.com/documentation/xcode/installing-the-command-line-tools)
- For native AVRDUDE builds: [CMake](https://cmake.org/download/), [pkg-config](https://formulae.brew.sh/formula/pkgconf), [Flex](https://formulae.brew.sh/formula/flex), and [Bison](https://formulae.brew.sh/formula/bison). With [Homebrew](https://brew.sh/), run `brew install cmake pkgconf flex bison`.

## Build

Run from the repository root.

```sh
rustup toolchain install
task setup
task build
task bundle
```

The bundle writes an `.app` and an `.app.zip` to `dist/`. The default target follows your Rust host. To build for Intel on Apple Silicon, run `rustup target add x86_64-apple-darwin` and `task bundle -- --target x86_64-apple-darwin`.

## Cross-build for Windows x64

- Install [LLVM](https://formulae.brew.sh/formula/llvm) and [LLD](https://formulae.brew.sh/formula/lld) with [Homebrew](https://brew.sh/).
- Add the [prebuilt cargo-xwin executable](https://github.com/rust-cross/cargo-xwin/releases) to `PATH`. On the first build, cargo-xwin downloads the Windows SDK and MSVC libraries.

```sh
brew install llvm lld
export PATH="$(brew --prefix llvm)/bin:$(brew --prefix lld)/bin:$PATH"
rustup target add x86_64-pc-windows-msvc
task bundle -- --target x86_64-pc-windows-msvc
```

The bundle uses the checksum-pinned AVRDUDE Windows build and writes `dist/apium_afk_windows_x86_64.exe` and `.zip`. The macOS build checks the executable format, architecture, and DLL imports. The release workflow runs that same executable on Windows to check CLI startup and the embedded helper before publishing.

USB/HID/FTDI sources are downloaded with pinned SHA-256 checksums during setup.
