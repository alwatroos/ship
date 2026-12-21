#!/usr/bin/env bash
# Prints the `[package]` version from Cargo.toml (the first top-level `version = "..."` line).
#
#   cargo-version.sh      run from the repository root
set -eu

sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -n 1
