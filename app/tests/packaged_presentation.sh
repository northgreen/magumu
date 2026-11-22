#!/bin/sh
# 可执行的双产物安装验收：实际运行安装后的宿主及相邻worker。
set -eu
ROOT=$(CDPATH='' cd -- "$(dirname -- "$0")/../.." && pwd)
DEST=$(rtk proxy mktemp -d /tmp/next-presentation-package-XXXXXX)
trap 'rtk proxy rm -rf "$DEST"' EXIT HUP INT TERM
NEXT_AGENTS_PROFILE=dev sh "$ROOT/app/package.sh" "$DEST"
# PTY内嵌Cargo只锁外层；固定的宿主位于独立安装目录。
rtk proxy flock /tmp/next-agents-integration-cargo.lock \
    env NEXT_AGENTS_BIN="$DEST/next-agents" \
    python3 "$ROOT/app/tests/pty_presentation.py"
