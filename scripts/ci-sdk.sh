#!/bin/bash
# Fetch Anomaly's compiler and the matching std and pkg source trees.
set -euo pipefail
: "${RUNNER_TEMP:?}" "${GITHUB_ENV:?}" "${GITHUB_PATH:?}"
version=0.0.29
commit=e81cbcb1b714fe58b5f7105029795fb684385674
case "$(uname -s)-$(uname -m)" in
    Darwin-arm64)
        platform=macos-arm64
        digest=f9d08c66232ecf20ac9b57653e9556fd1f21e956e72cae2ba7cf829e303e7e86 ;;
    Linux-x86_64)
        platform=linux-x86_64
        digest=9b79537d6096747979ea1d63d92a14aacd4a041ab8e1b4c6e8e74329ab421083 ;;
    *) echo 'Unsupported Blood toolchain host' >&2; exit 1 ;;
esac
root=$(mktemp -d "$RUNNER_TEMP/blood-sdk.XXXXXXXX")
cd "$root"
fetch() {
    curl --fail --silent --show-error --location --proto '=https' --proto-redir '=https' \
        --retry 3 --output "$1" -- "$2"
    printf '%s  %s\n' "$3" "$1" | shasum -a 256 -c -
}
fetch sdk.tgz "https://github.com/anomalyco/blood/releases/download/v$version/blood-$version-$platform.tar.gz" "$digest"
fetch src.tgz "https://codeload.github.com/anomalyco/blood/tar.gz/$commit" \
    90adacb565a097a8334c38196e44e5acce0dad83fdae1f8d8205342981e063e9
mkdir -p sdk/src
tar -xzf sdk.tgz -C sdk
tar -xzf src.tgz -C sdk/src --strip-components=1 "blood-$commit/std" "blood-$commit/pkg"
[[ -x sdk/blood && -s sdk/std-store/sysroot.k2 && -s sdk/src/std/package.blood && -s sdk/src/pkg/ui/package.blood ]] || {
    echo "Incomplete Blood toolchain or library sources" >&2
    exit 1
}
[[ $(BLOOD_TOOLCHAIN=local sdk/blood version) == "blood $version "* ]] || {
    echo "Unexpected Blood release" >&2
    exit 1
}
printf '%s/sdk\n' "$root" >> "$GITHUB_PATH"
printf 'BLOOD_ROOT=%s/sdk\nBLOOD_SOURCE=%s/sdk/src\nBLOOD_TOOLCHAIN=local\n' "$root" "$root" >> "$GITHUB_ENV"
