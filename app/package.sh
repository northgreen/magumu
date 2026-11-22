#!/bin/sh
# 同一构建产出应用和隔离worker，二者必须安装在同一目录。
set -eu
ROOT=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
PROFILE=${NEXT_AGENTS_PROFILE:-release}
DEST=${1:?请指定独立的安装目录}
TARGET=${CARGO_TARGET_DIR:-"$ROOT/target"}
case "$PROFILE" in
    dev) ARTIFACT=debug ;;
    release) ARTIFACT=release ;;
    *) printf '%s\n' 'NEXT_AGENTS_PROFILE只接受dev或release' >&2; exit 2 ;;
esac
cd "$ROOT"
# 共享target时各工作树也使用此锁，禁止同时覆盖同名产物。
# 锁同时覆盖构建与复制，避免其他工作树在两步之间覆盖同名二进制。
rtk proxy flock /tmp/next-agents-integration-cargo.lock sh -eu -c '
    # 多jj工作树共享target时，同包指纹可能复用另一源码根的产物。
    # 仅刷新当前工作树入口mtime，不改内容、清缓存或新建target。
    rtk proxy touch agent/src/lib.rs tui/src/lib.rs \
        app/src/lib.rs app/src/main.rs
    rtk proxy cargo build --profile "$1" \
        -p next-agents -p next_tui --bins
    rtk proxy mkdir -p "$3"
    rtk proxy cp "$2/next-agents" "$3/"
    rtk proxy cp "$2/next-diagram-worker" "$3/"
    rtk proxy cp "$4/app/config.example.json" "$3/"
' package "$PROFILE" "$TARGET/$ARTIFACT" "$DEST" "$ROOT"
printf '应用与worker已写入：%s\n' "$DEST"
