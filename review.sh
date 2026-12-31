#!/usr/bin/env bash
# 阶段 3：原生 GUI 人工微调、评分和导出。
# 用法：./review.sh [RUN_DIR] [DEST_DIR]
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cd "$ROOT"
export PATH="$HOME/.cargo/bin:$PATH"

usage() {
    cat <<'EOF'
用法：./review.sh [RUN_DIR] [DEST_DIR]

启动 photo-review，滑块仅调整 after 的曝光、对比度、饱和度、色温、色调和锐度。
Score after 用 NIMA 评价调整后的全尺寸成片。Export (A) 按 cp-dedup 规则导出
全尺寸 JPEG。同名同大小同 mtime 直接跳过，大小相同但 mtime 不同时比较内容。
重复导出相同内容会复用已有路径，冲突时加序号。Reject (R) 不导出。

  RUN_DIR   photo-flow run 目录；省略时取 rundata/ 下最近修改的 flow 或 flow_*
  DEST_DIR  长期成片目录；省略时为仓库根下的 rundata/favorites
  -h, --help 显示本帮助

DEST_DIR 作为 --dest 传给窗口，可在窗口中修改。仅导出时创建目录，不通过 stdout 传递路径。
EOF
}

if [[ "${1:-}" == "-h" || "${1:-}" == "--help" ]]; then
    usage
    exit 0
fi
if (( $# > 2 )); then
    usage >&2
    exit 2
fi

if [[ $# -ge 1 ]]; then
    run="$1"
else
    shopt -s nullglob
    candidates=("$ROOT/rundata/flow" "$ROOT"/rundata/flow_*)
    runs=()
    for candidate in "${candidates[@]}"; do
        if [[ -d "$candidate" ]]; then
            runs+=("$candidate")
        fi
    done
    if (( ${#runs[@]} == 0 )); then
        echo "review.sh: 没找到 $ROOT/rundata/flow 或 rundata/flow_* 目录，请先运行 ./flow.sh" >&2
        exit 2
    fi
    run="$(ls -dt "${runs[@]}" | head -n 1)"
fi

if [[ $# -ge 2 ]]; then
    dest="$2"
else
    dest="$ROOT/rundata/favorites"
fi

BIN_DIR="$ROOT/target/release"
if [[ -f "$ROOT/Cargo.toml" ]] && command -v cargo >/dev/null 2>&1; then
    cargo build --release --quiet -p photo-review
    BIN_DIR="${CARGO_TARGET_DIR:-$ROOT/target}/release"
fi
# 预编译包的二进制在 bin/。GUI 自行导出，直接传递其退出码。
for d in "$BIN_DIR" "$ROOT/bin" "$ROOT"; do
    if [[ -x "$d/photo-review" ]]; then
        exec "$d/photo-review" "$run" --dest "$dest"
    fi
done
echo "review.sh: 找不到 photo-review，请先 cargo build --release，或使用预编译包" >&2
exit 1
