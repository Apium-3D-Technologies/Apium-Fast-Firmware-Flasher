#!/bin/sh
set -eu
exec zig c++ -target "${FFF_ZIG_TARGET:?Missing Zig target}" "$@"
