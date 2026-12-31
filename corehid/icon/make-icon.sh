#!/bin/sh
# Regenerate corehid/AppIcon.icns from make-icon.swift. Needed only when the icon changes.
set -eu
here="$(cd "$(dirname "$0")" && pwd)"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

swiftc -O "$here/make-icon.swift" -o "$tmp/make-icon"
mkdir "$tmp/png" "$tmp/AppIcon.iconset"
"$tmp/make-icon" "$tmp/png"
for size in 16 32 128 256 512; do
  cp "$tmp/png/icon_$size.png" "$tmp/AppIcon.iconset/icon_${size}x${size}.png"
  cp "$tmp/png/icon_$((size * 2)).png" "$tmp/AppIcon.iconset/icon_${size}x${size}@2x.png"
done
iconutil -c icns -o "$here/../AppIcon.icns" "$tmp/AppIcon.iconset"
cp "$tmp/png/icon_256.png" "${1:-/dev/null}" 2>/dev/null || true
echo "wrote: $here/../AppIcon.icns"
