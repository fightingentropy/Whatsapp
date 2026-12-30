#!/bin/bash
# Build Whatsapp.app from Blood and its linked-account library on macOS.
#
#   packaging/macos/bundle.sh <binary> <output.app> <version> <core.dylib>
#
# Set CODESIGN_IDENTITY to use a Developer ID. Otherwise, use the ad-hoc
# signature required on arm64.
#
# Generate the .icns from the committed 1024px PNG with macOS iconutil.
# Info.plist is next to this script.
set -euo pipefail

binary="$1"
app="$2"
version="$3"
core="$4"
sdk="${BLOOD_ROOT:-${DUNE_ROOT:-$HOME/.local/share/blood}}"
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ && $app == *.app && ! -e $app && ! -L $app ]]
[[ $(basename "$core") = libwhatsapp_core.dylib && $(lipo -archs "$core") = arm64 ]]
here="$(cd "$(dirname "$0")" && pwd)"

# Reject a universal or Intel input before touching the destination.
test "$(lipo -archs "$binary")" = arm64

frameworks="$app/Contents/Frameworks"
mkdir -p "$frameworks"
install -m 755 "$core" "$frameworks/libwhatsapp_core.dylib"
core="$frameworks/libwhatsapp_core.dylib"
install_name_tool -id @rpath/libwhatsapp_core.dylib "$core"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"

cp "$binary" "$app/Contents/MacOS/whatsapp"
chmod 755 "$app/Contents/MacOS/whatsapp"
sed "s/__VERSION__/$version/g" "$here/Info.plist" > "$app/Contents/Info.plist"
cp "$here/../../LICENSE" "$app/Contents/Resources/LICENSE"

for notice in LICENSE THIRD-PARTY-NOTICES.md UNICODE-LICENSE.txt; do
    cp "$sdk/$notice" "$app/Contents/Resources/Blood-$notice"
done
icon_temp="$(mktemp -d)"
trap 'rm -rf "$icon_temp"' EXIT
iconset="$icon_temp/whatsapp.iconset"
mkdir -p "$iconset"
# iconutil reads these base sizes and optional @2x versions. It ignores 64x64.
for size in 16 32 128 256 512; do
    sips -z $size $size "$here/icon-1024.png" --out "$iconset/icon_${size}x${size}.png" >/dev/null
    double=$((size * 2))
    sips -z $double $double "$here/icon-1024.png" --out "$iconset/icon_${size}x${size}@2x.png" >/dev/null
done
iconutil -c icns "$iconset" -o "$app/Contents/Resources/whatsapp.icns"

# Finder/iCloud metadata can be inherited from a local checkout or generated
# icon. Only the freshly built bundle is cleared; codesign rejects this metadata.
xattr -cr "$app"

# Attach the microphone entitlement before native-packages preserves it when
# replacing the ad-hoc signature with a hardened Developer ID signature.
identity="${CODESIGN_IDENTITY:--}"
flags=(--force --sign "$identity")
if [[ "$identity" != - ]]; then
    flags+=(--options runtime)
    if [[ ${LOCAL_SIGNATURE:-0} == 1 ]]; then flags+=(--timestamp=none); else flags+=(--timestamp); fi
fi
codesign "${flags[@]}" "$core"
codesign "${flags[@]}" --entitlements "$here/entitlements.plist" "$app"
codesign --verify --deep --strict "$app"
echo "$app"
