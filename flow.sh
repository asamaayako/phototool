#!/usr/bin/env bash
# 阶段 2：批量真实 RAW 显影修图，生成可人工筛选的 run 目录。
# 默认输入仓库根的 rundata/picked/，输出仓库根的 rundata/flow/；已存在就复用并按碰撞规则加后缀。
# 要主动新建独立目录，传 --new-out；实时日志用 -v/--verbose。
# 用法：./flow.sh [photo-flow 参数...]
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cd "$ROOT"
export PATH="$HOME/.cargo/bin:$PATH"

VERBOSE=0
for arg in "$@"; do
    case "$arg" in
        -v|--verbose) VERBOSE=1 ;;
    esac
done

BIN_DIR="$ROOT/target/release"
if [[ -f "$ROOT/Cargo.toml" ]] && command -v cargo >/dev/null 2>&1; then
    if (( VERBOSE )); then
        echo "flow.sh: cargo build --release --quiet" >&2
    fi
    cargo build --release --quiet
fi
# 预编译包（GitHub Release）里二进制在 bin/，没有 target/release。
if [[ ! -x "$BIN_DIR/photo-flow" ]]; then
    for d in "$ROOT/bin" "$ROOT"; do
        if [[ -x "$d/photo-flow" ]]; then
            BIN_DIR="$d"
            break
        fi
    done
fi
if [[ ! -x "$BIN_DIR/photo-flow" ]]; then
    echo "flow.sh: 找不到可执行的 photo-flow，请先 cargo build --release，或把预编译二进制放在同目录" >&2
    exit 1
fi

# photo-flow 的默认输入/输出就是 rundata/picked 与 rundata/flow；额外参数原样透传。
if (( VERBOSE )); then
    printf 'flow.sh:' >&2
    printf ' %q' "$BIN_DIR/photo-flow" --raw "$@" >&2
    printf '\n' >&2
fi
exec "$BIN_DIR/photo-flow" --raw "$@"