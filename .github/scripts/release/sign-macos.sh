#!/usr/bin/env bash
# Signs (Developer ID, hardened runtime, timestamp) and notarizes the macOS release archives in place.
#
#   sign-macos.sh <archive>...
#
# Environment (all required): APPLE_CERTIFICATE_P12_BASE64 APPLE_CERTIFICATE_PASSWORD APPLE_API_KEY_P8_BASE64
# APPLE_API_KEY_ID APPLE_API_ISSUER_ID. Each archive is replaced by a signed one with the same name. A bare Mach-O
# cannot be stapled, so Gatekeeper checks the notarization ticket online.
#
# SECRETS: never add `set -x`. Secrets arrive only through the environment; the certificate and the API key live
# in a private temp dir and a temporary keychain, and the EXIT trap removes both.
set -eu
umask 077

work=''
keychain=''
saved_list=''

cleanup() {
    local rc=$?
    trap - EXIT
    if [[ -n $saved_list ]]; then
        # Word splitting is intended: the saved search list is a list of quoted paths.
        eval "security list-keychains -d user -s $saved_list" || true
    fi
    [[ -z $keychain ]] || security delete-keychain "$keychain" 2>/dev/null || true
    [[ -z $work ]] || rm -rf "$work"
    exit "$rc"
}
trap cleanup EXIT

# Creates the temp dir, decodes the certificate and the API key into it.
decode_secrets() {
    work=$(mktemp -d)
    printf '%s' "$APPLE_CERTIFICATE_P12_BASE64" | base64 --decode >"$work/cert.p12"
    printf '%s' "$APPLE_API_KEY_P8_BASE64" | base64 --decode >"$work/key.p8"
}

# Creates a temporary keychain holding the certificate and puts it on the user search list.
setup_keychain() {
    local password
    password=$(openssl rand -hex 24)
    keychain="$work/signing.keychain-db"
    saved_list=$(security list-keychains -d user | sed 's/^ *//')
    saved_list=$(printf '%s\n' "$saved_list" | tr '\n' ' ')
    security create-keychain -p "$password" "$keychain"
    security set-keychain-settings -lut 3600 "$keychain"
    security unlock-keychain -p "$password" "$keychain"
    security import "$work/cert.p12" -P "$APPLE_CERTIFICATE_PASSWORD" -t cert -f pkcs12 -k "$keychain" -T /usr/bin/codesign
    security set-key-partition-list -S apple-tool:,apple: -s -k "$password" "$keychain" >/dev/null
    eval "security list-keychains -d user -s $saved_list \"$keychain\""
}

# Prints the SHA-1 of the first Developer ID Application identity in the keychain.
find_identity() {
    local sha
    sha=$(security find-identity -v -p codesigning "$keychain" | awk '/Developer ID Application/ { print $2; exit }')
    [[ -n $sha ]] || { echo "::error::no Developer ID Application identity in the certificate" >&2; exit 1; }
    echo "$sha"
}

# Extracts one archive into <dir>, signs the binary and verifies the signature.
sign_archive() {
    local archive=$1 dir=$2 identity=$3
    mkdir -p "$dir"
    tar -xzf "$archive" -C "$dir"
    codesign --force --options runtime --timestamp --keychain "$keychain" --sign "$identity" "$dir/ship"
    codesign --verify --strict --verbose=2 "$dir/ship"
}

# Submits every signed binary to the notary service in one zip and fails unless it is accepted.
notarize() {
    local result id
    ditto -c -k "$work/notarize" "$work/notarize.zip"
    result=$(xcrun notarytool submit "$work/notarize.zip" --key "$work/key.p8" --key-id "$APPLE_API_KEY_ID" \
        --issuer "$APPLE_API_ISSUER_ID" --wait --timeout 30m --output-format json) || true
    [[ $(jq -r .status <<<"$result") == Accepted ]] && return 0
    id=$(jq -r .id <<<"$result")
    echo "::error::notarization was not accepted"
    echo "$result"
    xcrun notarytool log "$id" --key "$work/key.p8" --key-id "$APPLE_API_KEY_ID" --issuer "$APPLE_API_ISSUER_ID" || true
    exit 1
}

# Repacks the signed binary with LICENSE and README.md under the archive's own name.
repack() {
    local archive=$1 dir=$2
    tar -czf "$archive.new" -C "$dir" ship LICENSE README.md
    mv "$archive.new" "$archive"
}

# Signs every archive into <work>/a<N> and stages its binary for the single notarization submission.
sign_all() {
    local identity=$1 archive i=0
    shift
    mkdir -p "$work/notarize"
    for archive in "$@"; do
        i=$((i + 1))
        sign_archive "$archive" "$work/a$i" "$identity"
        cp "$work/a$i/ship" "$work/notarize/ship-$i"
    done
}

# Repacks every archive from its signed directory <work>/a<N>.
repack_all() {
    local archive i=0
    for archive in "$@"; do
        i=$((i + 1))
        repack "$archive" "$work/a$i"
    done
}

main() {
    [[ $# -gt 0 ]] || { echo "usage: sign-macos.sh <archive>..." >&2; exit 2; }
    decode_secrets
    setup_keychain
    sign_all "$(find_identity)" "$@"
    notarize
    repack_all "$@"
}

main "$@"
