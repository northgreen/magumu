#!/bin/sh
# 双产物安装冒烟只用回环HTTP，不编译动态模块、不改变运行中的宿主。
set -eu
ROOT=$(CDPATH='' cd -- "$(dirname -- "$0")/../../.." && pwd)
DEST=$(rtk proxy mktemp -d '/tmp/magumu diagram install & XXXXXX')
trap 'rtk proxy rm -rf "$DEST"' EXIT HUP INT TERM
MAGUMU_PROFILE=dev sh "$ROOT/packages/app/package.sh" "$DEST"
for SECTION in application agent theme knowledge keymap startup skills; do
    test -s "$DEST/schema/$SECTION.schema.json"
done
test -s "$DEST/reference/configuration.md"
rtk proxy "$DEST/magumu" config check --config "$DEST/config.example.json"
MAGUMU_BIN="$DEST/magumu" \
    rtk proxy python3 "$ROOT/packages/app/tests/pty_packaged_diagram.py"
