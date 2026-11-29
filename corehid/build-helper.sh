#!/bin/sh
# CoreHID の helper (key-remapper-vhid.app) を Xcode を使わずにビルドする (署名はしない)。
#
#   ./corehid/build-helper.sh [出力ディレクトリ]   (既定: target/release)
#
# できた app は署名されていないので、そのままでは動かない。
# `sudo key-remapper install --sign` が、その Mac の証明書とプロビジョニングプロファイルで署名して入れる。
# CI (GitHub Release) もこのスクリプトで作る。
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
plutil -replace CFBundleShortVersionString -string "$version" "$app/Contents/Info.plist"
# 実行できる形にするためのアドホック署名 (install --sign で署名し直す)
codesign --force --sign - --identifier com.a-taquan.key-remapper "$app"
echo "built (unsigned): $app"
