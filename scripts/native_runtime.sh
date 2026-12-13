#!/bin/sh
# Resolve the native executable shipped with this exact plugin/package copy.
case "$0" in
  [A-Za-z]:\\*|\\\\*)
    # Git Bash may receive the original Windows path as $0.
    script_path=$(cygpath -u "$0") || exit 1
    HERE=${script_path%/*} ;;
  /*) HERE=${0%/*} ;;
  */*) HERE=$(CDPATH='' cd -- "${0%/*}" && pwd) || exit 1 ;;
  *) HERE=$PWD ;;
esac
. "$HERE/native_path.sh" || exit 1
resolve_native_binary || exit 1
if [ "${1:-}" = --path ]; then
  printf '%s\n' "$BINARY"
  exit 0
fi
[ "${1:-}" = --exec ] && shift
exec "$BINARY" "$@"
