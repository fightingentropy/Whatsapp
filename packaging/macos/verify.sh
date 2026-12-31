#!/bin/bash
# Verify the app that users receive inside a signed, notarized release DMG.
set -euo pipefail

dmg="$1"
temporary="$(mktemp -d)"
mount="$temporary/mount"
mkdir "$mount"
cleanup() {
    hdiutil detach "$mount" >/dev/null 2>&1 || true
    rmdir "$mount" "$temporary" 2>/dev/null || true
}
trap cleanup EXIT

xcrun stapler validate "$dmg"
hdiutil attach "$dmg" -readonly -nobrowse -mountpoint "$mount" >/dev/null
app="$mount/Whatsapp Blood.app"
codesign --verify --strict --deep "$app"
spctl --assess --type execute --verbose=2 "$app"
test "$(lipo -archs "$app/Contents/MacOS/whatsapp")" = "arm64"
test "$(plutil -extract CFBundleIdentifier raw "$app/Contents/Info.plist")" = org.erlin.whatsapp.blood
"$app/Contents/MacOS/whatsapp" --help >/dev/null
python3 -IB "$(dirname "$0")/../../blood/tests/standalone.py" "$app"
