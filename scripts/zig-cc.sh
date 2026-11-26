#!/bin/sh
set -eu

exec "${AFK_ZIG:-zig}" cc -target "${AFK_ZIG_TARGET:?Missing Zig target}" "$@"
