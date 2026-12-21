#!/usr/bin/env bash
# Checks that a release tag is `vX.Y.Z[-pre]` and equals the `[package]` version in Cargo.toml.
#
#   check-tag.sh <tag>      run from the repository root
#
# Exit 0 prints the version. Exit 1 prints `::error::...`.
set -eu

tag=${1:-}
if ! printf '%s\n' "$tag" | grep -Eq '^v[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$'; then
    echo "::error::Tag '$tag' is not vX.Y.Z[-prerelease]"
    exit 1
fi
version=$(bash "$(dirname "$0")/cargo-version.sh")
if [ "${tag#v}" != "$version" ]; then
    echo "::error::Tag $tag does not match the Cargo.toml version '$version'"
    exit 1
fi
echo "$version"
