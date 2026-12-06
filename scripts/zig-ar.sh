#!/bin/sh
set -eu

case "${FFF_ZIG_TARGET:-}" in
  *-macos.*) set -- --format=darwin "$@" ;;
esac

exec "${FFF_ZIG:-zig}" ar "$@"
