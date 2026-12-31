#!/bin/bash
set -euo pipefail
umask 077
cd "$(dirname "$0")/.."
scratch=$(mktemp -d /private/tmp/wa-history.XXXXXXXX)
trap 'rm -rf -- "$scratch"' EXIT
xcrun clang -std=c23 -fobjc-arc -Wall -Wextra -Werror tests/saved-history.m \
    -framework Foundation -lsqlite3 -o "$scratch/test"
policy='(version 1)(allow default)(deny network*)(deny process-fork)
    (deny file-read* (regex #"/Library/(Keychains/|Application Support/org[.]erlin[.]whatsapp)"))
    (deny file-write*)(allow file-write* (subpath (param "Scratch")) (literal "/dev/null"))'
env -i HOME="$scratch" CFFIXED_USER_HOME="$scratch" TMPDIR="$scratch/" PATH=/usr/bin:/bin \
    sandbox-exec -D "Scratch=$scratch" -p "$policy" "$scratch/test" "$scratch"
