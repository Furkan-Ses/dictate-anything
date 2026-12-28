#!/bin/sh
# Installs the dictate command from a GitHub release. No sudo, safe to run again.
#
#   curl -fsSL https://raw.githubusercontent.com/Furkan-Ses/dictate-anything/main/install.sh | sh
#   curl -fsSL .../install.sh | sh -s -- --engine local --language en
#
# Arguments are passed to `dictate setup`.
# DICTATE_VERSION      install this version (for example 0.1.0) instead of the latest
# DICTATE_INSTALL_DIR  install here instead of ~/.local/bin
# DICTATE_BASE_URL     download from another releases address
set -eu

fail() {
    printf 'error: %s\n' "$1" >&2
    exit 1
}

fetch() {
    curl -fsSL --retry 2 -o "$2" "$1" ||
        fail "cannot download $1 (check your connection and that this release exists)"
}

main() {
    [ "${1-}" = "--" ] && shift
    base=${DICTATE_BASE_URL:-https://github.com/Furkan-Ses/dictate-anything/releases}
    dir=${DICTATE_INSTALL_DIR:-$HOME/.local/bin}

    case "$(uname -s)" in
    Linux) os=unknown-linux-gnu ;;
    Darwin) os=apple-darwin ;;
    *) fail "unsupported system $(uname -s); on Windows use install.ps1" ;;
    esac
    case "$(uname -m)" in
    x86_64 | amd64) arch=x86_64 ;;
    aarch64 | arm64) arch=aarch64 ;;
    *) fail "unsupported processor $(uname -m); build from source, see docs/install.md" ;;
    esac
    target=$arch-$os

    for tool in curl tar awk; do
        command -v "$tool" >/dev/null 2>&1 || fail "$tool is missing; install it and run this again"
    done
    if command -v sha256sum >/dev/null 2>&1; then
        sum="sha256sum"
    elif command -v shasum >/dev/null 2>&1; then
        sum="shasum -a 256"
    else
        fail "sha256sum or shasum is needed to verify the download"
    fi

    if [ -n "${DICTATE_VERSION-}" ]; then
        url=$base/download/v${DICTATE_VERSION#v}
    else
        url=$base/latest/download
    fi

    tmp=$(mktemp -d)
    trap 'rm -rf "$tmp"' EXIT
    fetch "$url/SHA256SUMS" "$tmp/SHA256SUMS"
    line=$(awk -v end="-$target.tar.gz" \
        'index($2, end) && substr($2, length($2) - length(end) + 1) == end { print $1, $2; exit }' \
        "$tmp/SHA256SUMS")
    [ -n "$line" ] || fail "this release has no build for $target"
    want=${line%% *}
    name=${line#* }
    name=${name#\*}
    case "$name" in */*) fail "unexpected file name in SHA256SUMS: $name" ;; esac

    echo "Downloading $name"
    fetch "$url/$name" "$tmp/$name"
    got=$($sum "$tmp/$name" | awk '{print $1}')
    [ "$got" = "$want" ] ||
        fail "checksum mismatch for $name (expected $want, got $got); nothing was installed"

    mkdir "$tmp/files"
    tar -xzf "$tmp/$name" -C "$tmp/files"
    [ -f "$tmp/files/dictate" ] || fail "the archive has no dictate program"
    mkdir -p "$dir"
    for file in "$tmp/files/dictate" "$tmp/files/"*.so* "$tmp/files/"*.dylib; do
        [ -f "$file" ] || continue
        # Rename over the old file, so a running copy is not disturbed.
        cp "$file" "$dir/.new.$$"
        chmod 755 "$dir/.new.$$"
        mv -f "$dir/.new.$$" "$dir/${file##*/}"
    done
    "$dir/dictate" --version ||
        fail "$dir/dictate does not start on this system; see docs/troubleshooting.md"
    echo "Installed to $dir/dictate"

    command=dictate
    case ":$PATH:" in
    *":$dir:"*) ;;
    *)
        command=$dir/dictate
        echo "$dir is not on your PATH. Add this line to your shell profile:"
        echo "  export PATH=\"$dir:\$PATH\""
        ;;
    esac

    if [ $# -gt 0 ]; then
        "$dir/dictate" setup "$@"
    else
        echo "Next, choose an engine and language, for example:"
        echo "  $command setup --engine local --language en"
    fi
}

main "$@"
