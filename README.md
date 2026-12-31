# phototool

Sony ARW / Canon CR2 / CR3 筛选、去重拷贝、真实传感器 RAW 显影、人像美学评分与 NIMA 引导自动修图的命令行工具集（Cargo workspace），并附带原生 eframe/egui 启动器 `phototool`：一个窗口用标签页运行全部七个工具，默认 Pipeline 页把 `pick.sh`、`flow.sh`、`review.sh` 三个阶段也收进来。

> 中文用户手册  [MANUAL.zh-CN.md](MANUAL.zh-CN.md)

## 工具

- [`arw-focus`](arw-focus/README.md) — 读取 ARW / CR2 / CR3 对焦元数据与内嵌预览，判断 AF 对焦点/合焦框是否落在人眼（瞳孔）上；stdout 输出通过筛选的文件路径。`--raw` 可改用 `photo-develop` 的真实传感器显影图检测，`--develop-recipe` 指定显影配方。
- [`cp-dedup`](cp-dedup/README.md) — 去重拷贝。默认按大小和 mtime 快速检查，`--verified` 逐字节校验，冲突时自动加序号保留两份。
- [`photo-develop`](photo-develop/README.md) — 用 rawler 解码真实传感器 RAW，按严格 JSON 配方做曝光、色调、白平衡、降噪和锐化，输出完整分辨率、已按 EXIF 摆正的 sRGB JPEG。
- [`photo-rate`](photo-rate/README.md) — 用 NIMA MobileNet 评分并把原始分映射到 1–10，再把同名的 RAW/JPG 成组移动到 `rundata/rated/<分数>/`；文件名可加两位分数前缀方便排序。`--raw` 可对含 RAW 的组用 `photo-develop` 真实显影图评分。
- [`photo-retouch`](photo-retouch/README.md) — 复用 photo-rate 的 NIMA 模型，在本地 CPU 上从 4 档确定性修图强度里选分数最高的候选，并对检测到的人脸做基础磨皮/提亮，可选眼周提亮和背景压暗，输出全尺寸 JPEG；默认只处理 JPEG 或 RAW 内嵌预览，`--raw` 可用真实传感器显影图，`--save-recipe` 可写 version 2 可回放配方。
- [`photo-flow`](photo-flow/README.md) — 一条命令批量编排 `photo-retouch`：按同 parent+stem 分组，生成自包含 run 目录（`manifest.json`、before/after 缩略图、全尺寸结果和配方 JSON），并汇总每组 NIMA、photo-rate 参考分与 RAW 显影统计；支持透传 `--raw`、配方、局部效果和模型参数。
- [`photo-review`](photo-review/README.md) — 原生 GUI 人工微调。同步缩放比较 before/after，仅调整 after，支持手动液化、污点修复和光影（Dodge & Burn），自动保存编辑与决策，用内嵌 NIMA 评分，按 `A` 去重导出全尺寸 JPEG。
- [`phototool`](phototool/README.md) — 原生 eframe/egui 图形启动器：标签页覆盖以上七个工具，可设置 working directory、逐任务启动 worker 子进程、在窗口内查看 stdout/stderr 与退出状态；一次只运行一个任务。Review 页在独立的 `photo-review` 窗口中完成微调和导出。

## 下载

