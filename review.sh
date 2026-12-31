#!/usr/bin/env bash
# 阶段 3：原生 GUI 人工微调、评分和导出。
# 用法：./review.sh [RUN_DIR] [DEST_DIR] [--state PATH]
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cd "$ROOT"
export PATH="$HOME/.cargo/bin:$PATH"

usage() {
    cat <<'EOF'
用法：./review.sh [RUN_DIR] [DEST_DIR] [--state PATH]

启动 photo-review，仅对 After 应用全局调整（含锐化）、液化、修复、光影（减淡/加深）。
Score after 用 NIMA 评价调整后的全尺寸成片。Export (A) 导出全尺寸 JPEG。
仅当所有编辑为空时原样复制，否则按质量 95 重新编码。
两种导出都逐字节校验，内容完全一致才复用已有路径，冲突时加序号。Reject (R) 不导出。

  RUN_DIR   photo-flow run 目录；省略时取 rundata/ 下最近修改的 flow 或 flow_*
  DEST_DIR  长期成片目录；省略时为仓库根下的 rundata/favorites
  --state PATH  本地状态文件，默认与 run 同级的 <run 目录名>.review.json
  -h, --help 显示本帮助

相对路径按脚本根目录解析。导出目录和状态文件必须在 run 外，不改写输入、run、清单、缩略图或成片。
源码构建支持 CARGO_TARGET_DIR。预编译工具可放在 bin/ 或脚本同目录。
状态以明文自动保存 id、含绝对路径的目标指纹、决策、滑块与三种笔画，请注意隐私。
仅 id 与指纹均匹配时恢复，不保存评分或导出提示。文件损坏或版本不支持时暂停写回。

DEST_DIR 作为 --dest 传给窗口，可在窗口中修改。仅导出时创建导出目录，不通过 stdout 传递路径。
EOF
}

state=""
positional=0
while (( $# )); do
    case "$1" in
        -h|--help) usage; exit 0 ;;
        --state|--state=*)
            if [[ -n "$state" ]]; then usage >&2; exit 2; fi
            if [[ "$1" == "--state" ]]; then
                if (( $# < 2 )); then usage >&2; exit 2; fi
                shift
                state="$1"
            else
                state="${1#--state=}"
            fi
            if [[ -z "$state" ]]; then usage >&2; exit 2; fi
            ;;
        *)
            case "$positional" in
                0) run="$1" ;;
                1) dest="$1" ;;
                *) usage >&2; exit 2 ;;
            esac
            positional=$((positional + 1))
            ;;
    esac
    shift
done

if (( positional == 0 )); then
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

if (( positional < 2 )); then
    dest="$ROOT/rundata/favorites"
fi
set -- "$run" --dest "$dest"
if [[ -n "$state" ]]; then
    set -- "$@" --state "$state"
fi

TARGET_DIR="${CARGO_TARGET_DIR:-${CARGO_BUILD_TARGET_DIR:-}}"
if [[ -f "$ROOT/Cargo.toml" ]] && command -v cargo >/dev/null 2>&1; then
    cargo build --release --quiet -p photo-review
    TARGET_DIR="${TARGET_DIR:-$(bash "$ROOT/scripts/cargo-target-dir.sh")}"
fi
# 预编译包的二进制在 bin/。GUI 自行导出，直接传递其退出码。
RELEASE_DIR="${TARGET_DIR:-$ROOT/target}/release"
for d in "$RELEASE_DIR" "$ROOT/bin" "$ROOT"; do
    if [[ -f "$d/photo-review" && -x "$d/photo-review" ]]; then
        exec "$d/photo-review" "$@"
    fi
done
echo "review.sh: 在 ${RELEASE_DIR}、$ROOT/bin 或 $ROOT 中找不到可执行文件 photo-review，请检查 CARGO_TARGET_DIR 或预编译包" >&2
exit 1
