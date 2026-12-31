#!/usr/bin/env bash
# 仅源码构建且未指定环境变量时调用。让 Cargo 解析各级配置中的 build.target-dir。
set -euo pipefail

metadata="$(cargo metadata --offline --no-deps --format-version 1)"
# 只接受无需 JSON 反转义的路径。解析失败时不能猜测 target/ 并运行旧程序。
pattern='"target_directory"[[:space:]]*:[[:space:]]*"([^"\\]+)"'
if [[ $metadata =~ $pattern ]]; then
    printf '%s\n' "${BASH_REMATCH[1]}"
else
    echo "无法从 cargo metadata 读取构建目录，请显式设置 CARGO_TARGET_DIR" >&2
    exit 1
fi
