# Build FFF on Linux

### Prerequisites
- Install [Rustup](https://rust-lang.org/install/), [Task](https://taskfile.dev/docs/installation), [Zig 0.15.2](https://ziglang.org/download/#0.15.2), and [cargo-zigbuild 0.24.1](https://github.com/rust-cross/cargo-zigbuild/releases/tag/v0.24.1)
- The commands below apply to Debian and Ubuntu, including WSL
- Cross-architecture bundle checks also need `qemu-user-static`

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


### Build
```sh
rustup toolchain install
rustup target add x86_64-unknown-linux-musl
task setup -- --app-only --target x86_64-unknown-linux-musl
task build -- --target x86_64-unknown-linux-musl
task bundle -- --target x86_64-unknown-linux-musl
```


### Cross-build Windows and macOS
- Windows x64 and ARM64 need Clang, LLVM, LLD, and [cargo-xwin](https://github.com/rust-cross/cargo-xwin)
- On Debian/Ubuntu, install the system packages with `sudo apt install clang lld llvm`.
- macOS needs Zig, cargo-zigbuild, Python 3 for SDK extraction, and [rcodesign](https://github.com/indygreg/apple-platform-rs)

```sh
cargo install cargo-xwin --version 0.23.1 --locked
task setup -- --app-only --target x86_64-pc-windows-msvc
task bundle -- --target x86_64-pc-windows-msvc
```

```sh
task setup -- --app-only --target x86_64-apple-darwin
task setup -- --app-only --target aarch64-apple-darwin
task bundle -- --target x86_64-apple-darwin
task bundle -- --target aarch64-apple-darwin
```


### Build all release executables
With the build tools above installed on Linux or WSL, run these commands from the repository root.

```sh
task setup
task build:all
```
