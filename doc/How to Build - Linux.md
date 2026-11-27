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
task setup -- --app-only --target x86_64-unknown-linux-musl
task build -- --target x86_64-unknown-linux-musl
task bundle -- --target x86_64-unknown-linux-musl
```

For ARM, replace the target with `aarch64-unknown-linux-musl` or `armv7-unknown-linux-musleabihf`. The build writes a static executable to `target/afk/build/apium_afk_linux_<arch>.bin`, and the bundle copies it to `dist/` with a `.tar.gz` archive. The architecture labels are `amd64`, `arm64`, and `armv7`.

## Cross-build Windows and macOS

- Windows x64 needs Clang, LLVM, LLD, and [cargo-xwin](https://github.com/rust-cross/cargo-xwin). The release workflow downloads the pinned AVRDUDE executable.
- macOS needs Zig, cargo-zigbuild, [rcodesign](https://github.com/indygreg/apple-platform-rs), and a macOS SDK at `SDKROOT`. The SDK must include headers and framework stubs for both architectures.

```sh
cargo install cargo-xwin --version 0.23.1 --locked
rustup target add x86_64-pc-windows-msvc
task bundle -- --target x86_64-pc-windows-msvc
```

```sh
export SDKROOT=/path/to/MacOSX.sdk
rustup target add x86_64-apple-darwin aarch64-apple-darwin
task bundle -- --target x86_64-apple-darwin
task bundle -- --target aarch64-apple-darwin
```

### GitHub Actions

CI and release jobs run when a new `v*` tag is pushed. The release tag must match the package version in `Cargo.toml`.

To build macOS on Ubuntu, configure a repository secret `AFK_MACOS_SDK_URL` with the HTTPS URL of your SDK archive and a repository variable `AFK_MACOS_SDK_SHA256` with its SHA-256 digest. Use a tar.gz with `MacOSX.sdk/` at its root. Builds without the SDK variable use native macOS runners for the two macOS bundles.
