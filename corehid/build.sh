#!/bin/sh
# Build the CoreHID virtual device helper (key-remapper-vhid.app).
#
# Requirements:
#   - An Apple Developer Program team (TEAM)
#   - The App ID com.a-taquan.key-remapper has HID Virtual Device (development) assigned
#     and enabled under Capabilities
#   - This Mac is registered in the developer portal (xcodebuild registers it automatically)
#
#   TEAM=XXXXXXXXXX ./corehid/build.sh
#
# Uses Xcode automatic signing to obtain a development provisioning profile and sign. The resulting app
# is placed in target/release/ and copied along by sudo key-remapper install.
set -eu

cd "$(dirname "$0")"
TEAM="${TEAM:?set TEAM to your Apple Developer team ID}"
OUT="$(cd .. && pwd)/target/release"
DERIVED="$(cd .. && pwd)/target/corehid"

xcodebuild -project KeyRemapperVHID.xcodeproj -scheme key-remapper-vhid -configuration Release \
  -derivedDataPath "$DERIVED" DEVELOPMENT_TEAM="$TEAM" \
  -allowProvisioningUpdates -allowProvisioningDeviceRegistration -quiet build

mkdir -p "$OUT"
rm -rf "$OUT/key-remapper-vhid.app"
cp -R "$DERIVED/Build/Products/Release/key-remapper-vhid.app" "$OUT/"
codesign -d --entitlements - "$OUT/key-remapper-vhid.app" 2>/dev/null | grep -q hid.virtual.device \
  || { echo "warning: com.apple.developer.hid.virtual.device is not in the signature" >&2; exit 1; }
echo "built: $OUT/key-remapper-vhid.app"
