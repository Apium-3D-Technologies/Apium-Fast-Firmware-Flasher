# Build AFK on Linux

- Install [Rustup](https://rust-lang.org/install/), [Task](https://taskfile.dev/docs/installation), and put [Zig 0.15.2](https://ziglang.org/download/#0.15.2) on `PATH`.
- On Debian/Ubuntu, install the packages below. Cross-architecture bundle checks also need `qemu-user-static`.

```sh
sudo apt install build-essential curl cmake flex bison pkg-config
```

From the repository root:

```sh
rustup toolchain install
cargo install cargo-zigbuild --version 0.24.1 --locked
rustup target add x86_64-unknown-linux-musl
task setup -- --target x86_64-unknown-linux-musl
task build -- --target x86_64-unknown-linux-musl
task bundle -- --target x86_64-unknown-linux-musl
```

For ARM, replace the target with `aarch64-unknown-linux-musl` or `armv7-unknown-linux-musleabihf`. The bundle includes a static executable at `dist/apium_afk_linux_<architecture>.bin`.
