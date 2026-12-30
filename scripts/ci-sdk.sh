#!/bin/bash
# The SDK archive contains blood, std-store, license files and
# the matching src/ tree directly at its root. Only use a pinned archive.
set -euo pipefail
BLOOD_SDK_URL=${BLOOD_SDK_URL:-${DUNE_SDK_URL:-}}
BLOOD_SDK_SHA256=${BLOOD_SDK_SHA256:-${DUNE_SDK_SHA256:-}}
: "${RUNNER_TEMP:?}" "${GITHUB_ENV:?}" "${BLOOD_SDK_URL:?Set the BLOOD_SDK_URL repository variable}" "${BLOOD_SDK_SHA256:?Pin the SDK archive digest}"
[[ $BLOOD_SDK_SHA256 =~ ^[[:xdigit:]]{64}$ ]]
root=$(mktemp -d "$RUNNER_TEMP/blood-sdk.XXXXXXXX")
curl --fail --silent --show-error --location --proto '=https' --proto-redir '=https' \
     "$BLOOD_SDK_URL" -o "$root/sdk.tgz"
cd "$root"
printf '%s  sdk.tgz\n' "$BLOOD_SDK_SHA256" | shasum -a 256 -c -
mkdir sdk
tar -xzf sdk.tgz -C sdk
test -x sdk/blood
test -f sdk/src/std/package.blood
test -d sdk/std-store
# The pinned archive supplies the CLI on runners without a local launcher.
printf '%s/sdk\n' "$root" >> "${GITHUB_PATH:?}"
printf 'BLOOD_ROOT=%s/sdk\n' "$root" >> "$GITHUB_ENV"
