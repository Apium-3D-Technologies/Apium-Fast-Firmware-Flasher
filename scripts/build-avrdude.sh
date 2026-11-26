#!/bin/sh
set -eu

source_dir=$1
build_dir=$2
output_dir=$3
target=$4
script_dir=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)

set -- -S "$source_dir" -B "$build_dir" -DCMAKE_BUILD_TYPE=Release \
  -DFORCE_DISABLE_PYTHON_SUPPORT=ON -DCMAKE_DISABLE_FIND_PACKAGE_Git=ON \
  -DUSE_EXTERNAL_LIBS=OFF -DBUILD_DOC=OFF -DBUILD_SHARED_LIBS=OFF \
  -DHAVE_LIBELF=0 -DHAVE_LIBUSB=0 -DHAVE_LIBUSB_1_0=0 -DHAVE_LIBUSB_WIN32=0 \
  -DHAVE_LIBHIDAPI=0 -DHAVE_LIBFTDI=0 -DHAVE_LIBFTDI1=0 \
  -DHAVE_LIBREADLINE=0 -DHAVE_LIBSERIALPORT=0

case "$target" in
  aarch64-apple-darwin)
    set -- "$@" -DCMAKE_OSX_ARCHITECTURES=arm64 -DCMAKE_OSX_DEPLOYMENT_TARGET=11.0
    ;;
  x86_64-apple-darwin)
    set -- "$@" -DCMAKE_OSX_ARCHITECTURES=x86_64 -DCMAKE_OSX_DEPLOYMENT_TARGET=11.0
    ;;
  *-unknown-linux-musl|*-unknown-linux-musleabihf)
    case "$target" in
      x86_64-*) AFK_ZIG_TARGET=x86_64-linux-musl; processor=x86_64 ;;
      aarch64-*) AFK_ZIG_TARGET=aarch64-linux-musl; processor=aarch64 ;;
      armv7-*) AFK_ZIG_TARGET=arm-linux-musleabihf; processor=armv7 ;;
      *) printf 'Unsupported AVRDUDE build target: %s\n' "$target" >&2; exit 1 ;;
    esac
    export AFK_ZIG_TARGET
    set -- "$@" -DCMAKE_SYSTEM_NAME=Linux "-DCMAKE_SYSTEM_PROCESSOR=$processor" \
      "-DCMAKE_C_COMPILER=$script_dir/zig-cc.sh" \
      "-DCMAKE_AR=$script_dir/zig-ar.sh" "-DCMAKE_RANLIB=$script_dir/zig-ranlib.sh" \
      "-DCMAKE_EXE_LINKER_FLAGS=-static -s"
    if [ "$processor" = armv7 ]; then
      set -- "$@" "-DCMAKE_C_FLAGS=-mcpu=generic+v7a+vfp3"
    fi
    ;;
  *) printf 'Unsupported AVRDUDE build target: %s\n' "$target" >&2; exit 1 ;;
esac

cmake "$@" >&2
cmake --build "$build_dir" --config Release --target avrdude conf --parallel >&2
mkdir -p "$output_dir"
cp "$build_dir/src/avrdude" "$output_dir/avrdude"
cp "$build_dir/src/avrdude.conf" "$output_dir/avrdude.conf"
case "$target" in
  *-apple-darwin)
    strip -x -S "$output_dir/avrdude"
    codesign --force --sign - "$output_dir/avrdude" >&2
    ;;
esac
