# Shared POSIX resolver. On success BINARY is the executable in this package.
resolve_native_binary() {
  PLATFORM=$(uname -sm) || return 1
  case "$PLATFORM" in
    'Darwin arm64'|'Darwin aarch64') TARGET=darwin-arm64 ;;
    'Darwin x86_64') TARGET=darwin-x86_64 ;;
    'Linux aarch64'|'Linux arm64') TARGET=linux-aarch64 ;;
    'Linux x86_64') TARGET=linux-x86_64 ;;
    MINGW*' x86_64'|MSYS*' x86_64'|CYGWIN*' x86_64') TARGET=windows-x86_64 ;;
    *) printf 'kpopper: unsupported native platform: %s\n' "$PLATFORM" >&2; return 1 ;;
  esac
  BINARY="$HERE/runtime/$TARGET/kpop"
  [ "$TARGET" = windows-x86_64 ] && BINARY="$BINARY.exe"
  if [ ! -x "$BINARY" ]; then
    printf 'kpopper: native runtime is not installed for %s in this package.\n' "$TARGET" >&2
    if [ "$TARGET" = windows-x86_64 ]; then
      PACKAGE=$(cygpath -m "$HERE/..") || return 1
      VERSION=$(cat "$HERE/../VERSION") || return 1
      printf 'Install this active copy: pwsh -NoProfile -File "%s/install.ps1" -Version "%s" -PluginRoot "%s"\n' "$PACKAGE" "$VERSION" "$PACKAGE" >&2
    else
      printf 'Install this active copy: sh "%s/install_native.sh"\n' "$HERE" >&2
    fi
    return 1
  fi
  return 0
}
