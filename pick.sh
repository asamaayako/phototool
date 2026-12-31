#!/usr/bin/env bash
# 一键筛选：arw-focus 挑出 AF 对在眼睛上的 ARW/CR2/CR3，接 cp-dedup 去重拷进 rundata/picked/。
# 用法：./pick.sh [RAW文件或目录...]
#   不带参数时自动找 /Volumes/*/DCIM（插卡直接跑）。
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cd "$ROOT"
export PATH="$HOME/.cargo/bin:$PATH"

if [[ $# -eq 0 ]]; then
    shopt -s nullglob
    candidates=(/Volumes/*/DCIM)
    if (( ${#candidates[@]} == 0 )); then
        echo "pick.sh: 没找到 /Volumes/*/DCIM，请把卡插上或手动传路径" >&2
        echo "用法：./pick.sh [RAW文件或目录...]" >&2
        exit 2
    elif (( ${#candidates[@]} > 1 )); then
        echo "pick.sh: 找到多张卡，请手动指定其中一个：" >&2
        printf '  %s\n' "${candidates[@]}" >&2
        exit 2
    fi
    set -- "${candidates[0]}"
fi

BIN_DIR="$ROOT/target/release"
if [[ -f "$ROOT/Cargo.toml" ]] && command -v cargo >/dev/null 2>&1; then
    cargo build --release --quiet
fi
# 预编译包（GitHub Release）里二进制在 bin/，没有 target/release。
if [[ ! -x "$BIN_DIR/arw-focus" || ! -x "$BIN_DIR/cp-dedup" ]]; then
    for d in "$ROOT/bin" "$ROOT"; do
        if [[ -f "$d/arw-focus" && -x "$d/arw-focus" \
            && -f "$d/cp-dedup" && -x "$d/cp-dedup" ]]; then
            BIN_DIR="$d"
            break
        fi
    done
fi
for bin in arw-focus cp-dedup; do
    if [[ ! -x "$BIN_DIR/$bin" ]]; then
        echo "pick.sh: 找不到可执行的 $bin，请先 cargo build --release，或把预编译二进制放在同目录" >&2
        exit 1
    fi
done

mkdir -p "$ROOT/rundata/picked"
echo "pick.sh: 输入 $*" >&2
echo "pick.sh: 输出 $ROOT/rundata/picked" >&2

# 每张入选的 RAW 后面，补一个同目录同名 JPG（存在才输出，不检查对焦）。
with_jpg() {
    local f base jpg
    while IFS= read -r f || [[ -n "$f" ]]; do
        printf '%s\n' "$f"
        base="${f%.*}"
        for jpg in "$base.JPG" "$base.jpg"; do
            if [[ -f "$jpg" ]]; then
                printf '%s\n' "$jpg"
                break
            fi
        done
    done
}

if ! "$BIN_DIR/arw-focus" "$@" -v \
    | with_jpg \
    | "$BIN_DIR/cp-dedup" -v "$ROOT/rundata/picked"; then
    echo "pick.sh: 有文件处理失败，结果停在 rundata/picked/ 里，返回码非 0" >&2
    exit 1
fi
