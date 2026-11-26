#!/bin/sh
set -eu

exec "${AFK_ZIG:-zig}" ranlib "$@"
