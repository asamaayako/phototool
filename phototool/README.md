# phototool

`phototool` 是整个 workspace 的原生 eframe/egui 图形启动器。一个窗口用标签页覆盖 `arw-focus`、`cp-dedup`、`photo-develop`、`photo-rate`、`photo-retouch`、`photo-flow`、`photo-review`：各表单提供对应 CLI 的路径和处理参数，底部控制台显示 worker 子进程的 stdout、stderr 和退出码。默认打开的 **Pipeline** 标签页把 `pick.sh`、`flow.sh`、`review.sh` 三个 shell 阶段收进同一个窗口。

GUI 本身**不执行任何图像算法，不在进程内调用工具 `run`**。每次点击 Run 都会重新启动当前 `phototool` 可执行文件，并设置 `PHOTOTOOL_WORKER=<工具 crate 名>`，由子进程调用对应库的 `Args` 和 `run`。Pipeline 页同样不复制脚本逻辑，而是用 `bash` 启动仓库/发布包根目录下的原脚本。这让 ONNX Runtime（ORT）的进程级环境、工具状态和 GUI 隔离；一次只运行一个任务。photo-retouch 的默认人脸检测仍由它原有的检测子进程隔离，真实 RAW 显影和评分流程不变，全局自动调色由 `photo-retouch` 自己处理。

它不使用 Web、TUI、webview、浏览器、HTTP 服务或网络；启动器窗口本身没有图片预览、文件选择器或持久化设置。Pipeline 的 Review 阶段会按原样启动独立的 `photo-review` 原生窗口，其中才有预览、微调、评分和导出。

## 语言与字体

启动器默认使用简体中文。顶部栏的 **语言 / Language** 选择器可以在 **中文** 和 **English** 之间即时切换，选择只在当前窗口会话中生效，不写入持久化设置。Pipeline、工具标签页、表单、按钮、状态栏、控制台标题、提示和错误外壳都会随选择重新渲染。工具 crate 名称、命令、参数、路径以及 worker 或脚本输出保持原样。

egui 自带字体不包含中文。窗口启动时会按平台搜索系统 CJK 字体，并将找到的字体作为 Proportional 和 Monospace 字体的追加回退字体使用，不替换内置 Latin 字体。macOS 搜索 Hiragino Sans GB、STHeiti 和 Arial Unicode 等常见路径，Linux 搜索 Noto Sans CJK、WenQuanYi 和 Arphic 等路径，Windows 搜索 Microsoft YaHei、SimHei 和 SimSun 等路径。字体文件不随程序打包。找不到字体时窗口仍会启动，并在顶部显示中文字体警告。

## 构建与启动

```bash
# workspace 根目录；Linux 需要 X11/Wayland 开发包，见 photo-review/README.md
cargo build --release -p phototool

# 默认 working directory 为启动时的进程 cwd
./target/release/phototool

# 启动器帮助与版本；工具本身的帮助仍经 worker 转发
./target/release/phototool --help
./target/release/phototool --version
PHOTOTOOL_WORKER=photo-retouch ./target/release/phototool --help

# 预编译包
./bin/phototool
```

窗口顶部可修改 working directory。启动任务时，该字段原样作为子进程的 `current_dir`；留空则使用 GUI 进程当前的 cwd。各表单路径字段每行一个参数，可写相对路径，它们相对这个 working directory 解析。相对的 `-o` 输出目录也写在这里，因此可用 working directory 把临时测试或实际输出指向任意目录。Pipeline 页启动脚本时 `current_dir` 是找到三脚本的仓库或发布包根目录（`pick.sh` 本身也按脚本目录定位项目），不随顶部字段改变。

注意：`PHOTOTOOL_WORKER` 存在时不会启动 GUI。正常启动图形窗口前应确保该变量未设置。

## Pipeline 页：三个 shell 阶段

启动器会在当前可执行文件的目录及其祖先目录中寻找同时包含 `pick.sh`、`flow.sh`、`review.sh` 的目录；找不到时禁用三个阶段按钮并给出错误。源码构建（`target/release/phototool`）和预编译包（`bin/phototool` 与根目录脚本）都能直接定位。三个按钮各自只运行一个阶段，运行期间所有 Run 按钮都禁用，stdout/stderr 继续显示在底部控制台。

