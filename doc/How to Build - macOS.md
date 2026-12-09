# Build FFF on macOS

### Prerequisites
- Install [Rustup](https://rust-lang.org/install/), [Task](https://taskfile.dev/docs/installation), and the [Xcode Command Line Tools](https://developer.apple.com/documentation/xcode/installing-the-command-line-tools/)
- Native AVRDUDE builds also need CMake, pkgconf, flex, and bison

```sh
xcode-select --install
curl --proto '=https' --tlsv1.2 -fsSL https://sh.rustup.rs | sh
brew install go-task cmake pkgconf flex bison
```


### Build
```sh
rustup toolchain install
task setup -- --app-only
task build
task bundle
```

`task bundle` puts the standalone `.bin`, the `.app` bundle, and its `.app.zip`
archive in `dist`. Releases include the `.bin` and `.app.zip` for Intel and
Apple Silicon. Extract the ZIP and open the app in Finder to start FFF in a
Terminal window. Allow Terminal automation if macOS asks for permission.


> **Cross-build for Intel macOS**
> ```sh
> rustup target add x86_64-apple-darwin
> task bundle -- --target x86_64-apple-darwin
> ```

> **Cross-build for Windows x64**
>
> Put LLVM, LLD, and [cargo-xwin](https://github.com/rust-cross/cargo-xwin/releases) on `PATH`.
> ```sh
> rustup target add x86_64-pc-windows-msvc
> task bundle -- --target x86_64-pc-windows-msvc
> ```
