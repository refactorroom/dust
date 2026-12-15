#!/bin/sh
set -eu
icons=build/Dust.iconset
mkdir -p "$icons"
for px in 16 32 128 256 512; do
    sips -z "$px" "$px" macos/dust.png --out "$icons/icon_${px}x${px}.png" >/dev/null
    double=$((px * 2))
    sips -z "$double" "$double" macos/dust.png --out "$icons/icon_${px}x${px}@2x.png" >/dev/null
done
iconutil -c icns "$icons" -o "$1"
