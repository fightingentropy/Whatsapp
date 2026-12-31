#!/bin/bash
# Offline Blood build for Apple Silicon. The desktop core is built separately.
set -euo pipefail
umask 077
fail() { printf '%s\n' "$*" >&2; exit 1; }
usage() { fail "Usage: $0 [dev|release|check|stage]"; }
mode=${1:-dev}
case "$mode" in
    dev)     binary=whatsapp-dev ;;
    release) binary=whatsapp ;;
    check|stage) [[ $# == 1 ]] || usage ;;
    *) usage ;;
esac
[[ $# -lt 2 ]] || usage
[[ $(uname -s) == Darwin && $(uname -m) == arm64 ]] || fail "Run natively on Apple Silicon."

project=$(cd "$(dirname "$0")/.." && pwd -P)
sdk=$(cd "${BLOOD_ROOT:-$HOME/.local/share/blood}" && pwd -P) || fail "Set BLOOD_ROOT to the Blood SDK."
source_tree=$(cd "${BLOOD_SOURCE:-$sdk/src}" && pwd -P) || fail "Set BLOOD_SOURCE to Blood's src directory."
[[ -x $sdk/blood && -d $sdk/std-store ]] || fail "Incomplete SDK in $sdk"
[[ -f $source_tree/std/package.blood && -f $source_tree/pkg/ui/package.blood ]] || fail "Missing std or pkg/ui in $source_tree"

if [[ ${GITHUB_ACTIONS:-} == true ]]; then
    # ci-sdk.sh puts the verified SDK first via GITHUB_PATH.
    export PATH="$PATH:/opt/homebrew/opt/llvm/bin:/opt/homebrew/bin"
else
    export PATH="$HOME/.local/bin:/opt/homebrew/opt/llvm/bin:/opt/homebrew/bin:$PATH"
fi
launcher=$(command -v blood) || fail "Install the blood launcher on PATH or in ~/.local/bin."
if [[ ${GITHUB_ACTIONS:-} == true && ! $launcher -ef $sdk/blood ]]; then
    fail "Expected the pinned SDK's blood command first on PATH."
fi
tools=("$launcher" "$sdk/blood")
if [[ -x $sdk/blood-m4 ]]; then tools+=("$sdk/blood-m4"); fi
export BLOOD_ROOT="$sdk" BLOOD_STD_STORE="$sdk/std-store"
export BLOOD_OBJ_CACHE="${XDG_CACHE_HOME:-$HOME/.cache}/blood/objs"

# Stage source members and receipts by checkout. The compiler owns both shared stores.
base=${WHATSAPP_BLOOD_CACHE:-$HOME/Library/Caches/org.erlin.whatsapp.blood}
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

for path in "$work"/{pkg,whatsapp,workspace.blood}; do
    [[ ! -L $path ]] || fail "Unexpected symlink at $path"
done
mkdir -p "$work"/{pkg,whatsapp}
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

mkdir -p "$BLOOD_OBJ_CACHE"
export BLOOD_OFFLINE=1 BLOOD_JOBS="${BLOOD_JOBS:-7}"
unset BLOOD_DB BLOOD_DAEMON BLOOD_ONESHOT BLOOD_MACHO_MEMORY BLOOD_DIRECT_LD BLOOD_RELEASE_CC
SDKROOT=$(xcrun --sdk macosx --show-sdk-path)
BLOOD_CC=$(xcrun --find clang)
export SDKROOT BLOOD_CC
cd "$work"
if [[ $mode == check ]]; then blood check whatsapp/src/; exit 0; fi
[[ ! -L $project/dist && ! -L $project/dist/$binary ]] || fail "Refusing to follow an output symlink."
mkdir -p "$project/dist"
output="$project/dist/$binary"

# Reuse an unchanged executable only within this private workspace. Hash the
# exact sources, backend setting, tools and published binary.
# The dependency stamp is replaced on every std or pkg source-tree change.
receipt="$cache/$binary.receipt"
build_key() {
    {
        printf '%s\0' "$project" "$sdk" "$SDKROOT" "$BLOOD_CC" "$mode" "${BLOOD_BACKEND:-auto}"
        env | LC_ALL=C sort | grep -E '^(BLOOD_|DEVELOPER_DIR=|MACOSX_DEPLOYMENT_TARGET=|PATH=|CPATH=|CFLAGS=|LDFLAGS=|LIBRARY_PATH=)'
        stat -Lf '%N:%i:%m:%c:%z' "$stamp" "${tools[@]}" "$sdk"/{libblood_macho.dylib,system.tbd} "$BLOOD_CC" "$SDKROOT/SDKSettings.plist"
        cat "$project/scripts/build.sh" workspace.blood
        COPYFILE_DISABLE=1 /usr/bin/tar -cf - whatsapp/package.blood whatsapp/src whatsapp/native
    } | /usr/bin/openssl dgst -sha256
}
artifact_key() {
    local lib provider
    lib=()
    # Both profiles may use the cached runtime. Hash the linked provider as well.
    if otool -L "$output" | grep -F '@rpath/libblood_rt_dev.dylib' >/dev/null; then
        provider=$(otool -l "$output" | awk '/cmd LC_RPATH/{getline; getline; sub(/^ *path /,""); sub(/ \(offset [0-9]+\)$/,""); print}')
        [[ $provider == "$BLOOD_OBJ_CACHE/"* && -f $provider/libblood_rt_dev.dylib ]] || return 1
        lib=("$provider/libblood_rt_dev.dylib")
        /usr/bin/openssl dgst -sha256 "$output" "${lib[@]}"
    else
        /usr/bin/openssl dgst -sha256 "$output"
    fi
}
# Blood selects its direct ARM64 emitter with --dev, independently of the app profile.
# Retry only an explicit backend refusal. Keep source, linker and signing failures visible.
build_executable() {
    local entry=$1 dest=$2 backend=${BLOOD_BACKEND:-auto} message status
    case "$backend" in
        auto|arm64|llvm) ;;
        *) echo 'BLOOD_BACKEND must be auto, arm64 or llvm' >&2; return 2 ;;
    esac
    if [[ $backend != llvm ]]; then
        if message=$(BLOOD_DEV_BACKEND=arm64 BLOOD_DEV_STRICT=1 "$launcher" build "$entry" \
                --dev --emit exe --no-fallback --lto off -o "$dest" 2>&1); then
            printf '%s\n' "$message"
            return 0
        else
            status=$?
        fi
        printf '%s\n' "$message" >&2
        [[ $backend == auto && $status -lt 128 ]] || return "$status"
        case "$message" in
            *'native dev backend refused for this build (--no-fallback)'*|\
            *'native dev backend fell back to LLVM (--no-fallback)'*|\
            *'rejected emit: application cannot be fully compiled:'*'(standalone arm64)'*|\
            *'rejected emit: no direct functions:'*' (dev)'*|\
            *'rejected emit: unsupported:'*' (dev)'*|\
            *'rejected emit: layout overflow:'*' (dev)'*|\
            *'rejected emit: unsupported:'*' (standalone arm64)'*|\
            *'rejected emit: layout overflow:'*' (standalone arm64)'*|\
            *'rejected emit: unsupported function relocation (standalone arm64)'*|\
            *'C callback target needs a trampoline (standalone arm64)'*) ;;
            *) return "$status" ;;
        esac
        echo 'Blood ARM64 backend declined this executable. Retrying with LLVM.' >&2
    fi
    BLOOD_DEV_BACKEND=llvm BLOOD_DEV_STRICT=0 "$launcher" build "$entry" \
        --release --opt 3 --emit exe --lto off -o "$dest"
}

inputs=$(build_key)
reuse=0
if [[ ${BLOOD_FORCE:-0} != 1 && -x $output && -f $receipt && ! -L $receipt ]] &&
   digest=$(artifact_key) && [[ $(<"$receipt") == "$inputs"$'\n'"$digest" ]]; then
    reuse=1
fi
if [[ $reuse == 0 ]]; then
    build_executable whatsapp.main "$output"
    if digest=$(artifact_key); then
        tmp_receipt=$(mktemp "$cache/receipt.XXXXXXXX")
        printf '%s\n%s\n' "$inputs" "$digest" > "$tmp_receipt"
        mv -f "$tmp_receipt" "$receipt"
    fi
else
    printf 'unchanged: %s\n' "$mode"
fi
printf '%s\n' "$output"
