#!/bin/sh
# Build the CoreHID helper (key-remapper-vhid.app) without Xcode (does not sign it).
#
#   ./corehid/build-helper.sh [output directory]   (default: target/release)
#
# The resulting app is unsigned and will not run as is.
# `sudo key-remapper install --sign` signs it with that Mac's certificate and provisioning profile and installs it.
# CI (GitHub Release) also builds with this script.
set -eu

root="$(cd "$(dirname "$0")/.." && pwd)"
out="${1:-$root/target/release}"
app="$out/key-remapper-vhid.app"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

version="$(sed -n 's/^version = "\(.*\)"/\1/p' "$root/Cargo.toml" | head -1)"

for arch in arm64 x86_64; do
  swiftc -O -target "$arch-apple-macos15" "$root/corehid/main.swift" -o "$tmp/vhid-$arch"
done

rm -rf "$app"
mkdir -p "$app/Contents/MacOS"
lipo -create -output "$app/Contents/MacOS/key-remapper-vhid" "$tmp/vhid-arm64" "$tmp/vhid-x86_64"
cp "$root/corehid/Info.plist" "$app/Contents/Info.plist"
# The icon is what identifies the helper in System Settings, where it has to be allowed by hand
mkdir -p "$app/Contents/Resources"
cp "$root/corehid/AppIcon.icns" "$app/Contents/Resources/AppIcon.icns"
plutil -replace CFBundleShortVersionString -string "$version" "$app/Contents/Info.plist"
# Ad-hoc signature so it is runnable (install --sign re-signs it)
codesign --force --sign - --identifier com.a-taquan.key-remapper "$app"
echo "built (unsigned): $app"
