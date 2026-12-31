#!/bin/bash
# Build only the messaging adapter for an Apple Silicon device or simulator.
set -euo pipefail
[[ $# == 2 ]] || { echo "Usage: $0 <iphoneos|iphonesimulator> output-directory" >&2; exit 2; }
export PATH="/opt/homebrew/bin:/usr/local/go/bin:$PATH"
sdk=$1
minimum=${IPHONEOS_DEPLOYMENT_TARGET:-18.0}
[[ $minimum =~ ^[0-9]+(\.[0-9]+){0,2}$ ]] || exit 2
case "$sdk" in
    iphoneos) target=arm64-apple-ios$minimum ;;
    iphonesimulator) target=arm64-apple-ios$minimum-simulator ;;
    *) echo "Unsupported iOS SDK: $sdk" >&2; exit 2 ;;
esac
mkdir -p "$2"
out=$(cd "$2" && pwd -P)
tmp=$(mktemp -d "$out/.protocol.XXXXXXXX")
trap 'rm -rf "$tmp"' EXIT
cd "$(dirname "$0")/../protocol"
export GOOS=ios GOARCH=arm64 CGO_ENABLED=1 GOWORK=off
unset MACOSX_DEPLOYMENT_TARGET
SDKROOT=$(xcrun --sdk "$sdk" --show-sdk-path)
CC=$(xcrun --sdk "$sdk" --find clang)
export SDKROOT CC
export CGO_CFLAGS="-O2 -target $target -isysroot \"$SDKROOT\""
export CGO_LDFLAGS="-target $target -isysroot \"$SDKROOT\""
go build -buildmode=c-archive -buildvcs=false -mod=readonly -trimpath \
    -tags libsqlite3,sqlite_omit_load_extension -o "$tmp/libprotocol.a" .
lipo "$tmp/libprotocol.a" -verify_arch arm64
for artifact in libprotocol.a libprotocol.h; do
    [[ -s "$tmp/$artifact" && ! -L "$out/$artifact" && ! -d "$out/$artifact" ]]
    if ! cmp -s "$tmp/$artifact" "$out/$artifact"; then
        mv -f "$tmp/$artifact" "$out/$artifact"
    fi
done
