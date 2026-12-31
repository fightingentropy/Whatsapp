#!/bin/bash
# Keep the standalone entry point for existing local build commands.
set -euo pipefail
[[ $# == 0 ]] || exit 64
exec bash "$(dirname "$0")/../../packaging/macos/build-app.sh"
