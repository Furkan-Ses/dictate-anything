#!/bin/sh
# Downloads the prebuilt speech library for one target and checks it against sherpa-onnx.sha256.
# The sherpa-onnx-sys build script checks nothing, so CI hands it this file
# through SHERPA_ONNX_ARCHIVE_DIR.
# Usage: fetch-sherpa.sh <target> <folder>
set -eu
here=$(dirname "$0")
case $1 in
x86_64-unknown-linux-gnu) kind=linux-x64-static-lib ;;
aarch64-unknown-linux-gnu) kind=linux-aarch64-static-lib ;;
x86_64-apple-darwin) kind=osx-x64-static-lib ;;
aarch64-apple-darwin) kind=osx-arm64-static-lib ;;
x86_64-pc-windows-msvc) kind=win-x64-static-MT-Release-lib ;;
*) echo "no speech library for $1" >&2; exit 1 ;;
esac
version=$(tr -d '\r' <"$here/../Cargo.lock" | awk -F'"' '$0 == "name = \"sherpa-onnx-sys\"" { getline; print $2 }')
name=sherpa-onnx-v$version-$kind.tar.bz2
want=$(awk -v n="$name" '$2 == n { print $1 }' "$here/sherpa-onnx.sha256")
[ -n "$want" ] || { echo "add the SHA-256 of $name to packaging/sherpa-onnx.sha256" >&2; exit 1; }
mkdir -p "$2"
curl -fsSL --proto '=https' --proto-redir '=https' --retry 2 -o "$2/$name" \
    "https://github.com/k2-fsa/sherpa-onnx/releases/download/v$version/$name"
if command -v sha256sum >/dev/null 2>&1; then got=$(sha256sum <"$2/$name"); else got=$(shasum -a 256 <"$2/$name"); fi
[ "${got%% *}" = "$want" ] || { echo "checksum mismatch for $name (got ${got%% *})" >&2; rm -f "$2/$name"; exit 1; }
echo "verified $name"
