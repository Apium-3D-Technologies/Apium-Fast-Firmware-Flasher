# Build AFK on macOS

- Install [Rustup](https://rust-lang.org/install/) and [Task](https://taskfile.dev/docs/installation).
- Run `xcode-select --install`. For native AVRDUDE builds, install these packages with Homebrew.

```sh
brew install cmake pkgconf flex bison
```

From the repository root:

```sh
rustup toolchain install
task setup -- --app-only
task build
task bundle
```

The default target follows the host. The build writes `target/afk/build/apium_afk_macos_<arch>.bin`. Bundles are written to `dist/` as `apium_afk_macos_<arch>.app` and `.app.zip`, where `<arch>` is `arm64` for Apple Silicon or `amd64` for Intel.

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
