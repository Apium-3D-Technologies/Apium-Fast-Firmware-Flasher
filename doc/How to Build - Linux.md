# Build FFF on Linux

## Prerequisites

- Install [Rustup](https://rust-lang.org/install/), [Task](https://taskfile.dev/docs/installation), [Zig 0.15.2](https://ziglang.org/download/#0.15.2), and [cargo-zigbuild 0.24.1](https://github.com/rust-cross/cargo-zigbuild/releases/tag/v0.24.1).
- The commands below apply to Debian and Ubuntu, including WSL. Cross-architecture bundle checks also need `qemu-user-static`.

```sh
sudo apt update
sudo apt install build-essential curl cmake flex bison pkg-config python3 xz-utils
curl --proto '=https' --tlsv1.2 -fsSL https://sh.rustup.rs | sh
mkdir -p "$HOME/.local/bin"
sh -c "$(curl -fsSL https://taskfile.dev/install.sh)" -- -d -b "$HOME/.local/bin"
. "$HOME/.cargo/env"
export PATH="$HOME/.local/bin:$PATH"

# Static musl builds on x86_64 or ARM64
zig_archive="zig-$(uname -m)-linux-0.15.2"
curl -fsSL "https://ziglang.org/download/0.15.2/$zig_archive.tar.xz" | tar -xJf - -C "$HOME/.local"
export PATH="$HOME/.local/$zig_archive:$PATH"
cargo install cargo-zigbuild --version 0.24.1 --locked
```

## Build

Run the build from the repository root.

```sh
rustup toolchain install
rustup target add x86_64-unknown-linux-musl
task setup -- --app-only --target x86_64-unknown-linux-musl
task build -- --target x86_64-unknown-linux-musl
task bundle -- --target x86_64-unknown-linux-musl
```

For ARM, replace the target with `aarch64-unknown-linux-musl` or `armv7-unknown-linux-musleabihf`. The build writes a static executable to `target/fff/build/fff_linux_<arch>.bin`, and the bundle copies it to `dist/` with a `.tar.gz` archive. The architecture labels are `amd64`, `arm64`, and `armv7`.

## Cross-build Windows and macOS

- Windows x64 needs Clang, LLVM, LLD, and [cargo-xwin](https://github.com/rust-cross/cargo-xwin). On Debian/Ubuntu, install the system packages with `sudo apt install clang lld llvm`.
- macOS needs Zig, cargo-zigbuild, Python 3 for SDK extraction, and [rcodesign](https://github.com/indygreg/apple-platform-rs). Setup verifies the macOS 13.3 SDK from Apple and stores it in `~/.local/share/fff/` or `$XDG_DATA_HOME/fff/`. Set `SDKROOT` to use your own SDK with headers and framework stubs for both architectures.

```sh
cargo install cargo-xwin --version 0.23.1 --locked
task setup -- --app-only --target x86_64-pc-windows-msvc
task bundle -- --target x86_64-pc-windows-msvc
```

The Windows cross-build puts the portable EXE in `dist/`. Build the MSI on
Windows using the [Windows build guide](How%20to%20Build%20-%20Windows.md).

```sh
task setup -- --app-only --target x86_64-apple-darwin
task setup -- --app-only --target aarch64-apple-darwin
task bundle -- --target x86_64-apple-darwin
task bundle -- --target aarch64-apple-darwin
```

### Build all six release targets

With the build tools above installed on Linux or WSL, run these commands from the repository root.

```sh
task setup
task build:all
```

Setup installs all six Rust targets and prepares the local SDK. Use `task setup -- --app-only` to prepare just the application builds. Both `task build:all` and `task build -- --all` build the six executables in `target/fff/build/` and copy them to `dist/` with their platform and architecture in the filenames. Use `task bundle -- --all` for Linux and macOS release archives and the portable Windows EXE in `dist/`. Install `qemu-user-static` for bundle checks on Linux targets with a different CPU architecture from the host.

### GitHub Actions

Release jobs run when a new `vX.Y.Z` tag is pushed. The release tag must match the package version in `Cargo.toml`. See [release publishing](../resources/package/host-setup.md#publishing-a-github-release) for signature verification.

The release workflow builds both macOS bundles on native macOS runners by default. To cross-build those bundles on Ubuntu, set the repository secret `FFF_MACOS_SDK_URL` to the HTTPS URL of your SDK and the repository variable `FFF_MACOS_SDK_SHA256` to its SHA-256 digest. The workflow accepts the [pinned Apple macOS 13.3 SDK package](https://swcdn.apple.com/content/downloads/15/62/032-84673-A_7A1TG1RF8Z/xpc8q44ggn2pkn82iwr0fi1zeb9cxi8ath/CLTools_macOSNMOS_SDK.pkg) with SHA-256 `c33545d543a38911aee2a65d4bf7ff4932c12de1e6a042ae38e6415f65a10710`, or a tar.gz with `MacOSX.sdk/` at its root.
