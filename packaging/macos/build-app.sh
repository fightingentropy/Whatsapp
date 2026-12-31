#!/bin/bash
# The default builds and checks the bundle under dist. Installation is explicit.
set -euo pipefail
cd "$(dirname "$0")/../.."
[[ $# -eq 0 || ( $# -eq 1 && $1 == --install ) ]] || exit 64
if [[ ${1:-} == --install && -z ${CODESIGN_IDENTITY:-} ]]; then
    previous=$(python3 -IB scripts/install-blood.py --print-install-path)
    [[ -d "$previous" ]] || { echo "Set CODESIGN_IDENTITY for the first installation." >&2; exit 1; }
    codesign --verify --strict --deep "$previous"
    CODESIGN_IDENTITY=$(codesign -dvv "$previous" 2>&1 | sed -n 's/^Authority=\(Developer ID Application: .*\)$/\1/p')
    export CODESIGN_IDENTITY
    [[ -n $CODESIGN_IDENTITY ]] || { echo 'Set CODESIGN_IDENTITY to the existing Developer ID.' >&2; exit 1; }
fi
bash blood/scripts/build.sh release
scratch=$(mktemp -d -t whatsapp-build)
trap 'rm -rf "$scratch"' EXIT
LOCAL_SIGNATURE=1 bash packaging/macos/bundle.sh blood/dist/whatsapp-blood "$scratch/Whatsapp Blood.app" "$(<blood/desktop/VERSION)"
python3 -IB scripts/install-blood.py --source "$scratch/Whatsapp Blood.app" --dist "$@"
