#!/usr/bin/env bash
# Builds a fake release tree for the installer tests, with the real release scripts.
#
# Usage: fake-release.sh <root> <binary> <target> <version|latest> [tamper]
#
# Writes the archive and SHA256SUMS to <root>/latest/download/ or
# <root>/download/v<version>/. With "tamper", every hash in SHA256SUMS becomes zeros.
set -eu

if [ "$#" -lt 4 ]; then
  echo "usage: $0 <root> <binary> <target> <version|latest> [tamper]" >&2
  exit 1
fi

here="$(cd "$(dirname "$0")" && pwd)"
repo="$(cd "$here/../../.." && pwd)"
binary="$(cd "$(dirname "$2")" && pwd)/$(basename "$2")"
mkdir -p "$1"
root="$(cd "$1" && pwd)"
target="$3"
version="$4"
tamper="${5:-}"

if [ "$version" = "latest" ]; then
  out="$root/latest/download"
else
  out="$root/download/v$version"
fi
mkdir -p "$out"

cd "$repo"
bash .github/scripts/release/package.sh "$target" "$binary" "$out" >/dev/null
bash .github/scripts/release/checksums.sh "$out"

if [ "$tamper" = "tamper" ]; then
  zeros="$(printf '0%.0s' $(seq 1 64))"
  sed -E "s/^[0-9a-f]{64}/$zeros/" "$out/SHA256SUMS" >"$out/SHA256SUMS.tmp"
  mv "$out/SHA256SUMS.tmp" "$out/SHA256SUMS"
fi
echo "fake release written to $out"
