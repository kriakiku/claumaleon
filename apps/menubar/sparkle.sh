#!/usr/bin/env bash
# Sparkle's command-line tools (generate_keys, sign_update), downloaded once into
# apps/menubar/build/sparkle and checked against a pinned SHA-256.
#
#   sparkle.sh path                 prints the tools directory
#   sparkle.sh public-key           the update signing key's public half (creates the key pair in
#                                   the login Keychain on first use)
#   sparkle.sh export-key           the private key, for the SPARKLE_ED_PRIVATE_KEY secret of CI:
#                                   sparkle.sh export-key | gh secret set SPARKLE_ED_PRIVATE_KEY
#   sparkle.sh sign <file>          sparkle:edSignature="…" length="…" for an update, with the key
#                                   from $SPARKLE_ED_PRIVATE_KEY (CI) or the login Keychain
set -euo pipefail
caller=$PWD
cd "$(dirname "$0")"

version=2.10.1
sha256=1a856d2a9edb8e628de88121d7be04cf0e2167f8641650b78fca00b14244cf27
dir=build/sparkle
# The Keychain account of the key pair, so it never mixes with Sparkle keys of other apps.
account=dev.kriakiku.claumaleon

tools() {
    if [ ! -x "$dir/bin/sign_update" ]; then
        mkdir -p "$dir"
        local archive="$dir/Sparkle-$version.tar.xz"
        curl -fsSL -o "$archive" \
            "https://github.com/sparkle-project/Sparkle/releases/download/$version/Sparkle-$version.tar.xz"
        echo "$sha256  $archive" | shasum -a 256 -c - >/dev/null
        tar -xJf "$archive" -C "$dir"
    fi
    echo "$PWD/$dir/bin"
}

case "${1:-}" in
    path) tools ;;
    public-key)
        bin=$(tools)
        if ! "$bin/generate_keys" --account "$account" -p >/dev/null 2>&1; then
            "$bin/generate_keys" --account "$account" >/dev/null
        fi
        "$bin/generate_keys" --account "$account" -p
        ;;
    export-key)
        bin=$(tools)
        tmp=$(mktemp -d)
        trap 'rm -rf "$tmp"' EXIT
        "$bin/generate_keys" --account "$account" -x "$tmp/key" >/dev/null
        cat "$tmp/key"
        ;;
    sign)
        bin=$(tools)
        file=$2
        case $file in /*) ;; *) file="$caller/$file" ;; esac
        if [ -n "${SPARKLE_ED_PRIVATE_KEY:-}" ]; then
            printf '%s' "$SPARKLE_ED_PRIVATE_KEY" | "$bin/sign_update" --ed-key-file - "$file"
        else
            "$bin/sign_update" --account "$account" "$file"
        fi
        ;;
    *)
        sed -n '2,12p' "$0" | sed 's/^# \{0,1\}//'
        exit 2
        ;;
esac
