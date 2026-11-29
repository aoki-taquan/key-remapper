#!/bin/sh
# CoreHID の仮想デバイス helper (key-remapper-vhid.app) をビルドする。
#
# 必要なもの:
#   - Apple Developer Program のチーム (TEAM)
#   - App ID com.a-taquan.key-remapper に HID Virtual Device (development) が割り当て済みで、
#     Capabilities で有効になっていること
#   - この Mac がポータルに登録されていること (xcodebuild が自動で登録する)
#
#   TEAM=XXXXXXXXXX ./corehid/build.sh
#
# Xcode の自動署名で開発用プロファイルを取得して署名する。できた app は
# target/release/ に置かれ、sudo key-remapper install で一緒にコピーされる。
set -eu

cd "$(dirname "$0")"
TEAM="${TEAM:?Apple Developer のチーム ID を TEAM に指定してください}"
OUT="$(cd .. && pwd)/target/release"
DERIVED="$(cd .. && pwd)/target/corehid"

xcodebuild -project KeyRemapperVHID.xcodeproj -scheme key-remapper-vhid -configuration Release \
  -derivedDataPath "$DERIVED" DEVELOPMENT_TEAM="$TEAM" \
  -allowProvisioningUpdates -allowProvisioningDeviceRegistration -quiet build

mkdir -p "$OUT"
rm -rf "$OUT/key-remapper-vhid.app"
cp -R "$DERIVED/Build/Products/Release/key-remapper-vhid.app" "$OUT/"
codesign -d --entitlements - "$OUT/key-remapper-vhid.app" 2>/dev/null | grep -q hid.virtual.device \
  || { echo "警告: com.apple.developer.hid.virtual.device が署名に入っていません" >&2; exit 1; }
echo "built: $OUT/key-remapper-vhid.app"
