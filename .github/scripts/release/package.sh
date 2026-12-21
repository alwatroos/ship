#!/usr/bin/env bash
# Packs a built binary into a release archive and prints the archive path.
#
#   package.sh <target> <binary-path> <out-dir>      run from the repository root
#
# A `*windows*` target gives ship-<target>.zip, any other target ship-<target>.tar.gz. The archive root holds
# the binary, LICENSE and README.md, with no subdirectory.
set -eu

target=${1:?usage: package.sh <target> <binary-path> <out-dir>}
binary=${2:?usage: package.sh <target> <binary-path> <out-dir>}
out=${3:?usage: package.sh <target> <binary-path> <out-dir>}

stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
mkdir -p "$out"
out=$(cd "$out" && pwd)

case $target in
    *windows*) name=ship.exe ;;
    *) name=ship ;;
esac
cp "$binary" "$stage/$name"
cp LICENSE README.md "$stage/"
chmod 755 "$stage/$name"

if [ "$name" = ship.exe ]; then
    archive="$out/ship-$target.zip"
    rm -f "$archive"
    if command -v 7z >/dev/null 2>&1; then
        (cd "$stage" && 7z a -tzip "$archive" "$name" LICENSE README.md >/dev/null)
    else
        zip -j -q "$archive" "$stage/$name" "$stage/LICENSE" "$stage/README.md"
    fi
else
    archive="$out/ship-$target.tar.gz"
    tar -czf "$archive" -C "$stage" "$name" LICENSE README.md
fi
echo "$archive"
