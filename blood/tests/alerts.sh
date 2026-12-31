#!/bin/bash
set -euo pipefail
umask 077
cd "$(dirname "$0")/.."
scratch=$(mktemp -d /private/tmp/wa-alerts.XXXXXXXX)
trap 'if [[ -f $scratch/alerts ]]; then unlink "$scratch/alerts"; fi; rmdir "$scratch"' EXIT
xcrun clang -std=c23 -fobjc-arc -DWA_ALERT_TESTING=1 -Wall -Wextra -Werror \
    desktop/Alerts.m tests/alerts.m -framework Foundation -framework AppKit \
    -framework UserNotifications -o "$scratch/alerts"
sandbox-exec -p '(version 1)(allow default)(deny network*)(deny file-write*)(deny process-fork)' "$scratch/alerts"
