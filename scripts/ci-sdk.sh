#!/bin/bash
# The SDK archive contains blood, std-store, license files and
# the matching src/ tree directly at its root. Only use a pinned archive.
set -euo pipefail
: "${RUNNER_TEMP:?}" "${GITHUB_ENV:?}" "${DUNE_SDK_URL:?Set the DUNE_SDK_URL repository variable}" "${DUNE_SDK_SHA256:?Pin the SDK archive digest}"
[[ $DUNE_SDK_SHA256 =~ ^[[:xdigit:]]{64}$ ]]
root=$(mktemp -d "$RUNNER_TEMP/dune-sdk.XXXXXXXX")
curl --fail --silent --show-error --location --proto '=https' --proto-redir '=https' \
     "$DUNE_SDK_URL" -o "$root/sdk.tgz"
cd "$root"
printf '%s  sdk.tgz\n' "$DUNE_SDK_SHA256" | shasum -a 256 -c -
mkdir sdk
tar -xzf sdk.tgz -C sdk
test -x sdk/blood
test -f sdk/src/std/package.blood
test -d sdk/std-store
# The pinned archive supplies the CLI on runners without a local launcher.
printf '%s/sdk\n' "$root" >> "${GITHUB_PATH:?}"
printf 'DUNE_ROOT=%s/sdk\n' "$root" >> "$GITHUB_ENV"
