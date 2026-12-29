#!/bin/bash
# Offline Blood Dune build for Apple Silicon. The desktop core is built separately.
set -euo pipefail
umask 077
fail() { printf '%s\n' "$*" >&2; exit 1; }
usage() { fail "Usage: $0 [dev|release|check|stage]"; }
mode=${1:-dev}
case "$mode" in
    dev)     flags=(--dev); binary=whatsapp-dev ;;
    release) flags=(--release --opt 3); binary=whatsapp ;;
    check|stage) [[ $# == 1 ]] || usage ;;
    *) usage ;;
esac
[[ $# -lt 2 ]] || usage
[[ $(uname -s) == Darwin && $(uname -m) == arm64 ]] || fail "Run natively on Apple Silicon."

project=$(cd "$(dirname "$0")/.." && pwd -P)
sdk=$(cd "${DUNE_ROOT:-$HOME/.local/share/blood-dune}" && pwd -P) || fail "Set DUNE_ROOT to the Dune SDK."
source_tree=$(cd "${DUNE_SOURCE:-$sdk/src}" && pwd -P) || fail "Set DUNE_SOURCE to Blood's src directory."
[[ -x $sdk/blood && -d $sdk/std-store && -d $sdk/stdlib-objects ]] || fail "Incomplete SDK in $sdk"
[[ -f $source_tree/std/package.blood && -f $source_tree/pkg/ui/package.blood ]] || fail "Missing std or pkg/ui in $source_tree"

# Scope writable state by checkout and SDK revision. Never rsync directly into
# the supplied cache directory, the source checkout or the shared toolchain.
base=${WHATSAPP_DUNE_CACHE:-$HOME/Library/Caches/org.erlin.whatsapp.dune}
[[ $base == /* && $base != / && $base/ != */../* ]] || fail "Choose an absolute cache directory."
ancestor=$base
while [[ ! -e $ancestor ]]; do ancestor=${ancestor%/*}; ancestor=${ancestor:-/}; done
ancestor=$(cd "$ancestor" && pwd -P)
for protected in "$project" "$project/.." "$sdk" "$source_tree"; do
    [[ -d $protected ]] || continue
    protected=$(cd "$protected" && pwd -P)
    [[ $ancestor/ != "$protected/"* ]] || fail "Keep the build cache outside $protected"
done
export BLOOD_CPU=apple-m1
key=$(printf '%s\n' "$BLOOD_CPU" "$project" "$sdk" "$source_tree" "$(stat -f '%i:%m:%z' "$sdk/blood")" | cksum)
cache="$base/whatsapp-${key%% *}"
work="$cache/workspace"
[[ ! -L $cache && ! -L $work ]] || fail "Cache symlinks are unsupported."
mkdir -p "$cache"
mkdir "$cache/building" 2>/dev/null || fail "Cache busy. Check for a running build in $cache"
trap 'rmdir "$cache/building"' EXIT

# APFS clones keep the SDK read-only and give each build its own writable cache.
seed_cache() {
    [[ ! -L $2 ]] || fail "Unexpected symlink at $2"
    if [[ ! -d $2 ]]; then
        local scratch
        scratch=$(mktemp -d "$cache/seed.XXXXXXXX")
        cp -cR "$1" "$scratch/files" || { mkdir -p "$scratch/files"; cp -R "$1/." "$scratch/files/"; }
        mv "$scratch/files" "$2"
        rmdir "$scratch"
    fi
}
seed_cache "$sdk/std-store" "$cache/std-store"
# Do not seed the native object cache with a different microarchitecture.
mkdir -p "$cache/objects"
for path in "$work"/{pkg,whatsapp,workspace.blood}; do
    [[ ! -L $path ]] || fail "Unexpected symlink at $path"
done
mkdir -p "$cache"/{home,tmp,cache} "$work"/{pkg,whatsapp}
# Explicit members keep unrelated Blood packages out of the workspace scan.
manifest='Workspace { members: ["std", "pkg/abi", "pkg/color", "pkg/gpu", "pkg/motion", "pkg/verify", "pkg/ui", "pkg/ui/authority", "pkg/ui/doc", "pkg/ui/handoff", "pkg/ui/render_plan", "pkg/ui/tokens", "whatsapp"] }'
printf '%s\n' "$manifest" | cmp -s - "$work/workspace.blood" || printf '%s\n' "$manifest" > "$work/workspace.blood"
# Walk the immutable inputs once on hot builds. Checking ctime also catches
# removals, renames and same-second edits with a preserved modification time.
packages=("$source_tree/pkg"/{abi,color,gpu,motion,verify,ui})
stamp="$cache/dependencies"
changed=1
if [[ -f $stamp && -f $work/std/package.blood && -f $work/pkg/ui/package.blood ]]; then
    changed=$(find "$source_tree/std" "${packages[@]}" -cnewer "$stamp" -print -quit)
fi
if [[ -n $changed ]]; then
    touch "$stamp.next"
    if [[ -e $work/std ]] || ! cp -cR "$source_tree/std" "$work/"; then
        rsync -rtc --delete "$source_tree/std" "$work/"
    fi
    if [[ -e $work/pkg/ui ]] || ! cp -cR "${packages[@]}" "$work/pkg/"; then
        rsync -rtc --delete "${packages[@]}" "$work/pkg/"
    fi
    mv "$stamp.next" "$stamp"
fi
# Compare file contents even for edits made in the same second.
rsync -rtc --delete --exclude=/native/AgentVersion.h "$project"/{package.blood,src,native} "$work/whatsapp/"
version=$(awk -F'"' '/^version = / {print $2; exit}' "$project/core/Cargo.toml")
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || fail "Invalid release version."
header="$work/whatsapp/native/AgentVersion.h"
[[ ! -L $header ]] || fail "Unexpected version header symlink."
printf '#define WA_AGENT_VERSION "%s"\n' "$version" | cmp -s - "$header" ||
    printf '#define WA_AGENT_VERSION "%s"\n' "$version" > "$header"
if [[ $mode == stage ]]; then printf '%s\n' "$work"; exit 0; fi

export PATH="/opt/homebrew/opt/llvm/bin:/opt/homebrew/bin:$PATH"
export HOME="$cache/home" TMPDIR="$cache/tmp/" XDG_CACHE_HOME="$cache/cache"
export BLOOD_STD_STORE="$cache/std-store" BLOOD_OBJ_CACHE="$cache/objects"
export BLOOD_OFFLINE=1 BLOOD_JOBS="${BLOOD_JOBS:-7}"
unset BLOOD_DB BLOOD_DAEMON BLOOD_ONESHOT BLOOD_MACHO_MEMORY BLOOD_DIRECT_LD BLOOD_RELEASE_CC
SDKROOT=$(xcrun --sdk macosx --show-sdk-path)
BLOOD_CC=$(xcrun --find clang)
export SDKROOT BLOOD_CC
cd "$work"
if [[ $mode == check ]]; then "$sdk/blood" check whatsapp/src/; exit 0; fi
[[ ! -L $project/dist && ! -L $project/dist/$binary ]] || fail "Refusing to follow an output symlink."
mkdir -p "$project/dist"
output="$project/dist/$binary"

# Reuse an unchanged executable only within this private workspace. Hash the
# exact staged sources, build flags, tool identities and published binary.
# The dependency stamp is replaced on every std or pkg source-tree change.
receipt="$cache/$binary.receipt"
build_key() {
    {
        printf '%s\0' "$project" "$sdk" "$SDKROOT" "$BLOOD_CC" "$mode" "${flags[@]}"
        env | LC_ALL=C sort | grep -E '^(BLOOD_|DEVELOPER_DIR=|MACOSX_DEPLOYMENT_TARGET=|PATH=|CPATH=|CFLAGS=|LDFLAGS=|LIBRARY_PATH=)'
        stat -f '%N:%i:%m:%c:%z' "$stamp" "$sdk"/{blood,libblood_macho.dylib,system.tbd} "$BLOOD_CC" "$SDKROOT/SDKSettings.plist"
        cat "$project/scripts/build.sh" workspace.blood
        COPYFILE_DISABLE=1 /usr/bin/tar -cf - whatsapp/package.blood whatsapp/src whatsapp/native
    } | /usr/bin/openssl dgst -sha256
}
artifact_key() {
    local lib provider
    lib=()
    if [[ $mode == dev ]]; then
        provider=$(otool -l "$output" | awk '/cmd LC_RPATH/{getline; getline; sub(/^ *path /,""); sub(/ \(offset [0-9]+\)$/,""); print}')
        [[ $provider == "$BLOOD_OBJ_CACHE/"* && -f $provider/libblood_rt_dev.dylib ]] || return 1
        lib=("$provider/libblood_rt_dev.dylib")
        /usr/bin/openssl dgst -sha256 "$output" "${lib[@]}"
    else
        /usr/bin/openssl dgst -sha256 "$output"
    fi
}
inputs=$(build_key)
reuse=0
if [[ ${DUNE_FORCE:-0} != 1 && -x $output && -f $receipt && ! -L $receipt ]] &&
   digest=$(artifact_key) && [[ $(<"$receipt") == "$inputs"$'\n'"$digest" ]]; then
    reuse=1
fi
if [[ $reuse == 0 ]]; then
    BLOOD_DEV_BACKEND=arm64 BLOOD_DEV_STRICT=1 "$sdk/blood" build whatsapp.main "${flags[@]}" --lto off -o "$output"
    if digest=$(artifact_key); then
        tmp_receipt=$(mktemp "$cache/receipt.XXXXXXXX")
        printf '%s\n%s\n' "$inputs" "$digest" > "$tmp_receipt"
        mv -f "$tmp_receipt" "$receipt"
    fi
else
    printf 'unchanged: %s\n' "$mode"
fi
printf '%s\n' "$output"
