#!/bin/bash
# Build a local test DMG, even when the checkout lives in iCloud Drive.
# Usage: packaging/macos/build-local.sh [output.dmg]
set -euo pipefail

root="$(cd "$(dirname "$0")/../.." && pwd)"
staging="$(mktemp -d -t whatsapp-package)"
trap 'rm -rf "$staging"' EXIT
cd "$root"

CODESIGN_IDENTITY=- bash packaging/macos/build-app.sh
version=$(plutil -extract CFBundleShortVersionString raw "dist/Whatsapp Blood.app/Contents/Info.plist")
output="${1:-$root/dist/Whatsapp-Blood-$version-local-arm64.dmg}"
case "$output" in
    *.dmg) ;;
    *) echo "Output must be a .dmg path" >&2; exit 1 ;;
esac

# Signing must happen outside synced directories: File Provider can restore
# Finder metadata immediately after xattr clears it. The finished DMG is safe
# to copy back because its signed app stays enclosed in the disk image.
mkdir -p "$staging/input"
ditto --noextattr --noqtn "dist/Whatsapp Blood.app" "$staging/input/Whatsapp Blood.app"
codesign --verify --deep --strict "$staging/input/Whatsapp Blood.app"
cp blood/desktop/README.md LICENSE "$staging/input/"
ruby packaging/macos/dmg.rb "$staging/input" "$staging/local.dmg"
mkdir -p "$(dirname "$output")"
cp "$staging/local.dmg" "$output"
echo "Local test DMG (ad-hoc signed, not notarized): $output"
