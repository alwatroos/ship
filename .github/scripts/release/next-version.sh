#!/usr/bin/env bash
# Prints the next release version.
#
#   next-version.sh <current> <patch|minor|major|X.Y.Z[-pre]>
#
# A bump increments the semver core; `patch` on a prerelease drops the suffix (1.2.0-rc.1 -> 1.2.0).
# An exact version must be valid semver and greater than <current> by semver precedence.
# Exit 0 prints the version. Exit 1 prints `::error::...`.
set -eu
export LC_ALL=C

num='(0|[1-9][0-9]*)'
ident="(0|[1-9][0-9]*|[0-9]*[A-Za-z-][0-9A-Za-z-]*)"
semver_re="^$num\\.$num\\.$num(-($ident(\\.$ident)*))?\$"

fail() {
    echo "::error::$1"
    exit 1
}

# Sets `core` (X.Y.Z) and `pre` (suffix without the dash, may be empty) from a version.
split_version() {
    [[ $1 =~ $semver_re ]] || fail "'$1' is not X.Y.Z[-pre]"
    core="${BASH_REMATCH[1]}.${BASH_REMATCH[2]}.${BASH_REMATCH[3]}"
    pre="${BASH_REMATCH[5]:-}"
}

# Prints -1, 0 or 1 comparing two dot-separated numeric cores.
compare_core() {
    local -a a b
    local i
    IFS=. read -ra a <<<"$1"
    IFS=. read -ra b <<<"$2"
    for i in 0 1 2; do
        if ((a[i] > b[i])); then echo 1; return; fi
        if ((a[i] < b[i])); then echo -1; return; fi
    done
    echo 0
}

# Prints -1, 0 or 1 comparing two prerelease identifiers (numeric below ASCII).
compare_identifier() {
    local num='^[0-9]+$'
    if [[ $1 =~ $num && $2 =~ $num ]]; then
        if ((10#$1 > 10#$2)); then echo 1; elif ((10#$1 < 10#$2)); then echo -1; else echo 0; fi
    elif [[ $1 =~ $num ]]; then echo -1
    elif [[ $2 =~ $num ]]; then echo 1
    elif [[ $1 > $2 ]]; then echo 1
    elif [[ $1 < $2 ]]; then echo -1
    else echo 0
    fi
}

# Prints -1, 0 or 1 comparing two prerelease suffixes; no suffix beats any suffix.
compare_pre() {
    local -a a b
    local i r
    [[ -z $1 && -z $2 ]] && { echo 0; return; }
    [[ -z $1 ]] && { echo 1; return; }
    [[ -z $2 ]] && { echo -1; return; }
    IFS=. read -ra a <<<"$1"
    IFS=. read -ra b <<<"$2"
    for ((i = 0; i < ${#a[@]} && i < ${#b[@]}; i++)); do
        r=$(compare_identifier "${a[i]}" "${b[i]}")
        [[ $r != 0 ]] && { echo "$r"; return; }
    done
    compare_core "${#a[@]}.0.0" "${#b[@]}.0.0"
}

# Prints the bumped core of <current> for patch, minor or major.
bump() {
    local major minor patch
    IFS=. read -r major minor patch <<<"$core"
    case $1 in
        major) echo "$((major + 1)).0.0" ;;
        minor) echo "$major.$((minor + 1)).0" ;;
        patch) if [[ -n $pre ]]; then echo "$core"; else echo "$major.$minor.$((patch + 1))"; fi ;;
    esac
}

# Prints <exact> when it is valid and newer than <current>.
exact() {
    local cur_core=$core cur_pre=$pre r
    split_version "$1"
    r=$(compare_core "$core" "$cur_core")
    [[ $r != 0 ]] || r=$(compare_pre "$pre" "$cur_pre")
    [[ $r == 1 ]] || fail "version $1 is not greater than the current version"
    echo "$1"
}

main() {
    [[ $# -eq 2 ]] || fail "usage: next-version.sh <current> <bump-or-version>"
    split_version "$1"
    case $2 in
        patch | minor | major) bump "$2" ;;
        *) exact "$2" ;;
    esac
}

main "$@"
