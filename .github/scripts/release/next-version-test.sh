#!/usr/bin/env bash
# Table-driven tests of next-version.sh. Each row: current, bump-or-version, expected output
# (a version, or `ERR` when the script must exit 1).
set -eu

here=$(cd "$(dirname "$0")" && pwd)
failed=0

cases=(
    "0.1.0 patch 0.1.1"
    "0.1.9 minor 0.2.0"
    "1.2.3 major 2.0.0"
    "1.2.0-rc.1 patch 1.2.0"
    "1.2.0-rc.1 minor 1.3.0"
    "1.2.3 1.2.4 1.2.4"
    "1.2.3 2.0.0-rc.1 2.0.0-rc.1"
    "1.2.0-rc.1 1.2.0 1.2.0"
    "1.2.0-rc.1 1.2.0-rc.2 1.2.0-rc.2"
    "1.2.0-rc.2 1.2.0-rc.10 1.2.0-rc.10"
    "1.2.0-alpha 1.2.0-alpha.1 1.2.0-alpha.1"
    "1.2.0-1 1.2.0-alpha 1.2.0-alpha"
    "1.2.3 1.2.3 ERR"
    "1.2.3 1.2.2 ERR"
    "1.2.3 1.2.3-rc.1 ERR"
    "1.2.0-rc.2 1.2.0-rc.1 ERR"
    "1.2.0-rc.1 1.2.0-rc.1 ERR"
    "1.2.3 1.2 ERR"
    "1.2.3 v1.2.4 ERR"
    "1.2.3 garbage ERR"
    "1.2.3 1.08.0 ERR"
    "1.2.3 1.2.4-01 ERR"
    "1.2.3 1.2.4-rc.01 ERR"
    "1.2.3 1.2.4-0a 1.2.4-0a"
)

for row in "${cases[@]}"; do
    read -r current arg want <<<"$row"
    if got=$(bash "$here/next-version.sh" "$current" "$arg"); then :; else got=ERR; fi
    [[ $got == ERR || $got == "$want" ]] || got="got $got"
    if [[ $got == "$want" ]]; then
        echo "ok   $current $arg -> $want"
    else
        echo "FAIL $current $arg: want $want, $got"
        failed=1
    fi
done
exit "$failed"
