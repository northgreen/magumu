#!/bin/sh
# 同一清单构建宿主、邻接 worker、官方模块与完整资源。
set -eu
ROOT=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
PROFILE=${MAGUMU_PROFILE:-release}
DEST=${1:?请指定尚未存在的发布目录}
case "$DEST" in /*) ;; *) DEST="$(pwd)/$DEST" ;; esac
COMMON=$(git -C "$ROOT" rev-parse --path-format=absolute --git-common-dir)
SHARED=$(dirname -- "$COMMON")/target
TARGET=${CARGO_TARGET_DIR:-"$SHARED"}
case "$TARGET" in /*) ;; *) TARGET="$ROOT/$TARGET" ;; esac
if [ "$TARGET" != "$SHARED" ]; then
    printf '%s\n' 'CARGO_TARGET_DIR 必须使用唯一根 target' >&2
    exit 2
fi
case "$PROFILE" in
    dev) ARTIFACT=debug ;;
    release) ARTIFACT=release ;;
    *) printf '%s\n' 'MAGUMU_PROFILE 只接受 dev 或 release' >&2; exit 2 ;;
esac
export CARGO_TARGET_DIR="$TARGET" CARGO_BUILD_JOBS=1
LOCK=${MAGUMU_BUILD_LOCK:-"$(dirname -- "$COMMON")/../.magumu-workspaces/build.lock"}
cd "$ROOT"
# 锁覆盖构建、Schema 导出和打包，避免共享产物被其他工作区替换。
# macOS 缺 flock 命令时仍对同一文件使用 POSIX flock，而非第二套锁域。
if command -v flock >/dev/null 2>&1; then
    set -- flock "$LOCK"
else
    set -- python3 "$ROOT/app/build_lock.py" "$LOCK"
fi
exec "$@" sh -eu -c '
    AVAILABLE=$(df -Pk "$4" | python3 -c "
import sys
print(int(sys.stdin.readlines()[-1].split()[3]))
")
    if [ "$AVAILABLE" -lt 10485760 ]; then
        printf "%s\n" "构建需要至少 10 GiB 可用空间" >&2
        exit 2
    fi
    STAGE=$(mktemp -d)
    trap '\''rm -rf "$STAGE"'\'' EXIT
    trap '\''exit 130'\'' HUP INT TERM
    # 同包入口刷新使共享 target 按当前工作区重建，保持源码内容原样。
    touch agent/src/lib.rs tui/src/lib.rs app/src/lib.rs app/src/main.rs \
        diagram-worker/src/lib.rs diagram-worker/src/main.rs \
        language-lua/src/lib.rs tool-presenter-module/src/lib.rs \
        theme-module/src/lib.rs syntax-engine/src/lib.rs syntax-module/src/lib.rs \
        vcs-provider/src/lib.rs vcs-module/src/lib.rs \
        mcp-module/src/lib.rs acp-module/src/lib.rs
    python3 -c "
import json, subprocess, sys
with open(\"app/distribution.json\") as stream:
    packages = json.load(stream)[\"packages\"]
command = [\"cargo\", \"build\", \"--profile\", sys.argv[1]]
for package in packages:
    command.extend([\"-p\", package])
subprocess.run(command, check=True)
" "$1"
    "$2/magumu" config schema --out "$STAGE/schema/application.schema.json"
    for SECTION in agent theme knowledge keymap startup skills; do
        "$2/magumu" config schema --component "$SECTION" \
            --out "$STAGE/schema/$SECTION.schema.json"
    done
    "$2/magumu" config docs --out "$STAGE/reference"
    python3 app/release_inventory.py package --root "$4" \
        --artifacts "$2" --generated "$STAGE" --destination "$3"
' package "$PROFILE" "$TARGET/$ARTIFACT" "$DEST" "$ROOT"
