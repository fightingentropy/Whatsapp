#!/bin/bash
set -euo pipefail
umask 077
cd "$(dirname "$0")/../.."
scratch=$(mktemp -d /private/tmp/wa-media-probe.XXXXXXXX)
trap 'rm -rf -- "$scratch"' EXIT
xcrun clang -std=c23 -Wall -Werror -fobjc-arc -framework AVFoundation \
    -framework Foundation -framework AppKit -framework AudioToolbox \
    -framework VideoToolbox -framework ImageIO -framework CoreGraphics \
    -framework CoreMedia -framework CoreVideo -framework PDFKit -lz blood/tests/media.m -o "$scratch/probe"
cd "$scratch"
python3 -IB - <<'ZIP'
from zipfile import ZIP_DEFLATED, ZipFile
for path, header in (("test.docx",""), ("blocked.docx", '<!DOCTYPE w:document [<!ENTITY example "ignored">]>')):
    with ZipFile(path, "w", ZIP_DEFLATED) as f:
        f.writestr("word/document.xml", header + '<w:document xmlns:w="urn:word"><w:p><w:t>Saved text</w:t></w:p></w:document>')
ZIP
profile='(version 1)(allow default)(deny network*)(deny process-fork)
    (deny file-read* (regex #"/Library/(Keychains/|Application Support/org[.]erlin[.]whatsapp)"))
    (deny file-write*)(allow file-write* (subpath (param "Scratch")) (literal "/dev/null"))'
env -i HOME="$scratch" TMPDIR="$scratch/" CFFIXED_USER_HOME="$scratch" PATH=/usr/bin:/bin \
    sandbox-exec -D "Scratch=$scratch" -p "$profile" "$scratch/probe"
