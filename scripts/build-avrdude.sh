#!/bin/sh
set -eu

source_dir=$1
build_dir=$2
output_dir=$3
target=$4
script_dir=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)

# Build pinned static native libraries alongside source-built helpers.
: "${FFF_AVR_DEPS:?Missing pinned native dependency sources}"
mkdir -p "$build_dir/native-prefix" "$build_dir/libusb"
prefix=$(CDPATH= cd -- "$build_dir/native-prefix" && pwd)
export PKG_CONFIG_PATH="$prefix/lib/pkgconfig"
export PKG_CONFIG_LIBDIR="$prefix/lib/pkgconfig"
darwin_cross=false
native_headers="-I$prefix/include -I$prefix/include/libusb-1.0"
case "$target" in
  *-unknown-linux-musl|*-unknown-linux-musleabihf)
    case "$target" in
      x86_64-*) FFF_ZIG_TARGET=x86_64-linux-musl; dep_host=x86_64-linux-musl; processor=x86_64 ;;
      aarch64-*) FFF_ZIG_TARGET=aarch64-linux-musl; dep_host=aarch64-linux-musl; processor=aarch64 ;;
      armv7-*) FFF_ZIG_TARGET=arm-linux-musleabihf; dep_host=arm-linux-musleabihf; processor=armv7 ;;
    esac
    export FFF_ZIG_TARGET
    export CC="$script_dir/zig-cc.sh" CXX="$script_dir/zig-cxx.sh" AR="$script_dir/zig-ar.sh" RANLIB="$script_dir/zig-ranlib.sh"
    (cd "$build_dir/libusb"; "$FFF_AVR_DEPS/libusb/configure" --prefix="$prefix" --host="$dep_host" --disable-shared --enable-static --disable-udev; make -j4; make install) >&2
    set -- "-DCMAKE_SYSTEM_NAME=Linux" "-DCMAKE_SYSTEM_PROCESSOR=$processor" \
      "-DCMAKE_C_COMPILER=$CC" "-DCMAKE_CXX_COMPILER=$CXX" "-DCMAKE_AR=$AR" "-DCMAKE_RANLIB=$RANLIB" \
      "-DCMAKE_EXE_LINKER_FLAGS=-static -pthread" \
      "-DCMAKE_C_STANDARD_LIBRARIES=$prefix/lib/libusb-1.0.a -lpthread"
    ;;
  *-apple-darwin)
    export MACOSX_DEPLOYMENT_TARGET=11.0
    case "$target" in x86_64-*) dep_arch=x86_64; zig_arch=x86_64 ;; *) dep_arch=arm64; zig_arch=aarch64 ;; esac
    macos_linker_flags="-framework IOKit -framework CoreFoundation -framework Security -framework Foundation"
    set -- -DCMAKE_OSX_DEPLOYMENT_TARGET=11.0 "-DCMAKE_OSX_ARCHITECTURES=$dep_arch"
    if [ "$(uname -s)" = Darwin ]; then
      export CFLAGS="${CFLAGS:-} -arch $dep_arch"
      export LDFLAGS="${LDFLAGS:-} -arch $dep_arch"
    else
      darwin_cross=true
      : "${SDKROOT:?Set SDKROOT to the macOS SDK for a Darwin cross-build}"
      export FFF_ZIG_TARGET="$zig_arch-macos.11.0"
      export CC="$script_dir/zig-cc.sh" CXX="$script_dir/zig-cxx.sh" AR="$script_dir/zig-ar.sh" RANLIB="$script_dir/zig-ranlib.sh"
      # Zig needs explicit framework and library search paths when cross-building Darwin.
      sdk_framework_dir="$SDKROOT/System/Library/Frameworks"
      # The release helper does not link the UBSan runtime used by unoptimized Zig C builds.
      sdk_compile_flags="-fno-sanitize=undefined -isystem \"$SDKROOT/usr/include\" -iframework \"$sdk_framework_dir\""
      sdk_linker_flags="-F\"$sdk_framework_dir\" -L\"$SDKROOT/usr/lib\""
      export CFLAGS="${CFLAGS:-} -isysroot \"$SDKROOT\" $sdk_compile_flags"
      export CXXFLAGS="${CXXFLAGS:-} -isysroot \"$SDKROOT\" $sdk_compile_flags"
      export LDFLAGS="${LDFLAGS:-} -isysroot \"$SDKROOT\" $sdk_linker_flags"
      native_headers="$native_headers $sdk_compile_flags"
      macos_linker_flags="$sdk_linker_flags $macos_linker_flags"
      set -- "$@" -DCMAKE_SYSTEM_NAME=Darwin "-DCMAKE_SYSTEM_PROCESSOR=$dep_arch" \
        "-DCMAKE_OSX_SYSROOT=$SDKROOT" "-DCMAKE_AR=$AR" "-DCMAKE_RANLIB=$RANLIB"
    fi
    set -- "$@" "-DCMAKE_EXE_LINKER_FLAGS=$macos_linker_flags"
    dep_host="$target"
    (cd "$build_dir/libusb"; "$FFF_AVR_DEPS/libusb/configure" --prefix="$prefix" --host="$dep_host" --disable-shared --enable-static; make -j4; make install) >&2
    ;;
  *) printf 'Unsupported native dependency build target: %s\n' "$target" >&2;exit 1 ;;
