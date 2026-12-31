#!/usr/bin/env bash
# 一键筛选：arw-focus 挑出 AF 对在眼睛上的 ARW/CR2/CR3，接 cp-dedup --verified 逐字节校验去重。
# 用法：./pick.sh [RAW文件或目录...]
#   不带参数时自动找 /Volumes/*/DCIM（插卡直接跑）。
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cd "$ROOT"
export PATH="$HOME/.cargo/bin:$PATH"

if [[ ${1:-} == -h || ${1:-} == --help ]]; then
    cat <<'EOF'
用法：./pick.sh [RAW文件或目录...]

省略路径时自动查找 /Volumes/*/DCIM。相对路径按脚本根目录解析。
将入选 RAW 和同名 .JPG 或 .jpg 复制到 rundata/picked/，逐行输出最终路径。
收齐路径后按同目录、小写 stem 统一编号，来源记录保存在 rundata/.picked-sources/。
强制使用 cp-dedup --verified，来源、成员和逐字节比较结果全部一致才复用。
单独运行 cp-dedup 默认只要大小和修改时间相同就跳过，清卡前请核对备份。
本次没有入选时保留旧文件，正常退出 0。筛选或复制失败返回非零。
源码构建支持 CARGO_TARGET_DIR。预编译工具可放在 bin/ 或脚本同目录。
EOF
    exit 0
fi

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

TARGET_DIR="${CARGO_TARGET_DIR:-${CARGO_BUILD_TARGET_DIR:-}}"
if [[ -f "$ROOT/Cargo.toml" ]] && command -v cargo >/dev/null 2>&1; then
    cargo build --release --quiet
    TARGET_DIR="${TARGET_DIR:-$(bash "$ROOT/scripts/cargo-target-dir.sh")}"
fi
RELEASE_DIR="${TARGET_DIR:-$ROOT/target}/release"
BIN_DIR=""
for d in "$RELEASE_DIR" "$ROOT/bin" "$ROOT"; do
    if [[ -f "$d/arw-focus" && -x "$d/arw-focus" \
        && -f "$d/cp-dedup" && -x "$d/cp-dedup" ]]; then
        BIN_DIR="$d"
        break
    fi
done
if [[ -z "$BIN_DIR" ]]; then
    echo "pick.sh: 在 ${RELEASE_DIR}、$ROOT/bin 或 $ROOT 中找不到同目录的可执行文件 arw-focus 和 cp-dedup，请检查 CARGO_TARGET_DIR 或预编译包" >&2
    exit 1
fi

mkdir -p "$ROOT/rundata/picked"
echo "pick.sh: 输入 $*" >&2
echo "pick.sh: 输出 $ROOT/rundata/picked" >&2

# 每张入选的 RAW 后面，补一个同目录同名 JPG（存在才输出，不检查对焦）。
with_jpg() {
    local f base jpg
    while IFS= read -r f || [[ -n "$f" ]]; do
        [[ -n "$f" ]] || continue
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

# with_jpg 总是补齐换行。只预读一行，避免空管道触发 cp-dedup 的参数模式。
# 空输入单独返回 3，等外层确认上游成功再报告。复制失败仍按脚本约定返回 1。
copy_selected() {
    local first
    IFS= read -r first || return 3
    { printf '%s\n' "$first"; cat; } \
        | "$BIN_DIR/cp-dedup" --verified --photo-groups "$ROOT/rundata/.picked-sources" -v "$ROOT/rundata/picked" || return 1
}

if ! "$BIN_DIR/arw-focus" "$@" -v \
    | with_jpg \
    | copy_selected; then
    codes=("${PIPESTATUS[@]}")
    if (( codes[0] == 0 && codes[1] == 0 && codes[2] == 3 )); then
        echo "pick.sh: 本次入选 0 张，旧文件保留" >&2
        exit 0
    fi
    echo "pick.sh: 有文件处理失败，结果停在 rundata/picked/ 里，返回码非 0" >&2
    exit 1
fi
