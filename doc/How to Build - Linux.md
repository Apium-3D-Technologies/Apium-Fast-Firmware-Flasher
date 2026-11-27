# How to Build on Linux

## Prerequisites

- [Rustup](https://rust-lang.org/install/) and [Task](https://taskfile.dev/docs/installation).
- Extract Zig 0.15.2 for your host and add it to `PATH`. [x86_64 download](https://ziglang.org/download/0.15.2/zig-x86_64-linux-0.15.2.tar.xz) · [aarch64 download](https://ziglang.org/download/0.15.2/zig-aarch64-linux-0.15.2.tar.xz)
- Install `cargo-zigbuild` 0.24.1 with the Cargo command below. [Release downloads](https://github.com/rust-cross/cargo-zigbuild/releases/tag/v0.24.1)
- Install a host C toolchain, Make, curl, CMake, Flex, Bison, and [pkg-config](https://www.freedesktop.org/wiki/Software/pkg-config/). On Debian or Ubuntu, run `sudo apt install build-essential curl cmake flex bison pkg-config`.
- For cross-architecture bundles, run `sudo apt install qemu-user-static` on Debian or Ubuntu. [Ubuntu package](https://packages.ubuntu.com/noble/qemu-user-static)

## Build

Run from the repository root.

```sh
rustup toolchain install
cargo install cargo-zigbuild --version 0.24.1 --locked
rustup target add x86_64-unknown-linux-musl
task setup -- --target x86_64-unknown-linux-musl
task build -- --target x86_64-unknown-linux-musl
task bundle -- --target x86_64-unknown-linux-musl
```

For ARM builds, substitute `aarch64-unknown-linux-musl` or `armv7-unknown-linux-musleabihf`. Bundles include a statically linked `dist/apium_afk_linux_<architecture>.bin`.

USB/HID/FTDI sources are downloaded with pinned SHA-256 checksums during setup.