esac
cmake -S "$FFF_AVR_DEPS/hidapi" -B "$build_dir/hidapi" "$@" \
  -DCMAKE_BUILD_TYPE=Release -DBUILD_SHARED_LIBS=OFF -DHIDAPI_BUILD_HIDTEST=OFF \
  -DHIDAPI_WITH_LIBUSB=ON -DHIDAPI_WITH_HIDRAW=OFF \
  -DCMAKE_INSTALL_PREFIX="$prefix" -DCMAKE_PREFIX_PATH="$prefix" >&2
cmake --build "$build_dir/hidapi" --parallel >&2
cmake --install "$build_dir/hidapi" >&2
# The pinned libftdi targets CMake 2.6, below CMake 4's policy floor.
cmake -S "$FFF_AVR_DEPS/libftdi" -B "$build_dir/libftdi" "$@" \
  -DCMAKE_POLICY_VERSION_MINIMUM=3.5 -DCMAKE_BUILD_TYPE=Release -DCMAKE_INSTALL_PREFIX="$prefix" \
  -DCMAKE_PREFIX_PATH="$prefix" -DSTATICLIBS=ON -DFTDIPP=OFF \
  -DPYTHON_BINDINGS=OFF -DFTDI_EEPROM=OFF -DEXAMPLES=OFF -DBUILD_TESTS=OFF >&2
cmake --build "$build_dir/libftdi" --target ftdi1-static --parallel >&2
mkdir -p "$prefix/include/libftdi1"
cp "$build_dir/libftdi/src/libftdi1.a" "$prefix/lib/libftdi1.a"
cp "$FFF_AVR_DEPS/libftdi/src/ftdi.h" "$prefix/include/libftdi1/ftdi.h"

set -- -S "$source_dir" -B "$build_dir" -DCMAKE_BUILD_TYPE=Release \
  -DFORCE_DISABLE_PYTHON_SUPPORT=ON -DCMAKE_DISABLE_FIND_PACKAGE_Git=ON \
  -DUSE_EXTERNAL_LIBS=OFF -DBUILD_DOC=OFF -DBUILD_SHARED_LIBS=OFF \
  -DHAVE_LIBELF=0 -DHAVE_LIBUSB=0 -DHAVE_LIBUSB_WIN32=0 -DHAVE_LIBFTDI=0 \
  -DHAVE_LIBREADLINE=0 -DHAVE_LIBSERIALPORT=0 \
  "-DCMAKE_PREFIX_PATH=$prefix" "-DCMAKE_C_FLAGS=$native_headers" \
  "-DHAVE_LIBUSB_1_0=$prefix/lib/libusb-1.0.a" "-DHAVE_LIBFTDI1=$prefix/lib/libftdi1.a"

case "$target" in
  *-apple-darwin)
    set -- "$@" "-DCMAKE_OSX_ARCHITECTURES=$dep_arch" -DCMAKE_OSX_DEPLOYMENT_TARGET=11.0 \
      "-DHAVE_LIBHIDAPI=$prefix/lib/libhidapi.a" \
      "-DCMAKE_EXE_LINKER_FLAGS=$macos_linker_flags"
    ;;
  *-unknown-linux-musl|*-unknown-linux-musleabihf)
    case "$target" in
      x86_64-*) FFF_ZIG_TARGET=x86_64-linux-musl; processor=x86_64 ;;
      aarch64-*) FFF_ZIG_TARGET=aarch64-linux-musl; processor=aarch64 ;;
      armv7-*) FFF_ZIG_TARGET=arm-linux-musleabihf; processor=armv7 ;;
      *) printf 'Unsupported AVRDUDE build target: %s\n' "$target" >&2; exit 1 ;;
    esac
    export FFF_ZIG_TARGET
    set -- "$@" -DCMAKE_SYSTEM_NAME=Linux "-DCMAKE_SYSTEM_PROCESSOR=$processor" \
      "-DCMAKE_C_COMPILER=$script_dir/zig-cc.sh" \
      "-DCMAKE_AR=$script_dir/zig-ar.sh" "-DCMAKE_RANLIB=$script_dir/zig-ranlib.sh" \
      "-DHAVE_LIBHIDAPI=$prefix/lib/libhidapi-libusb.a" \
      "-DCMAKE_EXE_LINKER_FLAGS=-static -s -pthread" \
      "-DCMAKE_C_STANDARD_LIBRARIES=$prefix/lib/libusb-1.0.a -lpthread"
    if [ "$processor" = armv7 ]; then
      set -- "$@" "-DCMAKE_C_FLAGS=-I$prefix/include -I$prefix/include/libusb-1.0 -mcpu=generic+v7a+vfp3"
    fi
    ;;
  *) printf 'Unsupported AVRDUDE build target: %s\n' "$target" >&2; exit 1 ;;
esac
if [ "$darwin_cross" = true ]; then
  set -- "$@" -DCMAKE_SYSTEM_NAME=Darwin "-DCMAKE_SYSTEM_PROCESSOR=$dep_arch" \
    "-DCMAKE_OSX_SYSROOT=$SDKROOT" "-DCMAKE_AR=$AR" "-DCMAKE_RANLIB=$RANLIB"
fi

cmake "$@" >&2
cmake --build "$build_dir" --config Release --target avrdude conf --parallel >&2
mkdir -p "$output_dir"
cp "$build_dir/src/avrdude" "$output_dir/avrdude"
cp "$build_dir/src/avrdude.conf" "$output_dir/avrdude.conf"
case "$target" in
  *-apple-darwin)
    if [ "$darwin_cross" = true ]; then
      rcodesign sign "$output_dir/avrdude" >&2
    else
      strip -x -S "$output_dir/avrdude"
      codesign --force --sign - "$output_dir/avrdude" >&2
    fi
    ;;
esac
