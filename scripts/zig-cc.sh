#!/bin/sh
set -eu

exec "${FFF_ZIG:-zig}" cc -target "${FFF_ZIG_TARGET:?Missing Zig target}" "$@"
