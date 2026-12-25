#!/bin/sh
# Sign a release with a Developer ID certificate and have Apple notarize it.
#
#   PROFILE=path/to/DeveloperID.provisionprofile NOTARY_PROFILE=name ./corehid/sign-release.sh DIR
#
# DIR holds key-remapper and key-remapper-vhid.app (ad-hoc signed, as built by `cargo build` + lipo and
# build-helper.sh). Both are replaced by the signed, notarized ones. What comes out installs on any Mac with a
# plain `sudo key-remapper install` (no certificate, no profile, no registered device on that Mac).
#
# Requirements (once per team):
#   - Apple has approved HID Virtual Device for distribution, and it is enabled on the App ID
#     com.a-taquan.key-remapper
#   - A Developer ID Application certificate in the keychain
#   - A Developer ID provisioning profile for that App ID and certificate (PROFILE)
#
# Environment:
#   PROFILE    the Developer ID provisioning profile (required)
#   IDENTITY   certificate name or hash (default: the first "Developer ID Application:" in the keychain)
#   Notary credentials, one of:
#     NOTARY_PROFILE                                  name saved by `xcrun notarytool store-credentials`
#     NOTARY_KEY, NOTARY_KEY_ID [, NOTARY_ISSUER]     App Store Connect API key (.p8 path, key ID, issuer ID)
#     NOTARY_APPLE_ID, NOTARY_PASSWORD, NOTARY_TEAM   Apple ID, app-specific password, team ID
#   NOTARIZE=0 skips notarization (to try out signing only; do not publish the result)
set -eu

dir="${1:?usage: sign-release.sh DIR (containing key-remapper and key-remapper-vhid.app)}"
dir="$(cd "$dir" && pwd)"
bin="$dir/key-remapper"
app="$dir/key-remapper-vhid.app"
PROFILE="${PROFILE:?set PROFILE to the Developer ID provisioning profile}"
IDENTITY="${IDENTITY:-Developer ID Application:}"
[ -x "$bin" ] || { echo "error: $bin not found" >&2; exit 1; }
[ -d "$app" ] || { echo "error: $app not found" >&2; exit 1; }

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
mkdir "$tmp/signed" "$tmp/payload"

# The same code as `install --sign`: signs both with the hardened runtime, embeds the profile in the helper,
# and launches the helper once to check that macOS accepts the profile and the entitlement
"$bin" __sign "$tmp/signed" "$bin" --helper "$app" --identity "$IDENTITY" --profile "$PROFILE"
mv "$tmp/signed/key-remapper" "$tmp/payload/"
[ -d "$tmp/signed/key-remapper-vhid.app" ] || { echo "error: the helper was not signed" >&2; exit 1; }
mv "$tmp/signed/key-remapper-vhid.app" "$tmp/payload/"

for f in "$tmp/payload/key-remapper" "$tmp/payload/key-remapper-vhid.app"; do
  codesign --verify --strict "$f"
  info="$(codesign -dvv "$f" 2>&1)"
  for want in "Authority=Developer ID Application:" "Timestamp=" "flags=0x10000(runtime)"; do
    case "$info" in
      *"$want"*) ;;
      *) echo "error: $(basename "$f"): the signature has no $want (is IDENTITY a Developer ID certificate?)" >&2; exit 1 ;;
    esac
  done
done
codesign -d --entitlements - "$tmp/payload/key-remapper-vhid.app" 2>/dev/null | grep -q hid.virtual.device \
  || { echo "error: com.apple.developer.hid.virtual.device is not in the helper signature" >&2; exit 1; }

if [ "${NOTARIZE:-1}" = 0 ]; then
  echo "warning: notarization skipped (NOTARIZE=0); do not publish this" >&2
else
  if [ -n "${NOTARY_PROFILE:-}" ]; then
    set -- --keychain-profile "$NOTARY_PROFILE"
  elif [ -n "${NOTARY_KEY:-}" ]; then
    set -- --key "$NOTARY_KEY" --key-id "${NOTARY_KEY_ID:?set NOTARY_KEY_ID}"
    [ -z "${NOTARY_ISSUER:-}" ] || set -- "$@" --issuer "$NOTARY_ISSUER"
  elif [ -n "${NOTARY_APPLE_ID:-}" ]; then
    set -- --apple-id "$NOTARY_APPLE_ID" --password "${NOTARY_PASSWORD:?set NOTARY_PASSWORD}" \
      --team-id "${NOTARY_TEAM:?set NOTARY_TEAM}"
  else
    echo "error: no notary credentials (set NOTARY_PROFILE, NOTARY_KEY..., or NOTARY_APPLE_ID...)" >&2
    exit 1
  fi
  ditto -c -k "$tmp/payload" "$tmp/notarize.zip"
  xcrun notarytool submit "$tmp/notarize.zip" "$@" --wait --output-format json > "$tmp/notary.json" || {
    cat "$tmp/notary.json" >&2
    exit 1
  }
  status="$(plutil -extract status raw -o - "$tmp/notary.json")"
  if [ "$status" != Accepted ]; then
    echo "error: notarization status: $status" >&2
    id="$(plutil -extract id raw -o - "$tmp/notary.json" || true)"
    [ -z "$id" ] || xcrun notarytool log "$id" "$@" >&2 || true
    exit 1
  fi
  # A ticket can be attached to the app bundle only; for the bare key-remapper binary Gatekeeper asks Apple online
  xcrun stapler staple "$tmp/payload/key-remapper-vhid.app"
  xcrun stapler validate "$tmp/payload/key-remapper-vhid.app"
  echo "notarized"
fi

rm -rf "$app"
ditto "$tmp/payload/key-remapper-vhid.app" "$app"
cp "$tmp/payload/key-remapper" "$bin"
"$bin" --version > /dev/null
echo "signed: $bin"
echo "signed: $app"
