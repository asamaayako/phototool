## 下载

预编译包：

- `phototool-aarch64-apple-darwin.tar.gz` — macOS arm64
- `phototool-x86_64-unknown-linux-gnu.tar.gz` — Linux x86_64
- `SHA256SUMS` — 校验和

解压后二进制在 `bin/`（`arw-focus`、`cp-dedup`、`photo-develop`、`photo-rate`、`photo-retouch`、`photo-flow`、`photo-review`、`phototool`），根目录有 `MANUAL.zh-CN.md`、`pick.sh`、`flow.sh`、`review.sh`。`photo-develop` 用 rawler 解码真实传感器 RAW，按严格 JSON 配方做完整分辨率 sRGB JPEG 显影，并按 EXIF 摆正像素；`--stats` 只输出选片/质检指标 JSON。`arw-focus` 默认看内嵌预览，`--raw` 改用真实显影图，`--develop-recipe` 指定配方。`photo-rate` 默认按 JPG/RAW 内嵌预览评分，`--raw` 可改用真实传感器显影图；`photo-retouch` 默认处理 JPEG 或 RAW 内嵌预览，`--raw` 可让检测、评分和最终修图都使用真实显影图，`--save-recipe` 写 version 2 可回放的同名 JSON 配方，`--alpha` 可手动固定强度并跳过 NIMA，`--report-jsonl` 可写每组一行 JSON 的机器可读报告。默认以 `--beauty 0.5` 检测人脸，只从人脸皮肤估计白平衡并把增益应用到整图，再在皮肤 mask 内做磨皮和轻微提亮；可用 `--eyes`/`--background` 做眼周提亮和背景压暗（默认关闭）。全局自动调色以拉伸、gamma 后的实际中位亮度为轴做 S 型对比度曲线（强度 0.80），饱和度 1.20；unsharp radius 按全尺寸最长边相对 512 代理图等比放大，避免成片在缩略图上锐利、全尺寸发灰。

默认操作目录统一收进仓库根 `rundata/`：输入 `rundata/picked/`，显影 `rundata/developed/`，评分分桶 `rundata/rated/`，修图 `rundata/retouched/`，流水线 `rundata/flow/`（`--new-out` 为 `rundata/flow_N/`），导出 `rundata/favorites/`。各 CLI、`pick.sh`/`flow.sh`/`review.sh`、GUI 表单和 `phototool` Pipeline 的默认值同步更新；`arw-focus` 和 `cp-dedup` 仍使用显式路径参数。

新增 `--no-face-wb`，可在 `photo-retouch`、`photo-flow` 或 `./flow.sh` 中单独关闭默认启用的人脸白平衡。美颜、其他局部效果和自动调色照常执行。GUI 的 Pipeline → Flow、`photo-retouch` 和 `photo-flow` 页可取消勾选 **Face-based white balance**。关闭时配方记录 `"face_wb": false`，旧配方默认开启。

`photo-flow` 一条命令批量调用 `photo-retouch`：按同 parent+stem 分组，默认增量复用 `rundata/flow/`（输入和参数指纹相同、状态为 ok 且结果齐全的组跳过；`--force` 强制全部重跑并保留历史；重名图片/配方加后缀，manifest 保留旧项并追加，缩略图 item id 续号，同一 run 目录有 `.photo-flow.lock` 单写锁）；需要每次新建独立目录时显式加 `--new-out`。生成 `manifest.json`、before/after 缩略图、全尺寸结果和配方 JSON，并调用 `photo-develop --stats` 汇总 RAW 指标；manifest 记录 NIMA 原始分和 photo-rate 1–10 参考分，不联网、不移动或改写输入。before 缩略图使用 `photo-retouch` 实际选中的 `source`，`--raw` 的 RAW 组会用同一显影配方生成，避免拿同组相机 JPG 冒充 before。人工筛选由 `photo-review` 原生 GUI 与 `review.sh` 完成。`-v/--verbose` 实时转发检测与逐组日志。透传 `--raw`、`--develop-recipe`、`--alpha`、`--beauty`、`--no-face-wb`、`--eyes`、`--background`、`--model`，单组失败不中断整批。

新增统一原生 GUI 启动器 `phototool`：一个 eframe/egui 窗口以标签页覆盖以上七个工具，每个表单暴露对应 CLI 的全部选项；默认 Pipeline 标签页把 `pick.sh`、`flow.sh`、`review.sh` 三个阶段收进同一窗口（脚本根目录自动定位，Flow 固定 `--raw`、默认复用 `rundata/flow/`，可勾选 `--new-out` 与 `--verbose`，Review 由脚本传递 run 和导出目录）。顶部可设置 working directory（默认启动时的进程 cwd）并应用到单工具 worker 子进程，底部控制台显示 stdout/stderr 与退出码，一次只运行一个任务。GUI 不在进程内执行工具算法：每次 Run 都重启当前可执行文件并设置 `PHOTOTOOL_WORKER=<工具 crate 名>`，由子进程调用对应库的 `Args`/`run`。photo-retouch 默认人脸检测仍在自己的子进程隔离，真实 RAW 显影和评分流程不变，全局 auto 参数与前文一致；`photo-flow` 仍从同目录找 `photo-retouch`/`photo-develop`。两个 Review 入口均在独立窗口完成微调与导出。启动器自身支持 `--help`/`--version`，工具帮助仍通过 `PHOTOTOOL_WORKER` 转发。启动器无 Web/TUI/HTTP/网络/文件选择器/持久化设置；`phototool` 启动器与 `photo-review` 窗口默认简体中文，顶部语言选择器可即时切换 English，只改变界面文字，不改变路径、参数或处理结果，也不保存语言偏好。界面使用系统 CJK 字体回退，找不到字体时会给出警告。worker 模式可用于无显示环境，但 `photo-review` worker 仍需图形会话。