- **1. Pick**：源 RAW 路径每行一个；留空则 `pick.sh` 使用 `/Volumes/*/DCIM`。成功后文件进入根目录的 `rundata/picked/`。
- **2. Flow**：输入路径每行一个，留空则用 `rundata/picked/`；`Run output` 对应 `-o`，留空默认复用 `rundata/flow/`（碰撞加后缀、manifest 追加）。脚本固定执行 `photo-flow --raw`，因此用真实 RAW 显影并产出全尺寸修后 JPG；勾选 `New output directory` 才传 `--new-out` 新建 `rundata/flow_N`，勾选 `Verbose live logs` 传 `--verbose` 实时显示检测和逐组日志。更细的 `--alpha`、`--beauty`、`--eyes`、`--background`、`--develop-recipe` 等仍在 PhotoFlow 标签页。
- **3. Review**：`Run directory` 留空时让 `review.sh` 选最近修改的 `rundata/flow`/`rundata/flow_*`；`Destination` 留空时用 `rundata/favorites/`。脚本把 run、`--dest` 和可选的 `--state` 传给独立的 `photo-review` 窗口，直接传递其退出码。输出目录可以在审阅窗口修改，首次导出时才创建。

Pipeline 的 Flow 阶段和 `photo-flow` 标签页均提供 **Jobs** 输入框。填写 1–16 的整数会传递 `--jobs <N>`，由 `photo-flow` 校验。留空时省略该参数，沿用默认值 1（串行）。修图完成后，`photo-flow` 最多同时为 N 组生成缩略图、RAW 统计和清单条目。

Pipeline 的 Flow 阶段和 `photo-flow` 标签页均提供 **Force**，默认不勾选。勾选后传递 `--force`，重新处理所有输入组。复用输出目录时会保留历史结果，并在 manifest 中追加新记录。

Pipeline 的 Flow 阶段、`photo-retouch` 和 `photo-flow` 标签页均默认勾选 **Face-based white balance**。取消勾选后，该入口会传递 `--no-face-wb`，跳过从人脸肤色估计白平衡和校正整图的步骤。美颜、眼周提亮、背景压暗和自动调色仍按原设置执行。

## 页面与输出

| 标签页 | 表单内容 |
| --- | --- |
| Pipeline | `pick.sh`、`flow.sh`、`review.sh` 三个阶段（默认标签页） |
| arw-focus | 输入路径、tolerance、SCRFD score、model、verbose、real RAW、develop recipe |
| cp-dedup | 源路径与目的目录（每行一个）、verbose。使用默认快速模式，逐字节校验可用 Pipeline Pick 或命令行 `--verified` |
| photo-develop | 输入、输出目录、recipe、JPEG quality、dry-run、verbose、stats |
| photo-rate | 输入、输出目录、NIMA model、dry-run、no-prefix、verbose、real RAW、develop recipe |
| photo-retouch | 输入、输出目录、NIMA model、beauty、Face-based white balance、eyes、background、alpha、dry-run、verbose、real RAW、develop recipe、save-recipe、report JSONL |
| photo-flow | 输入、run 输出目录、Jobs、Force、real RAW、develop recipe、alpha、beauty、Face-based white balance、eyes、background、NIMA model |
| photo-review | `photo-flow` run 目录、`--dest` 输出目录（默认工作目录下的 `rundata/favorites`）、`--state` 审阅状态文件 |

Pipeline 和七个工具页的每个文本框独立记录光标、选区和撤销历史。切换语言不改变这些记录。顶部工作目录在各页共用。

`photo-rate` 页在按钮下方显示按工作目录展开的输入路径和归档目标。默认点击 **评分并移动原文件** 会把评分成功的原文件从 `rundata/picked/` 移入 `rundata/rated/` 下的分数目录。取消不会移回已归档的文件。勾选 **试运行** 后按钮变为 **仅评分并预览**，只输出计划，不创建目录或移动文件。

### 运行时间与取消

状态栏和控制台保留启动时的任务名、耗时、退出码或 Unix 信号编号。切换标签页、修改表单或切换语言不会改变结果。对可确定的输出目录按启动时的工作目录展开。试运行和仅统计不显示输出目录。Flow 的 `--new-out` 由子工具选名，请看实际日志。Review 可在窗口内改变导出目录。