[Releases](https://github.com/asamaayako/phototool/releases) 提供预编译包（macOS arm64、Linux x86_64），解压后二进制在 `bin/`（`arw-focus`、`cp-dedup`、`photo-develop`、`photo-rate`、`photo-retouch`、`photo-flow`、`photo-review`、`phototool`），根目录有 `pick.sh`、`flow.sh`、`review.sh` 和中文用户手册 `MANUAL.zh-CN.md`。`phototool` 启动器与 `photo-review` 窗口默认使用简体中文，可在顶部切换 English。

注意：`arw-focus` 内嵌的 `det_10g.onnx` 和 `photo-rate` 内嵌的 NIMA MobileNet 模型**仅限非商业学术研究/非商业用途**，不能用于商业产品或生产环境，详见[协议](#协议)。`photo-retouch` 通过 `photo-rate` 库复用同一份 NIMA 模型，并在基础美颜、眼睛或背景局部任一开启时复用 `arw-focus` 的 `det_10g` 检测器，不另带模型权重。`photo-develop` 及其被 `photo-rate` / `photo-retouch` / `arw-focus` 复用时链接的 rawler **为 LGPL-2.1-only**，不是 MIT，分发这些二进制时需遵守 rawler 的许可。`photo-flow` 自身不内嵌模型或 rawler，而是通过子进程调用同目录的 `photo-retouch` / `photo-develop`。`phototool` 静态链接全部工具库，因此它的二进制同样内嵌上述模型和 rawler，分发时受相同约束。

推送到 `main` 时，`.github/workflows/release.yml` 会比较八个 `Cargo.toml` 的版本号，只有版本变化才构建并创建 `v<版本号>` 的 Release（八个 crate 的版本必须一致；新增 crate 在 HEAD^ 中没有 Cargo.toml 时 previous 按当前版本处理，避免仅因新增而发布）。也可以推与版本号一致的 `v*` 标签强制发版，或在 Actions 页面手动触发。打包包含 `phototool`、`photo-review` 及其 README/LICENSE，以及根目录的 `MANUAL.zh-CN.md`、`pick.sh`、`flow.sh`、`review.sh`。

## 构建

```bash
cargo build --release
```

默认生成以下可执行文件。

- `target/release/arw-focus`
- `target/release/cp-dedup`
- `target/release/photo-develop`
- `target/release/photo-rate`
- `target/release/photo-retouch`
- `target/release/photo-flow`
- `target/release/photo-review`
- `target/release/phototool`

`pick.sh`、`flow.sh`、`review.sh` 在脚本根目录运行，依次采用 `CARGO_TARGET_DIR`、`CARGO_BUILD_TARGET_DIR` 指定的目录。未设置这两个变量时，源码构建通过 `cargo metadata --offline --no-deps` 读取 Cargo 配置的 `build.target-dir`（默认 `target`）。脚本在该目录的 `release/` 下找工具，也支持预编译包的 `bin/` 和脚本同目录。指定自定义目录后不会回退到旧的 `target/release/`。

## 简单用法

预编译包用 `./bin/arw-focus`、`./bin/cp-dedup`、`./bin/photo-develop`、`./bin/photo-rate`、`./bin/photo-retouch`、`./bin/photo-flow`、`./bin/photo-review`；图形启动器是 `./bin/phototool`。从源码构建则用 `target/release/...`。七个命令行工具的 `--help` 都写了完整选项、输入输出格式和退出码。

## 图形启动器与库入口

`./target/release/phototool`（预编译包为 `./bin/phototool`）是原生 eframe/egui 窗口。默认的 **Pipeline** 标签页直接运行仓库/发布包根目录下的 `pick.sh`、`flow.sh`、`review.sh`：Pick 输入路径留空用自动卡片扫描，Flow 输入留空用 `rundata/picked/` 且固定 `--raw`（默认复用 `rundata/flow/`，可勾选新建目录或实时日志），Review 留空用最新 `rundata/flow` 与 `rundata/favorites/`。Pipeline 的 Flow 阶段和 `photo-flow` 标签页都提供 **Force**，默认不勾选。勾选后传递 `--force`，重新处理所有输入组并保留历史结果。单独的七个工具标签页覆盖 `arw-focus`、`cp-dedup`、`photo-develop`、`photo-rate`、`photo-retouch`、`photo-flow`、`photo-review`。路径字段每行一个，留空时沿用该工具默认值。独立的 `cp-dedup` 表单使用快速模式，需要逐字节校验时可用 Pipeline 的 Pick 或命令行 `--verified`。窗口顶部可设置 working directory（默认当前进程 cwd），并原样应用到 worker 子进程；Pipeline 页的脚本在脚本根目录运行。一次只运行一个任务，底部控制台显示 stdout/stderr 与退出码。两个 Review 入口都可以设置 `--dest` 和 `--state`，共用相同的审阅和导出窗口。GUI 不启动 Web/TUI/HTTP 服务，不联网。启动器自身支持 `phototool --help` 和 `phototool --version`；工具帮助仍用 worker 转发，例如 `PHOTOTOOL_WORKER=photo-retouch ./target/release/phototool --help`。

点击取消后，状态栏先显示“正在停止”，最终保留原任务名、退出码或信号，并区分“已完成”“部分失败”“执行失败”和“已取消”。Develop、Retouch、Rate 在目标目录暂存并同步完整文件后，以硬链接独占发布。已发布文件保留，Rate 不回滚已完成的移动。若中断后出现 `.photo-retouch.pending` 或 `.photo-rate.pending`，请先按[手册](MANUAL.zh-CN.md#取消后目录里有临时文件)核对源文件和目标文件，再恢复操作。

Pipeline 的 Flow 阶段和 `photo-flow` 标签页都有 **Jobs** 输入框。填写 1–16 的整数会传递 `--jobs <N>`，控制修图后同时生成缩略图、RAW 统计和清单条目的组数。留空时省略该参数，沿用默认值 1（串行）。

每个现有 crate 也公开库入口：`pub use cli::{Args, run};`，其中 `Args` 是原样保留的 `clap::Parser`，`run(args) -> anyhow::Result<u8>` 返回原 CLI 退出码。Develop、Retouch、Rate 的独立入口还会安装 Unix 停止信号处理器。`photo-flow` 和 `photo-review` 保留原有根级导出。

`phototool` 不在 UI 进程里调用这些库。设置 `PHOTOTOOL_WORKER` 后，同一个二进制变成无界面 worker，使用对应 crate 的 `Args`/`run`，stdout/stderr 与退出码和原 CLI 一致：

```bash
# 无界面执行 photo-retouch（真实 RAW 显影）
PHOTOTOOL_WORKER=photo-retouch ./target/release/phototool rundata/picked --raw --develop-recipe develop.json

# 无界面执行 photo-flow；同目录需有 photo-retouch / photo-develop
PHOTOTOOL_WORKER=photo-flow ./target/release/phototool rundata/picked -o /tmp/run
```

`photo-retouch` 的人脸检测仍在它自己的子进程里完成：worker 模式不会让 GUI 进程初始化 ORT。

### arw-focus：筛出对焦在眼睛上的 RAW

```bash
# 递归筛选一个目录，细节走 stderr，stdout 只输出 PASS 的文件路径
./target/release/arw-focus ~/Pictures/2026-12 -v > picked.txt

# 多个路径，或调严/放宽阈值（AF 点到眼睛的距离，单位是两眼间距的倍数）
./target/release/arw-focus a.ARW b.CR2 photos/ --tol 0.12

# 用真实传感器显影图检测，并可指定显影配方
./target/release/arw-focus photos/ --raw --develop-recipe develop.json -v
```

### cp-dedup：去重拷贝

```bash
# 直接给源文件 + 目标目录（目标目录必须已存在）
./target/release/cp-dedup a.ARW b.ARW ~/Pictures/picked

# 从 stdin 接收源路径，复用前逐字节校验
printf '%s\n' a.ARW b.ARW | ./target/release/cp-dedup --verified ~/Pictures/picked
```

命令行和库函数 `copy_dedup` 默认采用快速检查。同名普通文件大小和 mtime 都相同就直接跳过，**即使内容不同也可能复用已有路径**。大小相同但 mtime 不同时才分块比较内容。`-v` 会标明哪些跳过仅依据元数据。

导入原片建议用 `--verified`。它对每个等长候选文件逐字节比较，只有内容完全一致才复用。库调用方可使用 `copy_dedup_verified` 或用 `publish_staged` 发布临时文件。

两种方式遇到大小不同、比较发现内容不同或文件名被符号链接占用时，都会依次尝试 `名字_1.ARW`、`名字_2.ARW` 等，按同样规则检查，不覆盖已有文件。

### photo-develop：真实传感器 RAW 显影

```bash
# 默认递归读取 ./rundata/picked 的 RAW，写到 ./rundata/developed；不是抽内嵌 JPEG
./target/release/photo-develop

# 用可复用配方做显影，并指定质量
./target/release/photo-develop shot.ARW -o rendered --recipe recipe.json --quality 95

# 只列出计划输出，不创建目录或文件
./target/release/photo-develop rundata/picked -n -v

# 只输出选片/质检指标 JSON，不写 JPEG、不创建输出目录
./target/release/photo-develop rundata/picked --stats
```

输出为 `<stem>_developed.jpg`，冲突自动加 `_1`、`_2` 且绝不覆盖。rawler 负责解码、去马赛克、as-shot 白平衡和相机校准；曝光在线性浮点阶段应用，随后做 sRGB 转换和文档化的色调/降噪/锐化近似，最后按 EXIF 摆正像素，输出 8-bit sRGB JPEG（不带旋转 EXIF）。单张坏 RAW 记为失败但继续处理后续图片。`--stats` 输出亮度、高光/暗部裁切、锐度和噪声等启发式指标。严格配方的字段范围、处理阶段、统计定义和库接口见 [`photo-develop/README.md`](photo-develop/README.md)。

### photo-rate：按美学分归档

在启动器的 `photo-rate` 页，先核对按钮下方的输入和归档路径。默认按钮为 **评分并移动原文件**，取消不会移回已归档文件。勾选试运行后，按钮变为 **仅评分并预览**。

```bash
# 默认读取 ./rundata/picked，移动到 ./rundata/rated/1..10；先 dry-run 看分数和计划
./target/release/photo-rate -n
./target/release/photo-rate

# 指定输入/输出，保留原文件名
./target/release/photo-rate ~/Pictures/picked -o ~/Pictures/rated --no-prefix

# 含 RAW 的组改用真实传感器显影图评分
./target/release/photo-rate --raw --develop-recipe recipe.json
```

默认先把 NIMA 原始分按固定区间 `3.50–5.08` 线性映射到 `1–10`（越界夹到两端），再四舍五入分到 `rundata/rated/1`…`rundata/rated/10`，文件名前加两位分数前缀（例如 `08_DSC00298.ARW`）。同目录、小写 stem 相同的 RAW 和 JPEG 成组评分，默认**移动原文件**。分桶内任一支持的照片扩展名占用了该 stem，整组统一顺延至 `_1`、`_2` 等，重复归档也保留独立的一份。请显式选择实体文件，目录扫描会跳过符号链接。`--raw` 只改变含 RAW 组的评分来源，分组、整组移动、分桶和默认 JPG 优先路径不变。详见 [`photo-rate/README.md`](photo-rate/README.md)。

### photo-retouch：NIMA 引导自动修图

```bash
# 默认读取 ./rundata/picked，候选选择后写到 ./rundata/retouched
./target/release/photo-retouch

# 先看 4 个候选分、共享参数和最终选择，不创建目录、不写文件
./target/release/photo-retouch -n -v

# 指定输入与输出目录
./target/release/photo-retouch ~/Pictures/picked -o ~/Pictures/retouched

# 基础美颜默认 0.5；调整强度，或用 0 关闭基础美颜
./target/release/photo-retouch rundata/picked --beauty 0.8
./target/release/photo-retouch rundata/picked --beauty 0

# 可选人像局部：眼周提亮 + 背景压暗（背景是人脸区域启发式，非精确抠图）
./target/release/photo-retouch rundata/picked --eyes 0.6 --background 0.4

# 真实 RAW 显影修图，并保存同名 JSON 配方
./target/release/photo-retouch rundata/picked --raw --develop-recipe develop.json --save-recipe

# 手动固定 alpha，不加载 NIMA；仍可按 --beauty/--eyes/--background 处理局部
./target/release/photo-retouch rundata/picked --alpha 0.75 --beauty 0.5 --eyes 0.6 --background 0.4
```

每组固定生成 α = 0、0.5、0.75、1.0 四个候选，NIMA 分最高者胜出，平分选更小 α；`--alpha` 给定后跳过 NIMA 和候选自动选择。统计和评分使用最大边 512 的代理图，最终把同一套参数应用到全尺寸图，以 quality 95 写出 JPEG。输入不会被移动或改写，输出重名自动加序号。

默认基础美颜为 `0.5`：只要人像效果启用，先在已摆正的全尺寸原图上检测一次人脸，默认只从人脸皮肤估计白平衡并把同一组 RGB 增益应用到整图（用 `--no-face-wb` 可单独关闭，保留美颜和自动调色）；再对皮肤区域做边缘保持磨皮、轻微提亮，排除眼睛、眉毛、嘴部和区域外像素。可选 `--eyes` 围绕五点关键点提亮眼周，`--background` 用人脸区域启发式压暗背景（不是精确抠图）；两者默认 0。不做大眼、瘦脸、液化或生成像素。`--beauty 0` 关闭基础美颜；若 `--eyes`/`--background` 也全为 0，不加载检测器，也不做白平衡，其余自动调色仍按当前参数执行。非法值或 NaN 退出码为 2。详见 [`photo-retouch/README.md`](photo-retouch/README.md)。

### photo-flow：批量修图与 run 清单

```bash
# 默认读取 ./rundata/picked，增量写入 ./rundata/flow
./target/release/photo-flow

# 指定并复用 run 目录
./target/release/photo-flow rundata/picked -o /tmp/run

# 保留历史结果，强制重新处理全部输入组
./target/release/photo-flow rundata/picked --force

# 修图完成后，最多同时处理 4 组缩略图和 RAW 统计
./target/release/photo-flow rundata/picked --jobs 4

# 主动新建独立目录：以 rundata/flow 为基名选 rundata/flow_1、rundata/flow_2……
./target/release/photo-flow rundata/picked --new-out

# 实时显示检测和逐组日志
./target/release/photo-flow rundata/picked -v

# 透传真实 RAW 显影、严格配方与手动/局部参数
./target/release/photo-flow rundata/picked --raw --develop-recipe develop.json
./target/release/photo-flow rundata/picked --alpha 0.75 --beauty 0.5 --eyes 0.6 --background 0.4

# 阶段 3：人工筛选（原生 GUI）
./review.sh
```

`--jobs <N>` 接受 1–16 的整数，默认 1（串行）。所有待处理组仍由同一个 `photo-retouch` 进程处理。修图完成后，`photo-flow` 最多同时为 N 组生成 before/after 缩略图、RAW 统计和清单条目。清单和编号保持报告顺序，调整并发数不影响增量复用。

`photo-flow` 对每个输入按 `photo-retouch` 的同 parent+stem 规则分组，在 run 目录内写出 `manifest.json`、`retouch-report.jsonl`（重名时取 `retouch-report_1.jsonl` 等）、`retouched/`（全尺寸 JPEG + 强制 `--save-recipe` 的同名配方）和 `thumbs/`（最长边 480 的 before/after JPEG）。默认增量复用 `rundata/flow/` 或 `-o` 指定的目录。输入组和修图参数相同、状态为 `ok` 且全尺寸结果和两张缩略图都在时跳过该组。全部跳过时只打印汇总，不启动修图、不生成新报告、不改写清单。`--force` 强制重跑所有组并保留历史，`--new-out` 则新建独立目录。

图片/配方碰撞由 `photo-retouch` 加 `_1`、`_2` 后缀，thumb 用续号 item id，旧 manifest items 保留并追加新项。`photo-flow` 通过 `photo-retouch --report-jsonl` 的严格 JSONL 获取每组状态、NIMA 与参数，不解析人类 stdout；before 使用报告中 `source` 和 `pixel_source` 指明的 JPEG、RAW 内嵌预览或真实显影图。RAW before 由 Retouch 从修图前的底图生成。Flow 逐个 RAW 调 `photo-develop --stats` 写入 `raw_stats`。before 或 stats 失败只让对应字段为 `null`。单组失败继续整批并退出码 1；参数、无效的既有 manifest 或 `photo-retouch` 全局错误退出码 2。同一 run 目录用 `.photo-flow.lock` 做单写锁。`-v/--verbose` 会实时转发检测和逐组日志。manifest 记录 before/after、NIMA 原始分、按 photo-rate 固定区间映射到 1–10 的参考分、配方与 raw_stats 摘要；人工筛选直接用 `./review.sh` 打开原生 GUI。详见 [`photo-flow/README.md`](photo-flow/README.md)。

### 管道串起来

```bash
# 从相机挂载目录筛选对焦在瞳孔上的 RAW，并去重拷贝到目标目录
./target/release/arw-focus /Volumes/CAMERA/DCIM -v \
  | ./target/release/cp-dedup --verified ./rundata/picked
```

## 一键筛选

插卡后直接跑：

```bash
./pick.sh            # 自动找 /Volumes/*/DCIM
./pick.sh 路径...     # 或指定 .arw/.cr2/.cr3 文件 / 目录
```

`pick.sh` 收齐入选路径后，按来源目录和小写 stem 成组复制到 `./rundata/picked/`。每张入选 RAW 会带上同目录同名的 `.JPG` 或 `.jpg`（若存在，不参与筛选）。例如已有 `x.ARW` 时，另一张卡的 `x.ARW` 和 `x.JPG` 会一起使用 `x_1`。已有 `x_1.CR3` 时，两份文件一起顺延到 `x_2`。

**Pick 强制使用 `cp-dedup --verified --photo-groups rundata/.picked-sources`**。只有来源记录、整组成员和每个文件的字节全部一致才复用。旧文件缺少记录、缺少配套或来源不同都会另存整组。清卡前请另行核对完整备份。

stdout 只列出本次入选文件的最终路径，进度和错误写到 stderr。空目录或零 PASS 时，脚本提示“本次入选 0 张，旧文件保留”并退出 0。此时 `rundata/picked/` 里可能还有之前的照片，直接运行 `./flow.sh` 会读取它们。筛选或复制失败仍返回非零。

选完后可以先 `./target/release/photo-rate -n` 看分数和移动计划，再运行 `./target/release/photo-rate` 归档到 `./rundata/rated/<分数>/`；也可以运行 `./target/release/photo-retouch` 对原图做 NIMA 引导修图，结果写到 `./rundata/retouched/`。需要真实传感器数据显影时，可用 `./target/release/photo-develop` 输出到 `./rundata/developed/`，或在 `photo-rate` / `photo-retouch` / `arw-focus` 中显式加 `--raw`（可配 `--develop-recipe`）。需要批量修图并人工筛选时，运行 `./flow.sh`（等价于 `photo-flow --raw`），再用 `./review.sh` 打开原生 GUI；在窗口中微调并导出到 `./rundata/favorites/`。

## 三阶段人工筛选流水线

把三个阶段串起来：先粗筛、再全尺寸修图、最后原生 GUI 人工收片。

```bash
# 阶段 1：AF/眼部筛选 + 去重复制到 rundata/picked/
./pick.sh /Volumes/CAMERA/DCIM

# 阶段 2：强制 RAW 真实显影，生成全尺寸修后 JPG + run 目录
# 默认输入 rundata/picked/，增量复用 rundata/flow/，加 --force 重跑全部组
./flow.sh
# 主动新建独立目录（rundata/flow_1、rundata/flow_2……）；实时日志加 -v
./flow.sh --new-out
./flow.sh -v
# 等价于 photo-flow --raw；参数可透传：
./flow.sh rundata/picked --alpha 0.75 --beauty 0.5
# 仅关闭人脸白平衡，photo-retouch 和 photo-flow 也接受同名选项
./flow.sh rundata/picked --no-face-wb

# 阶段 3：原生 GUI 人工微调、评分和导出
./review.sh                         # 最近修改的 rundata/flow 或 rundata/flow_*，默认 rundata/favorites/
./review.sh rundata/flow ~/Pictures/favorites
./review.sh rundata/flow_3 --state ~/Pictures/flow_3.review.json
```

也可以直接打开 `./target/release/phototool`（预编译包 `./bin/phototool`），在默认的 Pipeline 页依次点击 **Run pick.sh / Run flow.sh / Run review.sh**；它复用同样的三个脚本，不复制逻辑。Flow 阶段和 `photo-retouch`、`photo-flow` 标签页均可取消勾选 **Face-based white balance** 来传递 `--no-face-wb`。

阶段 2 的 `flow.sh` 执行 `photo-flow --raw "$@"`，含 RAW 的组用真实传感器显影图完成检测、评分和最终修图，并在阶段 2 就写出 `retouched/` 全尺寸 JPG 与同名配方；`thumbs/` 只是最长边 480 的审阅缩略图。阶段 3 的 `photo-review` 显示历史评分与配方摘要，并可在 Before/After 上同步缩放、平移。方向键翻页，`R` 拒绝，`F5` 刷新会核对来源身份：同源重新显影保留当前会话的滑块、三种画笔和决策，换源则隔离旧记录并提供迁移/丢弃入口。

在 **调整（Adjust）** 中调节曝光、对比度、饱和度、色温、色调与锐度。切到 **液化（Liquify）** 后，在 After 上左键拖动可推移像素。切到 **修复（Heal）** 后，左键单击或涂抹小污点可用附近纹理修补。切到 **光影（Dodge & Burn）**，选择减淡（提亮）或加深（压暗），在 After 上左键单击或拖动，松开完成一笔。光影半径为长边的 1%–30%（默认 5%），强度为 1%–100%（默认 50%）。边缘平滑衰减，多笔可以叠加。三种画笔的标签和撤销按钮显示各自笔数。移出 After 再移入会另起一笔。放大后左拖 Before 可以同步平移，Before 始终保持原样。

预览、评分和导出统一按 **全局调整（含锐化）→ 液化 → 污点修复 → 光影** 的顺序处理。**Score after** 只对最终的全尺寸 After 运行 NIMA，单独显示原始分和 photo-rate 1–10 分。**Export (A)** 将全尺寸成片导出；没有实际生效的调整（修复笔在全尺寸找不到可用纹理也算无效）时，验证 JPEG 解码后原样复制，存在生效编辑时编码为质量 95 的 JPEG。两种导出都校验文件内容，无论 mtime 是否相同，只有字节完全一致才复用已有路径。成功后才记为 Accepted。评分与导出都要求有效的 run 内成功项。若检测到成片已更换，按 F5 重新加载后再操作。预览基于缩略图，高光、锐化、局部变形和修复纹理可能与全尺寸导出不同。

`review.sh [RUN_DIR] [DEST_DIR] [--state PATH]` 直接启动 `photo-review RUN_DIR [--dest DIR] [--state PATH]` 并传递退出码，不再通过 stdout 传递复制路径。输出目录可在窗口修改，默认 `rundata/favorites`，相对路径基于进程工作目录（脚本运行时为脚本根目录）。首次导出时才创建导出目录。

审阅窗口自动把编辑和决策写入 run 同级的 **`<run 目录名>.review.json`**，例如 `rundata/flow_3.review.json`。可用 `--state PATH` 指定其他文件。相对路径按进程工作目录解析，脚本和 Pipeline 使用脚本根目录。状态文件和导出目录必须位于 run 外。输入、manifest、缩略图和 target 保持原样。

本地明文 JSON 含 item id、来源身份与成片绝对路径、大小、修改时间、Unix 设备号和 inode、Accept/Reject 决策、六个滑块和三种笔画，以及被隔离的旧记录。分享前请检查路径隐私。重新打开时仅自动恢复 id、来源身份和成片指纹都匹配的有效项；版本 1 状态文件需要手动迁移或丢弃旧记录。编辑后约 400 毫秒合并保存，正常退出时尝试写完。文件损坏、版本不支持或读取失败会提示并停用自动写回。详见 [审阅状态与恢复](photo-review/README.md#审阅状态与恢复)。

---

## 协议

代码以 [MIT](LICENSE) 发布。每个 crate 在各自目录下带有一份 `LICENSE`，可单独调整协议。`phototool` 静态链接七个工具库，因此它的二进制同样包含上述模型和 rawler，分发时受对应许可约束；GUI 只是启动器，不改变这些约束。

注意：`arw-focus` 内嵌的人脸模型 `det_10g.onnx` 来自 InsightFace，**仅限非商业学术研究使用**，不受 MIT 覆盖；`photo-rate` 内嵌的 NIMA MobileNet 模型同样没有明确的商业使用授权，按非商业/研究用途使用，不受 MIT 覆盖；`photo-retouch` 通过 `photo-rate` 库使用同一份 NIMA 模型，并在基础美颜、眼睛或背景局部任一开启时使用 `arw-focus` 的 `det_10g` 检测器，不另带权重。`arw-focus`、`photo-rate`、`photo-retouch` 分发二进制时分别受对应模型许可约束，不能用于商业产品或生产环境。详见 [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md)。

`photo-develop` 的代码本身是 MIT，但它链接的 rawler 是 **LGPL-2.1-only**。`photo-rate`、`photo-retouch` 和 `arw-focus` 通过依赖 `photo-develop` 使用真实 RAW 显影，因此这四个二进制都链接了 rawler。发布这些二进制时不能删除 rawler 的上游版权和许可声明，并需遵守其 LGPL 条款；rawler 的来源和许可说明见第三方声明。

## 测试

```bash
cargo test --workspace
```