八个 crate 现在都提供统一库入口：`Args` 实现 `clap::Parser`，`run(args) -> anyhow::Result<u8>` 返回原退出码；七个 `main` 保持原来的参数、帮助文本和错误前缀，现有根级公开 API 保留，`cp-dedup` 新增库入口且版本仍为 `0.0.1`。

新增 `cp-dedup` 在目标同名文件大小和 mtime 都相同时直接跳过；大小相同但 mtime 不同时分块比较内容，字节相同就复用已有路径，内容不同才尝试 `_1`、`_2` 后缀。

`photo-review` 与三阶段脚本：`flow.sh` 执行 `photo-flow --raw "$@"`，阶段 2 默认从 `rundata/picked/` 生成并复用 `rundata/flow/`（`-v/--verbose` 实时日志，`--new-out` 才新建 `rundata/flow_N`），强制真实 RAW 显影并在阶段 2 写出全尺寸修后 JPG；`review.sh [RUN_DIR] [DEST_DIR]` 启动原生 eframe/egui 人工筛选窗口（无 Web/TUI/HTTP/网络），显示 before/after 480 缩略图、NIMA、photo-rate 参考分、状态与配方摘要。两侧同步缩放和平移，方向键翻页，`R` 拒绝。六个滑块只调整 after。**液化（Liquify）** 可手动推移像素，**修复（Heal，Spot Healing）** 可左键单击或涂抹小污点，用附近纹理羽化修补。两种画笔均支持调节半径和强度、单独撤销和重置，笔画按 item id 在会话内保留。预览、`Score after` 和全尺寸 `Export (A)` 统一按 **全局调整（含锐化）→ 液化 → 污点修复** 的顺序处理，before 保持不变。`Export (A)` 通过 `cp-dedup` 库直接去重导出至 `--dest`，重复导出字节相同的 JPEG 会复用已有路径，首次导出才创建目录，不再通过 stdout 传递路径。会话不改写 run 和输入。

`photo-flow` 新增 `--jobs <N>`（1–16，默认 1）：修图仍由单个 `photo-retouch` 进程完成，之后按上限并行生成缩略图、RAW 统计和清单条目，条目顺序与增量复用不变。`phototool` 的 Photo Flow 表单和 Pipeline Flow 阶段新增 **Force** 复选框，勾选后传 `--force` 重跑全部输入。`photo-review` 增加滑块/导出互斥、重载前目标指纹校验、取消与中断清理、超大缩略图限制、JPEG 身份导出校验；目标目录中的符号链接按占用文件名处理，不覆盖/不跟随。

## 许可提醒

- 本项目代码（包括 `arw-focus`、`cp-dedup`、`photo-develop`、`photo-rate`、`photo-retouch`、`photo-flow`、`photo-review`、`phototool`）以 MIT 发布。
- `photo-develop` 及其被 `photo-rate` / `photo-retouch` / `arw-focus` / `phototool` 复用时链接的 **rawler 0.8 为 LGPL-2.1-only**（crates.io / 上游 dnglab 项目），不是 MIT。分发这些二进制时保留 rawler 的上游版权和许可声明，并遵守其 LGPL 条款；详情见包内 `THIRD_PARTY_NOTICES.md` 和 `photo-develop/RAWLER_LICENSE`。`phototool` 把这些库链接进同一二进制，因此同样适用。
- `arw-focus` 二进制内嵌 InsightFace `buffalo_l` 模型包中的 `det_10g.onnx`；`photo-retouch` 在 `--beauty`/`--eyes`/`--background` 任一大于 0 时通过 `arw-focus` 库复用同一模型，不另带权重；`phototool` 链接这些库，因此它的二进制也包含该模型。该公开预训练权重**仅限非商业学术研究使用**，不得用于商业产品或生产环境；商用需单独取得模型授权。
- `photo-rate` 二进制内嵌 NIMA MobileNet 模型 `nima_mobilenet_aesthetic.onnx`；`photo-retouch` 通过 `photo-rate` 库复用同一份模型，不另带权重；`phototool` 链接这些库，因此它的二进制也包含该模型。该模型没有明确的开源许可，按非商业/学术研究用途使用，**不得用于商业产品或生产环境**；商用需向权利人取得授权或替换模型。这些二进制的分发均受此模型许可约束。
- 详见包内 `README.md` 与 `THIRD_PARTY_NOTICES.md`。
