#!/bin/bash
# Exercise a disjoint Mac checkout, denying tools, caches and the old protocol engine.
set -euo pipefail
umask 077
cd "$(dirname "$0")/../.."
tmp=$(mktemp -d /private/tmp/standalone-verify.XXXXXXXX)
trap 'rm -rf "$tmp"' EXIT
mkdir -p "$tmp/app/blood" "$tmp/app/packaging" "$tmp/block"
cp LICENSE "$tmp/app/"
cp -R packaging/macos "$tmp/app/packaging/"
cp -R blood/{desktop,native,src,scripts,tests,protocol} "$tmp/app/blood/"
cd "$tmp/app"
if find . \( -name '*.rs' -o -name 'Cargo.*' -o -name '*.dylib' -o -name '*.rlib' -o -name '*.a' \) | grep -q .; then
    echo "Unexpected input" >&2; exit 1
fi
for tool in cargo rustup rustc rustdoc; do
    printf '#!/bin/bash\ntouch "%s/invoked"\nexit 1\n' "$tmp" >"$tmp/block/$tool"
    chmod +x "$tmp/block/$tool"
done
export PATH="$tmp/block:$PATH" BLOOD_FORCE=1 WHATSAPP_BLOOD_CACHE="$tmp/cache"
export GOPROXY=off GOTOOLCHAIN=local
policy='(version 1)(allow default)(deny network*)
    (deny file-read* (subpath (param "Cargo")) (subpath (param "Rustup")))
    (deny process-exec (regex #"/(rustup|rustc|cargo|rustdoc)$"))'
# Sandbox the build only. The renderer tests have a separate, stricter sandbox.
sandbox-exec -D "Cargo=$HOME/.cargo" -D "Rustup=$HOME/.rustup" -p "$policy" bash blood/scripts/build.sh release
[[ ! -e $tmp/invoked ]]
LOCAL_SIGNATURE=1 CODESIGN_IDENTITY=- bash packaging/macos/bundle.sh blood/dist/whatsapp-blood "$tmp/Whatsapp Blood.app" "$(<blood/desktop/VERSION)"
python3 -IB blood/tests/standalone.py "$tmp/Whatsapp Blood.app"