- 正常退出 0 显示“已完成”。Develop、Retouch、Rate、Flow 的单工具任务退出 1 显示“部分失败”。其他非零或信号退出显示“执行失败”。脚本保留实际退出码或信号。
- 点击 **取消** 后显示“正在停止”，任务结束前不能启动第二个任务。监控线程确认中止后才显示“已取消”。任务已自行结束时，迟到的请求不改变结果。
- 取消或关闭启动器时，Develop、Retouch、Rate 的 worker 和两个 Review 入口会先收到停止通知，最多等待 2 秒。前三个工具在发布前或组间响应并返回 130。其他脚本和工具直接进入进程组终止流程。macOS 和 Linux 上向独立进程组发送 TERM，约 200 毫秒后发送 KILL 并回收主进程。脱离该组的后代可能继续运行。主进程自然退出后，控制台最多再收集约 250 毫秒的输出。
- 已发布的照片保留，Rate 不会将归档移回。强杀可能留下隐藏的 `.photo-*.part` 或 `.photo-review-*.part`。如遇 `.photo-retouch.pending` 或 `.photo-rate.pending`，请先按[中断恢复说明](../MANUAL.zh-CN.md#取消后目录里有临时文件)核对整组。

两个 Review 入口均可填写 **状态文件（--state）**。留空时默认使用 run 同级的 `<run 目录名>.review.json`，例如 `rundata/flow_3.review.json`。相对路径按 Pipeline 脚本根目录或单工具页 Working directory 解析。状态文件和导出目录必须位于 run 外，输入、manifest、缩略图和 target 都保持原样。

本地明文 JSON 自动保存 item id、含绝对路径的目标指纹、决策、全局滑块和三种画笔。分享时请留意路径隐私。重启只恢复 id 和指纹均匹配的有效记录。评分和导出提示不保存。损坏、版本不支持或读取失败会提示并停止自动写回。详见 [审阅状态与恢复](../photo-review/README.md#审阅状态与恢复)。

两个 Review 入口共用独立窗口。预览、评分和导出只对 After 依次执行全局调整（含锐化）、液化、修复和光影（Dodge & Burn）。滑块只对 after 调整曝光、对比度、饱和度、色温、色调和锐度。`Score after` 对全尺寸调整结果运行 NIMA，显示原始分和 photo-rate 参考分。`Export (A)` 原样复制未调整的成片或导出质量 95 的全尺寸 JPEG。按 [`cp-dedup` 规则](../cp-dedup/README.md) 去重，重复导出字节相同的 JPEG 会复用已有路径，冲突时加序号。Reject (R) 不导出。审阅窗口不再向 stdout 发送复制路径，运行期间占用唯一任务槽。

`photo-flow` 的 worker 从自身可执行文件所在目录查找同级 `photo-retouch` 和 `photo-develop`，因此源码构建（`target/debug` 或 `target/release`）与预编译包（`bin/`）都直接可用。

## 无界面 worker

同一个二进制也是 worker 入口，适合脚本或无显示环境：

```bash
# 参数、stdout/stderr、退出码沿用 photo-retouch
PHOTOTOOL_WORKER=photo-retouch ./target/release/phototool rundata/picked --raw --develop-recipe develop.json

# 批量修图时只关闭人脸白平衡
PHOTOTOOL_WORKER=photo-flow ./target/release/phototool rundata/picked --no-face-wb

# 默认人脸检测走 photo-retouch 自己的检测子进程
PHOTOTOOL_WORKER=photo-retouch ./target/release/phototool /tmp/photo.jpg

# 其他工具同理；未知工具名退出码 2
PHOTOTOOL_WORKER=cp-dedup ./target/release/phototool /tmp/src /tmp/dst
```

worker 收到 `PHOTOTOOL_WORKER=photo-review` 时会打开独立的原生审阅窗口，因此它不是无显示工具，需要图形会话。

## 库入口

本 crate 同时提供 lib 与 bin：

- `phototool::run_from_env()`：存在 `PHOTOTOOL_WORKER` 时执行 worker 并返回退出码，否则返回 `None`。
- `phototool::gui::run()`：启动原生窗口。
- `phototool::form`：`Tool`、`Forms` 和各表单到 argv 的确定性构造，供 headless 测试使用。
- `phototool::pipeline`：`PipelineStage`、`PipelineForm`、脚本根目录查找和最新 flow 目录解析，供 Pipeline 页及 headless 测试使用。
- `phototool::worker`：`WORKER_ENV`、`parse_tool_args`、`run_tool`、`run_named`、`run_from_env`。

workspace 内七个工具也各自公开 `Args` 与 `run(args) -> anyhow::Result<u8>`；所有 CLI `main` 只是解析参数、调用库并按原规则打印错误，原有根级公开 API 保留。

## 测试

```bash
CARGO_HOME=/tmp/cargo-home-phototool-gui cargo test --workspace --locked
# 只跑启动器测试：不创建窗口，无显示环境也可执行
CARGO_HOME=/tmp/cargo-home-phototool-gui cargo test -p phototool --locked
```

本 crate 的 headless 测试覆盖：七个工具表单的完整参数构造、每个表单产物能被对应 crate 的 `Args` 解析、Pipeline 三阶段参数/带空格路径/最新 flow 目录、仓库与发布布局的脚本定位、worker 分发实际执行 cp-dedup、未知 worker 错误、控制台按行接收 stdout/stderr、耗时格式和脚本退出状态。在 Unix 上还会用临时脚本和 `sleep` 验证取消、子进程终止和再次运行。GUI 行为与真实 worker 冒烟另行在 `/tmp` 输入上验证，不改用户图片目录。
