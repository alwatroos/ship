#!/usr/bin/env bash
# Writes <dir>/SHA256SUMS (sha256sum format, sorted) over the release archives in <dir>.
#
#   checksums.sh <dir>
set -eu

dir=${1:?usage: checksums.sh <dir>}
cd "$dir"

if command -v sha256sum >/dev/null 2>&1; then
    hash() { sha256sum "$@"; }
else
    hash() { shasum -a 256 "$@"; }
fi

files=$(find . -maxdepth 1 \( -name 'ship-*.tar.gz' -o -name 'ship-*.zip' \) -print | sed 's|^\./||' | LC_ALL=C sort)
[ -n "$files" ] || { echo "checksums.sh: no archives in $dir" >&2; exit 1; }
# shellcheck disable=SC2086
hash $files >SHA256SUMS
