#!/bin/bash
# Verify the app that users receive inside a signed, notarized release DMG.
set -euo pipefail

dmg="$1"
temporary="$(mktemp -d)"
mount="$temporary/mount"
mkdir "$mount"
cleanup() {
    hdiutil detach "$mount" >/dev/null 2>&1 || true
    rm -f "$temporary/entitlements.plist"
    rmdir "$mount" "$temporary" 2>/dev/null || true
}
trap cleanup EXIT

xcrun stapler validate "$dmg"
hdiutil attach "$dmg" -readonly -nobrowse -mountpoint "$mount" >/dev/null
app="$mount/Whatsapp.app"
codesign --verify --strict --deep "$app"
spctl --assess --type execute --verbose=2 "$app"
test "$(lipo -archs "$app/Contents/MacOS/whatsapp")" = "arm64"
test "$(lipo -archs "$app/Contents/Frameworks/libwhatsapp_core.dylib")" = "arm64"
test ! -e "$app/Contents/Frameworks/libwhatsapp_fixture.dylib"
"$app/Contents/MacOS/whatsapp" --help >/dev/null
codesign --display --entitlements - --xml "$app" > "$temporary/entitlements.plist"

python3 - "$app/Contents/Info.plist" "$temporary/entitlements.plist" <<'PY'
import plistlib
import sys

with open(sys.argv[1], "rb") as source:
    info = plistlib.load(source)
with open(sys.argv[2], "rb") as source:
    entitlements = plistlib.load(source)
if not info.get("NSMicrophoneUsageDescription", "").strip():
    sys.exit("The release app is missing its microphone permission description")
if entitlements.get("com.apple.security.device.audio-input") is not True:
    sys.exit("The signed release app is missing its audio-input entitlement")
print("Verified microphone permission metadata in the signed arm64 app")
PY
