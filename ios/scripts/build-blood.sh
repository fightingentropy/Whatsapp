#!/bin/bash
# Static iOS libraries and their generated C headers require the LLVM backend.
set -euo pipefail
umask 077
cd "$(dirname "$0")/.."
root=$(pwd -P)
export PATH="$HOME/.blood/bin:/opt/homebrew/bin:/usr/local/go/bin:$PATH"
sdk=${BLOOD_ROOT:-$HOME/.blood/toolchains/v0.0.29}
std=${BLOOD_SOURCE:-$sdk/src}/std
[[ -x "$sdk/blood" && -f "$std/package.blood" && -d "$sdk/std-store" ]] || { echo "Install the anomalyco/blood SDK." >&2; exit 1; }
target="arm64-apple-ios${IPHONEOS_DEPLOYMENT_TARGET:-18.0}"
case "$PLATFORM_NAME" in
    iphoneos) ;;
    iphonesimulator) target="$target-simulator" ;;
    *) echo "Unsupported platform $PLATFORM_NAME" >&2; exit 2 ;;
esac
out="${PROJECT_TEMP_DIR:?}/Blood"
mkdir -p "$out"
tmp=$(mktemp -d "$out/.blood.XXXXXXXX")
trap 'rm -rf "$tmp"' EXIT
# Blood resolves packages inside a real workspace. Stage the source, leaving
# compiler, standard library store and object cache in their shared locations.
cp -R blood "$tmp/phone"
cp -R "$std" "$tmp/std"
(
    cd "$tmp"
    printf '%s\n' 'Workspace { members: ["std", "phone"] }' > workspace.blood
    export BLOOD_CPU=apple-a12 BLOOD_OFFLINE=1 BLOOD_STD_STORE="$sdk/std-store"
    export BLOOD_OBJ_CACHE="${XDG_CACHE_HOME:-$HOME/.cache}/blood/objs"
    unset SDKROOT MACOSX_DEPLOYMENT_TARGET
    BLOOD_TOOLCHAIN=local "$sdk/blood" build phone --emit staticlib --emit-header "$tmp/phone.h" \
        --target "$target" --release --opt 3 --lto off -o "$tmp/libphone.a"
)
for artifact in phone.h libphone.a; do
    if ! cmp -s "$tmp/$artifact" "$out/$artifact"; then mv -f "$tmp/$artifact" "$out/$artifact"; fi
done
bash "$root/../blood/scripts/build-ios-protocol.sh" "$PLATFORM_NAME" "$out"
resources="${TARGET_BUILD_DIR:?}/${UNLOCALIZED_RESOURCES_FOLDER_PATH:?}"
mkdir -p "$resources"
GOOS=ios GOARCH=arm64 CGO_ENABLED=1 GOWORK=off python3 ../blood/scripts/notices.py "$tmp/ThirdPartyNotices.txt"
cp "$tmp/ThirdPartyNotices.txt" "$resources/"
