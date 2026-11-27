# Build AFK on macOS

- Install [Rustup](https://rust-lang.org/install/) and [Task](https://taskfile.dev/docs/installation).
- Run `xcode-select --install`. For native AVRDUDE builds, install these packages with Homebrew.

```sh
brew install cmake pkgconf flex bison
```

From the repository root:

```sh
rustup toolchain install
task setup
task build
task bundle
```

The default target follows the host. Bundles are written to `dist/` as `.app` and `.app.zip`.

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
