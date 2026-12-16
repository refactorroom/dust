#!/usr/bin/env bash
set -euo pipefail

cd "${1:-release-assets}"
archive=dust-x86_64-pc-windows-msvc.zip
stage=$(mktemp -d "$PWD/.package-wsl.XXXXXXXX")
trap 'rm -rf "$stage"' EXIT
unzip -p "$archive" dust.exe > "$stage/dust.exe"
test -s "$stage/dust.exe"
for arch in x86_64 aarch64; do
    file="$stage/helpers/$arch/dust"
    mkdir -p "$stage/helpers/$arch"
    tar -xOzf "dust-$arch-unknown-linux-gnu.tar.gz" dust > "$file"
    test -s "$file"
done
(
    cd "$stage/helpers"
    sha256sum x86_64/dust aarch64/dust > SHA256SUMS.txt
    sha256sum --check SHA256SUMS.txt
)
(
    cd "$stage"
    zip -q "$archive" dust.exe helpers/{x86_64,aarch64}/dust helpers/SHA256SUMS.txt
)
mv "$stage/$archive" "$archive"
