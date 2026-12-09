# Rebuild the native AVRDUDE helper

1. Install CMake, Make, Flex, Bison, pkg-config, and a C/C++ compiler. Use Apple Command Line Tools on macOS or Zig 0.15.2 for Linux cross-builds.
2. From `sources/native-dependencies/`, unpack the pinned archives to `deps/libusb`, `deps/hidapi`, and `deps/libftdi` with `tar --strip-components=1`. See `helpers.toml` for checksums and each archive for its license.
3. Build from the same directory.

```sh
tar -xzf ../../avrdude-8.3-source.tar.gz
export FFF_AVR_DEPS="$PWD/deps"
sh build-avrdude.sh "$PWD/avrdude-8.3" "$PWD/build" "$PWD/out" aarch64-apple-darwin
```

Linux targets: `x86_64-unknown-linux-musl`, `aarch64-unknown-linux-musl`, `armv7-unknown-linux-musleabihf`. Keep the executable `zig-*.sh` wrappers next to the build script.

Windows x64, Windows ARM64, and macOS x64 bundles use upstream build recipes in the AVRDUDE source archive. Binary URLs are in `helpers.toml`.
