#!/bin/sh
# 同一构建产出应用和隔离worker，二者必须安装在同一目录。
set -eu
ROOT=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
PROFILE=${NEXT_AGENTS_PROFILE:-release}
DEST=${1:?请指定独立的安装目录}
case "$DEST" in /*) ;; *) DEST="$(pwd)/$DEST" ;; esac
TARGET=${CARGO_TARGET_DIR:-"$ROOT/target"}
case "$PROFILE" in
    dev) ARTIFACT=debug ;;
    release) ARTIFACT=release ;;
    *) printf '%s\n' 'NEXT_AGENTS_PROFILE只接受dev或release' >&2; exit 2 ;;
esac
cd "$ROOT"
# macOS基础系统不带flock；目录锁仅作该平台的同脚本构建互斥。
with_build_lock() {
    if command -v flock >/dev/null 2>&1; then
        rtk proxy flock /tmp/next-agents-integration-cargo.lock "$@"
        return
    fi
    LOCK=/tmp/next-agents-integration-cargo.lock.d
    ATTEMPTS=0
    until rtk proxy mkdir "$LOCK" 2>/dev/null; do
        ATTEMPTS=$((ATTEMPTS + 1))
        if [ "$ATTEMPTS" -ge 120 ]; then
            printf '%s\n' '等待打包锁超时；请检查其他打包进程' >&2
            return 1
        fi
        rtk proxy sleep 1
    done
    trap 'rtk proxy rmdir "$LOCK"' EXIT
    trap 'exit 130' HUP INT TERM
    "$@"
    rtk proxy rmdir "$LOCK"
    trap - EXIT HUP INT TERM
}
# 共享target时各工作树也使用此锁，禁止同时覆盖同名产物。
# 锁同时覆盖构建与复制，避免其他工作树在两步之间覆盖同名二进制。
with_build_lock sh -eu -c '
    # 多jj工作树共享target时，同包指纹可能复用另一源码根的产物。
    # 仅刷新当前工作树入口mtime，不改内容、清缓存或新建target。
    rtk proxy touch agent/src/lib.rs tui/src/lib.rs \
        diagram-worker/src/lib.rs diagram-worker/src/main.rs \
        app/src/lib.rs app/src/main.rs
    rtk proxy cargo build --profile "$1" \
        -p next-agents -p next_diagram_worker --bins
    STAGE=$(rtk proxy mktemp -d)
    trap '\''rtk proxy rm -rf "$STAGE"'\'' EXIT
    trap '\''exit 130'\'' HUP INT TERM
    rtk proxy cargo run --profile "$1" -p next-agents -- \
        config schema --out "$STAGE/schema/application.schema.json"
    for SECTION in agent theme knowledge keymap startup; do
        rtk proxy cargo run --profile "$1" -p next-agents -- \
            config schema --component "$SECTION" \
            --out "$STAGE/schema/$SECTION.schema.json"
    done
    rtk proxy cargo run --profile "$1" -p next-agents -- \
        config docs --out "$STAGE/reference"
    rtk proxy mkdir -p "$3"
    rtk proxy cp "$2/next-agents" "$3/"
    rtk proxy cp "$2/next-diagram-worker" "$3/"
    rtk proxy cp "$4/app/config.example.json" "$3/"
    rtk proxy cp -R "$STAGE/schema" "$STAGE/reference" "$3/"
' package "$PROFILE" "$TARGET/$ARTIFACT" "$DEST" "$ROOT"
printf '应用、worker、Schema与配置参考已写入：%s\n' "$DEST"
