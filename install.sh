#!/bin/sh
# Installs (or uninstalls) the ship CLI on macOS and Linux.
#
#   curl -fsSL https://raw.githubusercontent.com/alwatroos/ship/main/install.sh | sh
#   curl -fsSL .../install.sh | sh -s -- --version 0.1.0 --dir "$HOME/bin"
#
# The archive is verified against the release SHA256SUMS before anything is
# installed. No sudo is needed: the default directory is under $HOME.
set -eu

BASE_URL="${SHIP_INSTALL_BASE_URL:-https://github.com/alwatroos/ship/releases}"
VERSION="${SHIP_VERSION:-}"
INSTALL_DIR="${SHIP_INSTALL_DIR:-}"
UNINSTALL="${SHIP_UNINSTALL:-}"
WORK_DIR=""

usage() {
  cat <<'USAGE'
Usage: install.sh [--version X.Y.Z] [--dir PATH] [--uninstall]

  --version X.Y.Z  Install this version (default: latest). Env: SHIP_VERSION
  --dir PATH       Install directory (default: $HOME/.local/bin).
                   Env: SHIP_INSTALL_DIR
  --uninstall      Remove ship from the install directory. Env: SHIP_UNINSTALL=1
  -h, --help       Show this help

Env SHIP_INSTALL_BASE_URL overrides the releases base URL (used by tests).
USAGE
}

fail() {
  echo "error: $*" >&2
  exit 1
}

cleanup() {
  if [ -n "$WORK_DIR" ]; then
    rm -rf "$WORK_DIR"
  fi
}

parse_args() {
  while [ $# -gt 0 ]; do
    case "$1" in
      --version) [ $# -ge 2 ] || fail "--version needs a value"; VERSION="$2"; shift ;;
      --dir) [ $# -ge 2 ] || fail "--dir needs a value"; INSTALL_DIR="$2"; shift ;;
      --uninstall) UNINSTALL=1 ;;
      -h | --help) usage; exit 0 ;;
      *) usage >&2; fail "unknown argument: $1" ;;
    esac
    shift
  done
  VERSION="${VERSION#v}"
  INSTALL_DIR="${INSTALL_DIR:-${HOME:?HOME is not set}/.local/bin}"
}

# Prints the CPU architecture as arm64 or x86_64, seeing through Rosetta.
detect_arch() {
  arch="$(uname -m)"
  if [ "$(uname -s)" = "Darwin" ] && [ "$(sysctl -n sysctl.proc_translated 2>/dev/null || true)" = "1" ]; then
    arch="arm64"
  fi
  case "$arch" in
    x86_64 | amd64) echo "x86_64" ;;
    arm64 | aarch64) echo "arm64" ;;
    *) fail "unsupported architecture: $arch" ;;
  esac
}

# Prints the Rust target triple of this machine.
detect_target() {
  arch="$(detect_arch)"
  [ "$arch" = "arm64" ] && arch="aarch64"
  case "$(uname -s)" in
    Darwin) echo "$arch-apple-darwin" ;;
    Linux) echo "$arch-unknown-linux-musl" ;;
    *) fail "unsupported OS: $(uname -s) (use install.ps1 on Windows)" ;;
  esac
}

# Downloads URL ($1) to FILE ($2) with curl or wget.
fetch() {
  if command -v curl >/dev/null 2>&1; then
    curl -fsSL "$1" -o "$2"
  elif command -v wget >/dev/null 2>&1; then
    wget -qO "$2" "$1"
  else
    fail "curl or wget is required"
  fi
}

# Prints the URL of ASSET ($1) for the requested version.
asset_url() {
  if [ -n "$VERSION" ]; then
    echo "$BASE_URL/download/v$VERSION/$1"
  else
    echo "$BASE_URL/latest/download/$1"
  fi
}

# Prints the SHA-256 of FILE ($1).
sha256_of() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1" | cut -d ' ' -f 1
  else
    shasum -a 256 "$1" | cut -d ' ' -f 1
  fi
}

# Checks ASSET ($1) in WORK_DIR against the exact entry of SHA256SUMS.
verify() {
  expected="$(awk -v n="$1" '$2 == n { print tolower($1) }' "$WORK_DIR/SHA256SUMS")"
  [ -n "$expected" ] || fail "no checksum for $1 in SHA256SUMS"
  actual="$(sha256_of "$WORK_DIR/$1")"
  [ "$expected" = "$actual" ] || fail "checksum mismatch for $1 (expected $expected, got $actual)"
}

# Downloads the archive and SHA256SUMS for ASSET ($1) into WORK_DIR.
download() {
  url="$(asset_url "$1")"
  fetch "$url" "$WORK_DIR/$1" || fail "no release found at $url"
  fetch "$(asset_url SHA256SUMS)" "$WORK_DIR/SHA256SUMS" || fail "no release found at $(asset_url SHA256SUMS)"
}

# Extracts ASSET ($1) and moves the binary into INSTALL_DIR.
install_binary() {
  mkdir -p "$WORK_DIR/x" "$INSTALL_DIR"
  tar -xzf "$WORK_DIR/$1" -C "$WORK_DIR/x"
  [ -f "$WORK_DIR/x/ship" ] || fail "archive $1 does not contain ship"
  cp "$WORK_DIR/x/ship" "$INSTALL_DIR/.ship.tmp.$$"
  chmod 755 "$INSTALL_DIR/.ship.tmp.$$"
  mv -f "$INSTALL_DIR/.ship.tmp.$$" "$INSTALL_DIR/ship"
}

# Prints how to put INSTALL_DIR on PATH when it is not there yet.
path_hint() {
  case ":$PATH:" in
    *":$INSTALL_DIR:"*) ;;
    *)
      echo "$INSTALL_DIR is not on your PATH. Add this line to your shell profile:"
      echo "  export PATH=\"$INSTALL_DIR:\$PATH\""
      ;;
  esac
}

install_ship() {
  asset="ship-$(detect_target).tar.gz"
  WORK_DIR="$(mktemp -d)"
  download "$asset"
  verify "$asset"
  install_binary "$asset"
  installed="$("$INSTALL_DIR/ship" --version | cut -d ' ' -f 2)"
  echo "ship $installed installed to $INSTALL_DIR/ship"
  path_hint
}

uninstall_ship() {
  if [ -e "$INSTALL_DIR/ship" ]; then
    rm -f "$INSTALL_DIR/ship"
    echo "ship removed from $INSTALL_DIR"
  else
    echo "ship is not installed in $INSTALL_DIR"
  fi
}

main() {
  trap cleanup EXIT
  trap 'exit 1' INT TERM HUP
  parse_args "$@"
  if [ "$UNINSTALL" = "1" ]; then
    uninstall_ship
  else
    install_ship
  fi
}

main "$@"
