# Build FFF on macOS

## Prerequisites

- Install [Rustup](https://rust-lang.org/install/), [Task](https://taskfile.dev/docs/installation), and the [Xcode Command Line Tools](https://developer.apple.com/documentation/xcode/installing-the-command-line-tools/).
- Native AVRDUDE builds also need CMake, pkgconf, flex, and bison. The commands below use [Homebrew](https://brew.sh/) for Task and those packages.

```sh
xcode-select --install
curl --proto '=https' --tlsv1.2 -fsSL https://sh.rustup.rs | sh
brew install go-task cmake pkgconf flex bison
```

## Build

Run the build from the repository root.

```sh
rustup toolchain install
task setup -- --app-only
task build
task bundle
```

The default target follows the host. The build writes `target/fff/build/fff_macos_<arch>.bin`. Bundles are written to `dist/` as `fff_macos_<arch>.app` and `.app.zip`, where `<arch>` is `arm64` for Apple Silicon or `amd64` for Intel.

### Cross-build for Intel macOS

```sh
rustup target add x86_64-apple-darwin
task bundle -- --target x86_64-apple-darwin
```

### Cross-build for Windows x64

Put LLVM, LLD, and [cargo-xwin](https://github.com/rust-cross/cargo-xwin/releases) on `PATH`.

```sh
rustup target add x86_64-pc-windows-msvc
task bundle -- --target x86_64-pc-windows-msvc
```
