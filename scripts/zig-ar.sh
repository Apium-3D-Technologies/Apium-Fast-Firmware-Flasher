#!/bin/sh
set -eu

exec "${FFF_ZIG:-zig}" ar "$@"
