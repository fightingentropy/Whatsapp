#!/bin/bash
# One local release build, with the optional installation on this Mac.
set -euo pipefail
cd "$(dirname "$0")/../.."
[[ $# -eq 0 || ( $# -eq 1 && $1 == --install ) ]] || exit 64
toolchain=$(awk -F '"' '/^channel[[:space:]]*=/ { print $2; exit }' rust-toolchain.toml)
bin=$(dirname "$(rustup which --toolchain "$toolchain" rustc)")
export PATH="$bin:$PATH" RUSTC="$bin/rustc" RUSTDOC="$bin/rustdoc"
version=$(awk -F '"' '/^version[[:space:]]*=/ {print $2;exit}' Cargo.toml)
if [[ ${1:-} == --install && -z ${CODESIGN_IDENTITY:-} ]]; then
    previous="$HOME/Applications/Whatsapp.app"
    codesign --verify --strict --deep "$previous"
    CODESIGN_IDENTITY=$(codesign -dvv "$previous" 2>&1 | sed -n 's/^Authority=\(Developer ID Application: .*\)$/\1/p')
    export CODESIGN_IDENTITY
    [[ -n $CODESIGN_IDENTITY ]] || { echo 'Set CODESIGN_IDENTITY to the existing Developer ID.' >&2; exit 1; }
fi
bash blood/scripts/build.sh release
bash blood/scripts/core.sh release
bash blood/scripts/core.sh fixture
scratch=$(mktemp -d -t whatsapp-build)
trap 'rm -rf "$scratch"' EXIT
LOCAL_SIGNATURE=1 bash packaging/macos/bundle.sh blood/dist/whatsapp "$scratch/Whatsapp.app" "$version" blood/dist/libwhatsapp_core.dylib
/usr/bin/python3 -IB scripts/install-blood.py --source "$scratch/Whatsapp.app" --dist "$@"
