#!/bin/sh
# 双产物安装冒烟只用回环HTTP，不编译动态模块、不改变运行中的宿主。
set -eu
ROOT=$(CDPATH='' cd -- "$(dirname -- "$0")/../.." && pwd)
DEST=$(rtk proxy mktemp -d '/tmp/next diagram install & XXXXXX')
trap 'rtk proxy rm -rf "$DEST"' EXIT HUP INT TERM
NEXT_AGENTS_PROFILE=dev sh "$ROOT/app/package.sh" "$DEST"
for SECTION in application agent theme knowledge keymap startup; do
    test -s "$DEST/schema/$SECTION.schema.json"
done
test -s "$DEST/reference/configuration.md"
rtk proxy "$DEST/next-agents" config check --config "$DEST/config.example.json"
NEXT_AGENTS_BIN="$DEST/next-agents" \
    rtk proxy python3 "$ROOT/app/tests/pty_packaged_diagram.py"
