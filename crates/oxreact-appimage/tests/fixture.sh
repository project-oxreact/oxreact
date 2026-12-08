#!/bin/sh
# SPDX-License-Identifier: MIT
case "$1" in
  wait) printf '%s\n' "$APPDIR" > "$READY"; exec sleep 30 ;;
esac
printf '%s\n' "$APPIMAGE" "$APPDIR" "$ARGV0" "$@"
cat
echo 'app stderr' >&2
exit 23
