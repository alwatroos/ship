#!/bin/sh
# Scenario tests for install.sh against a fake release server.
#
# Usage: test-install-sh.sh <base-url>
# <base-url>/good has latest/, <base-url>/pinned has only download/v1.2.3,
# <base-url>/bad has latest/ with tampered checksums (see fake-release.sh).
set -eu

BASE="${1:?usage: test-install-sh.sh <base-url>}"
INSTALLER="$(cd "$(dirname "$0")/../../.." && pwd)/install.sh"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT
unset SHIP_VERSION SHIP_INSTALL_DIR SHIP_UNINSTALL
STATUS=0
OUT=""

fail() {
  echo "FAIL: $*" >&2
  echo "--- output ---" >&2
  echo "$OUT" >&2
  exit 1
}

# Runs the installer against <tree> ($1) with the remaining args; sets OUT and STATUS.
run_install() {
  tree="$1"
  shift
  OUT="$(SHIP_INSTALL_BASE_URL="$BASE/$tree" sh "$INSTALLER" "$@" 2>&1)" && STATUS=0 || STATUS=$?
}

new_dir() {
  mktemp -d "$TMP/install.XXXXXX"
}

expect_status() {
  [ "$STATUS" -eq "$1" ] || fail "expected exit $1, got $STATUS"
}

expect_output() {
  case "$OUT" in
    *"$1"*) ;;
    *) fail "output does not contain: $1" ;;
  esac
}

expect_file() {
  [ -x "$1" ] || fail "missing executable: $1"
}

scenario_latest() {
  dir="$(new_dir)"
  run_install good --dir "$dir"
  expect_status 0
  expect_file "$dir/ship"
  "$dir/ship" --version | grep -q '^ship ' || fail "ship --version did not run"
  expect_output "installed to $dir/ship"
  expect_output "export PATH="
}

scenario_pinned() {
  dir="$(new_dir)"
  run_install pinned --version 1.2.3 --dir "$dir"
  expect_status 0
  expect_file "$dir/ship"
}

scenario_bad_checksum() {
  dir="$(new_dir)"
  run_install bad --dir "$dir"
  expect_status 1
  expect_output "checksum mismatch"
  [ -z "$(ls -A "$dir")" ] || fail "install dir is not empty after a refused install"
}

scenario_uninstall() {
  dir="$(new_dir)"
  run_install good --dir "$dir"
  run_install good --dir "$dir" --uninstall
  expect_status 0
  [ ! -e "$dir/ship" ] || fail "binary still present after uninstall"
  run_install good --dir "$dir" --uninstall
  expect_status 0
}

for scenario in scenario_latest scenario_pinned scenario_bad_checksum scenario_uninstall; do
  "$scenario"
  echo "ok: $scenario"
done
