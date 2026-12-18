#!/bin/sh
# 同一清单构建宿主、邻接 worker、官方模块与完整资源。
set -eu
ROOT=$(CDPATH='' cd -- "$(dirname -- "$0")/../.." && pwd)
PROFILE=${MAGUMU_PROFILE:-release}
DEST=${1:?请指定尚未存在的发布目录}
case "$DEST" in /*) ;; *) DEST="$(pwd)/$DEST" ;; esac
TARGET=${CARGO_TARGET_DIR:-"$ROOT/target"}
case "$TARGET" in /*) ;; *) TARGET="$ROOT/$TARGET" ;; esac
ARTIFACT=$(python3 "$ROOT/packages/app/release_inventory.py" \
    profile-directory "$PROFILE")
export CARGO_TARGET_DIR="$TARGET" CARGO_BUILD_JOBS=1
cd "$ROOT"
# 编译由Cargo协调，Schema导出和复制只使用本次装配目录。
exec sh -eu -c '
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
    python3 packages/app/release_inventory.py build --root "$4" --profile "$1"
    "$2/magumu" config schema --out "$STAGE/schema/application.schema.json"
    for SECTION in agent theme knowledge keymap startup skills documents; do
        "$2/magumu" config schema --component "$SECTION" \
            --out "$STAGE/schema/$SECTION.schema.json"
    done
    "$2/magumu" config docs --out "$STAGE/reference"
    python3 packages/app/release_inventory.py package --root "$4" \
        --artifacts "$2" --generated "$STAGE" --destination "$3"
' package "$PROFILE" "$TARGET/$ARTIFACT" "$DEST" "$ROOT"
