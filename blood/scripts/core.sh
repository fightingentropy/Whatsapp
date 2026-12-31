#!/bin/bash
# Build exactly one in-process desktop core. A fixture can never link a worker.
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd -P)
cd "$root/core"
case "${1:-release}" in
  release) args=(--release); src=release; name=libwhatsapp_core.dylib ;;
  fixture-release) args=(--release --features fixture); src=release; name=libwhatsapp_fixture_release.dylib ;;
  fixture) args=(--features fixture); src=debug; name=libwhatsapp_fixture.dylib ;;
  *) printf >&2 'usage: %s [release|fixture|fixture-release]\n' "$0"; exit 2 ;;
esac
# Match the installer even when another Rust installation precedes rustup.
toolchain=$(awk -F '"' '/^channel[[:space:]]*=/ { print $2; exit }' "$root/../rust-toolchain.toml")
bin=$(dirname "$(rustup which --toolchain "$toolchain" rustc)")
export PATH="$bin:$PATH" RUSTC="$bin/rustc" RUSTDOC="$bin/rustdoc"
export WHATSAPP_BLOOD_TEXT=1
export CARGO_TARGET_DIR="${WHATSAPP_BLOOD_CACHE:-$HOME/Library/Caches/org.erlin.whatsapp.blood}/core"
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-6}"
[[ $(uname -m) == arm64 && $(uname -s) == Darwin ]] || exit 1
[[ ! -L "$root/dist" && ! -L "$root/dist/$name" ]] || exit 1
# The pinned rust-objcopy also needs the toolchain LLVM library when
# invoked by Cargo directly, outside the rustup wrapper.
sysroot=$(rustc --print sysroot)
if [[ -f "$sysroot/lib/libLLVM.dylib" ]]; then
    export DYLD_FALLBACK_LIBRARY_PATH="$sysroot/lib${DYLD_FALLBACK_LIBRARY_PATH:+:$DYLD_FALLBACK_LIBRARY_PATH}"
fi
cargo build --offline --locked --quiet --target aarch64-apple-darwin "${args[@]}"
mkdir -p "$root/dist"
install -m 755 "$CARGO_TARGET_DIR/aarch64-apple-darwin/$src/libwhatsapp_core.dylib" "$root/dist/$name"
printf '%s\n' "$root/dist/$name"
