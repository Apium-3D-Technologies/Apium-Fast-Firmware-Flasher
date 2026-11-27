# Rebuild the native AVRDUDE helper

Install CMake, Make, Flex, Bison, pkg-config, and a C/C++ compiler. Linux cross
builds use Zig 0.15.2. Native macOS requires the Apple Command Line Tools.

The package root includes `avrdude-8.3-source.tar.gz`. This directory includes
pinned libusb, HIDAPI, and libftdi source archives, their checksums in
`helpers.toml`, and the AFK build scripts. Upstream licenses are inside the
source archives. Unpack each dependency into `deps/libusb`, `deps/hidapi`, and
`deps/libftdi`, stripping its archive's first path component.

```sh
tar -xzf ../../avrdude-8.3-source.tar.gz
export AFK_AVR_DEPS="$PWD/deps"
sh build-avrdude.sh "$PWD/avrdude-8.3" "$PWD/build" "$PWD/out" aarch64-apple-darwin
```

For Linux replace the target with `x86_64-unknown-linux-musl`,
`aarch64-unknown-linux-musl`, or `armv7-unknown-linux-musleabihf` and put Zig on
PATH. Keep the `zig-*.sh` scripts next to `build-avrdude.sh` and executable.
Windows and x86 macOS bundles use the upstream build recipes included in the
AVRDUDE source archive. Their pinned binary URLs are recorded in `helpers.toml`.
