# phototool 中文用户手册

本文介绍 phototool workspace 中的八个可执行文件、三个 shell 阶段、数据目录和两个原生 GUI。命令默认从当前工作目录解析相对路径。示例均假设已经位于源码根目录，或者位于解压后的 Release 包根目录。

## 目录

- [概览和三阶段流程](#概览和三阶段流程)
- [安装、构建和许可](#安装构建和许可)
- [目录约定和安全写入](#目录约定和安全写入)
- [完整操作流程](#完整操作流程)
- [命令行工具参考](#命令行工具参考)
- [RAW、JPEG、评分和修图行为](#rawjpeg评分和修图行为)
- [图形界面](#图形界面)
- [故障排查和常见问题](#故障排查和常见问题)
- [相关文档](#相关文档)

## 概览和三阶段流程

phototool 由七个专用工具和一个统一启动器组成。

| 工具 | 主要用途 | 典型结果 |
| --- | --- | --- |
| `arw-focus` | 读取 Sony ARW、Canon CR2、CR3 的对焦元数据，判断 AF 点或合焦框是否靠近人眼关键点 | stdout 输出通过筛选的 RAW 路径 |
| `cp-dedup` | 把筛选结果安全复制到目录，处理重名和重复内容 | 目标目录中的最终路径 |
| `photo-develop` | 用 rawler 解码真实传感器 RAW，套用 JSON 显影配方 | 完整分辨率、正立的 sRGB JPEG |
| `photo-rate` | 用 NIMA 给 RAW/JPEG 成组评分并按 1–10 分归档 | `rundata/rated/1` 到 `rundata/rated/10`，默认移动输入 |
| `photo-retouch` | 生成固定四档自动修图候选，用 NIMA 选档并输出 JPEG | `rundata/retouched/` 中的全尺寸结果和可选配方 |
| `photo-flow` | 批量编排 `photo-retouch`，补齐缩略图、RAW 统计和 manifest | 一个可复用的 `rundata/flow*` run 目录 |
| `photo-review` | 在原生窗口逐张比较、微调、评分和导出 | 导出到 `rundata/favorites/` 或自定义目录 |
| `phototool` | 以标签页运行七个工具，并提供 Pipeline 页面 | worker 控制台和独立 `photo-review` 窗口 |

推荐的三阶段流程如下。

1. **Pick** 使用 `pick.sh`。从相机卡或指定目录中筛出对焦元数据落在人眼附近的 RAW，并用 `cp-dedup` 复制到 `rundata/picked/`。
2. **Flow** 使用 `flow.sh` 或直接使用 `photo-flow`。批量修图，生成全尺寸 after、before/after 缩略图、配方、RAW 统计和 `manifest.json`。
3. **Review** 使用 `review.sh` 或直接使用 `photo-review`。人工查看结果，只对 after 做微调，按需要评分并导出最终 JPEG。

也可以跳过 Pick，直接把已有 JPEG 或 RAW 交给 `photo-rate`、`photo-retouch` 或 `photo-flow`。只有 `flow.sh` 和 Pipeline 页的 Flow 阶段强制使用 `--raw`。

## 安装、构建和许可

### 从源码构建

需要 Rust stable 工具链和 Cargo。workspace 使用 Rust edition 2024，建议使用锁文件构建。

```bash
git clone <仓库地址> phototool
cd phototool
cargo build --release --locked
```

构建后会得到以下文件。

```text
target/release/
├── arw-focus
├── cp-dedup
├── photo-develop
├── photo-rate
├── photo-retouch
├── photo-flow
├── photo-review
└── phototool
```

检查具体工具的参数和退出码。

```bash
./target/release/arw-focus --help
./target/release/photo-flow --help
./target/release/photo-review --help
./target/release/phototool --help
```

运行 workspace 测试。

```bash
cargo test --workspace --locked
```

`pick.sh` 和 `flow.sh` 在源码根目录运行时会尝试自动执行 `cargo build --release`。`review.sh` 会构建 `photo-review`。手动构建整个 workspace 可以避免 `photo-flow` 查找同目录的 `photo-retouch` 和 `photo-develop` 时缺少兄弟可执行文件。

### 预编译包

当前 Release workflow 构建两个目标。

- macOS arm64，目标名 `aarch64-apple-darwin`
- Linux x86_64，目标名 `x86_64-unknown-linux-gnu`

解压后的目录结构如下。

```text
phototool-<target>/
├── bin/
│   ├── arw-focus
│   ├── cp-dedup
│   ├── photo-develop
│   ├── photo-rate
│   ├── photo-retouch
│   ├── photo-flow
│   ├── photo-review
│   └── phototool
├── pick.sh
├── flow.sh
├── review.sh
├── README.md
├── LICENSE
├── THIRD_PARTY_NOTICES.md
├── arw-focus/README.md 和 LICENSE
├── cp-dedup/README.md 和 LICENSE
├── photo-develop/README.md、LICENSE 和 RAWLER_LICENSE
├── photo-rate/README.md 和 LICENSE
├── photo-retouch/README.md 和 LICENSE
├── photo-flow/README.md 和 LICENSE
├── photo-review/README.md 和 LICENSE
└── phototool/README.md 和 LICENSE
```

在包根目录运行脚本或二进制。

```bash
cd phototool-<target>
./pick.sh /Volumes/CAMERA/DCIM
./bin/photo-flow --help
./bin/phototool
```

Release workflow 当前复制根 README 和各 crate README，手册文件是否随包发布取决于后续打包配置。源码仓库中的手册链接位于根 README。

### GUI 系统依赖

命令行工具在 macOS arm64 和 Linux x86_64 上运行，不需要 Node.js、浏览器或网络服务。`photo-review` 和 `phototool` 需要图形会话。Linux 从源码构建原生窗口时需要 X11、Wayland、OpenGL、EGL 和 `pkg-config` 开发包。Debian 或 Ubuntu 可以使用下面的依赖集合。

```bash
sudo apt-get update
sudo apt-get install -y --no-install-recommends \
  pkg-config libssl-dev \
  libx11-dev libx11-xcb-dev libxcb1-dev \
  libxcb-render0-dev libxcb-shape0-dev libxcb-xfixes0-dev \
  libxcb-icccm4-dev libxcb-image0-dev libxcb-keysyms1-dev \
  libxcb-randr0-dev libxcb-xkb-dev \
  libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev \
  libgl1-mesa-dev libegl1-mesa-dev
```

macOS 构建文档没有列出额外系统包。运行 GUI 仍需要可用的桌面会话和图形驱动。

### 模型和许可

代码和各 crate 自身的许可证是 MIT，详细条款见根目录和各 crate 目录下的 `LICENSE`。二进制还包含或链接了独立许可的组件。

| 组件 | 使用位置 | 约束 |
| --- | --- | --- |
| SCRFD `det_10g.onnx` | `arw-focus`，以及启用人像效果时的 `photo-retouch`，`phototool` 也会带入 | InsightFace 公开权重按非商业学术研究用途使用。商业产品或生产环境需要另行取得授权或更换模型 |
| NIMA MobileNet `nima_mobilenet_aesthetic.onnx` | `photo-rate`、`photo-retouch`、`photo-review` 的评分路径，`phototool` 也会带入 | 公开权重没有明确的开源商业授权，按非商业学术研究用途使用。商业产品或生产环境需要另行取得授权或更换模型 |
| rawler 0.8 | `photo-develop`，以及通过它使用 RAW 的 `photo-rate`、`photo-retouch`、`arw-focus` 和 `phototool` | `LGPL-2.1-only`，不属于 MIT。分发相关二进制时保留版权、许可证和上游来源，随包的 `photo-develop/RAWLER_LICENSE` 只覆盖 rawler |
| eframe/egui | `photo-review`、`phototool` | 上游采用 MIT OR Apache-2.0 双许可证 |

`photo-flow` 自身不内嵌模型或 rawler。它通过同目录子进程调用 `photo-retouch` 和可选的 `photo-develop`。完整说明见 [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md)。默认模型内嵌在二进制中，程序运行时不联网下载模型。

## 目录约定和安全写入

### `rundata/` 是操作数据根目录

默认目录都相对于执行进程的当前工作目录。使用脚本时脚本会先切换到脚本根目录，因此源码仓库和 Release 包各自拥有自己的 `rundata/`。

| 目录 | 写入者 | 内容和注意事项 |
| --- | --- | --- |
| `rundata/picked/` | `pick.sh`、手动 `cp-dedup` | 从卡复制来的入选 RAW，以及 `pick.sh` 找到的同目录同 stem `.JPG` 或 `.jpg`。输入卡上的文件保持原样 |
| `rundata/developed/` | `photo-develop` | 真实 RAW 显影产生的 `<stem>_developed.jpg` |
| `rundata/rated/1/` 到 `10/` | `photo-rate` | 按映射分归档的整组 RAW/JPEG。正式运行会移动输入 |
| `rundata/retouched/` | `photo-retouch` | 自动修图的全尺寸 JPEG，可带同名 version 2 JSON 配方 |
| `rundata/flow/` | `photo-flow`、`flow.sh` | 默认复用的 run，包含 manifest、报告、缩略图、全尺寸结果和配方 |
| `rundata/flow_1/`、`flow_2/` 等 | `photo-flow --new-out` | 独立的新 run。编号从第一个未占用的目录开始 |
| `rundata/favorites/` | `photo-review` 导出 | 人工确认后的长期成片。默认在第一次成功导出时创建 |

原始卡输入目录和操作目录是两类路径。名称形如 `sd-card-*` 的目录可以作为 `pick.sh` 或工具的输入，但它不是 `rundata/` 下的操作目录。工具的默认输入是 `rundata/picked/`，`pick.sh` 无参数时只自动查找 `/Volumes/*/DCIM`。例如仓库中的卡片测试目录需要显式传入。

```bash
./pick.sh ./sd-card-2026-12
```

不要把原始卡目录改名成 `rundata/picked/` 来代替导入。这样会绕过 `pick.sh` 的去重复制，也会让后续工具把原始卡文件当作可写操作数据来使用。

### 相对路径和工作目录

直接执行二进制时，下面的默认路径都相对于当前 shell 的工作目录。

```bash
./target/release/photo-develop       # ./rundata/picked -> ./rundata/developed
./target/release/photo-retouch       # ./rundata/picked -> ./rundata/retouched
./target/release/photo-flow          # ./rundata/picked -> ./rundata/flow
./target/release/photo-review RUN   # --dest 默认 ./rundata/favorites
```

`pick.sh`、`flow.sh`、`review.sh` 会切换到自身所在的根目录。`phototool` 的单工具标签页使用顶部的 Working directory 作为子进程当前目录，路径栏里的相对路径相对于它解析。Pipeline 页运行脚本时固定使用找到的仓库或 Release 包根目录，顶部 Working directory 不改变 Pipeline 的脚本根目录。

### 分组、命名和碰撞

`photo-rate`、`photo-retouch` 和 `photo-flow` 按“所在父目录 + 小写 stem”把同一张照片的 RAW 和 JPEG 组成一组。不同目录中的同名文件属于不同组。支持的扩展名为 `.arw`、`.cr2`、`.cr3`、`.jpg`、`.jpeg`，大小写不敏感。

各工具的碰撞处理如下。

- `cp-dedup` 先检查同名普通文件。大小和 mtime 相同会直接复用已有文件。大小相同而 mtime 不同会分块比较内容。大小或内容不同则尝试 `_1`、`_2` 等后缀。
- `cp-dedup` 遇到符号链接会把该文件名视为已占用。它先写隐藏临时文件，再以不覆盖方式发布，任何情况下都不会覆盖已有路径。
- `photo-develop` 输出 `<stem>_developed.jpg`，已有路径或本批重名时使用 `_1`、`_2` 等后缀。
- `photo-retouch` 输出 `<stem>_retouched.jpg`。启用 `--save-recipe` 时 JPEG 和 JSON sidecar 一起使用同一序号，已有文件不会被覆盖。
- `photo-rate` 正式运行会移动文件，目标重名时加 `_1`、`_2`。跨文件系统时退化为复制后删除。
- `photo-flow` 复用 run 时保留旧 manifest 条目。新全尺寸结果和配方沿用 `photo-retouch` 的序号规则，缩略图使用新的 item id，报告使用 `retouch-report_1.jsonl` 等新文件名。
- `photo-review` 导出会使用经过内容校验的去重逻辑。相同字节复用已有路径，冲突内容使用序号，已有文件保持不变。

### Flow run 文件

一个典型 run 如下。

```text
rundata/flow/
├── .photo-flow.lock
├── manifest.json
├── retouch-report.jsonl
├── retouched/
│   ├── DSC00298_retouched.jpg
│   └── DSC00298_retouched.json
└── thumbs/
    ├── 0001-before.jpg
    └── 0001-after.jpg
```

`manifest.json` 是 version 1。它保存 item id、来源、全尺寸 target、配方路径、before/after 缩略图路径、NIMA 原始分、photo-rate 参考分、人脸数、实际参数、RAW 统计、状态和错误。路径通常相对于 run 根目录。

`retouch-report.jsonl` 是 `photo-retouch --report-jsonl` 产生的机器可读中间报告，每组一行。`photo-flow` 会强制打开 `--save-recipe`，并在报告文件已存在时选择带序号的新报告。全部输入组被增量跳过时，程序不会启动修图子进程，也不会生成新报告或重写 manifest。

同一个 run 同时只允许一个 `photo-flow` 写入。`.photo-flow.lock` 文件会保留，操作系统锁在进程结束时释放。锁文件存在本身不代表故障，也不要通过删除它来绕过并发保护。

## 完整操作流程

### 从相机卡导入 RAW

先确认脚本可执行，目标目录由脚本自动创建。

```bash
cd /path/to/phototool
./pick.sh /Volumes/CAMERA/DCIM
find rundata/picked -maxdepth 1 -type f -print | sort
```

插入一张相机卡后也可以省略参数。

```bash
./pick.sh
```

无参数时脚本会在 `/Volumes/*/DCIM` 中寻找卡。找到零张或多张卡时会报错并要求手动指定。脚本把 `arw-focus` 的 PASS 路径接给 `cp-dedup`，边筛选边复制。每张 PASS RAW 之后会尝试补入同目录同 stem 的 `.JPG` 或 `.jpg`，这张 JPEG 只作为配套文件，不参与对焦筛选。`.JPEG` 后缀不会被这个脚本自动补入。

只想查看筛选结果而暂时不复制时，可以单独运行 `arw-focus`。

```bash
./target/release/arw-focus /Volumes/CAMERA/DCIM -v > picked.txt
wc -l picked.txt
```

### 用 RAW 运行 Flow

`flow.sh` 固定执行 `photo-flow --raw`。含 RAW 的组会使用真实传感器显影图完成检测、评分和最终修图。

```bash
./flow.sh
find rundata/flow -maxdepth 2 -type f -print | sort
```

默认输入是 `rundata/picked/`，默认输出是 `rundata/flow/`。再次执行会根据输入和参数指纹复用已经完成且结果齐全的组。

需要实时查看检测和逐组日志时使用 `-v`。

```bash
./flow.sh -v
```

需要在保留旧 run 的同时重新处理全部输入组时使用 `--force`。

```bash
./flow.sh --force
```

需要每次建立独立 run 时使用 `--new-out`。默认会按 `rundata/flow`、`rundata/flow_1`、`rundata/flow_2` 的顺序选择未占用目录。

```bash
./flow.sh --new-out --jobs 4
```

`--jobs 4` 只控制修图子进程完成后生成缩略图、RAW 统计和清单条目的并发组数。修图本身仍由一个 `photo-retouch` 子进程批量执行。默认值是 1，允许范围是 1 到 16。并行后处理会增加同时显影的内存压力。

### 打开 Review

省略参数时，`review.sh` 会从 `rundata/flow` 和 `rundata/flow_*` 中选择最近修改的目录，默认导出目录为 `rundata/favorites/`。

```bash
./review.sh
```

也可以明确指定 run 和初始导出目录。

```bash
./review.sh rundata/flow ~/Pictures/favorites
```

窗口内可以再次修改 Output directory。目录第一次成功导出时才创建。审阅只读取 run 的 manifest、缩略图和全尺寸 target，不改写 run 或输入文件。

### 人工调整、评分和导出

1. 在左右两侧比较 Before 和 After。两侧缩放和平移同步。
2. 在调整（Adjust）中调节曝光、对比度、饱和度、色温、色调和锐度。需要局部推移像素时切到液化（Liquify），在 After 上按住左键拖动。
3. 需要去除痘印或灰尘点时切到修复（Heal），让圆环中心对准污点，在 After 上左键单击或短距离涂抹。Before 保持原样。
4. 点击 Score after，用 NIMA 检查全尺寸成片。预览、评分和导出都按 **全局调整（含锐化）→ 液化（Liquify）→ 污点修复（Heal）** 的顺序处理。窗口显示最终 After 的 NIMA 原始分和映射后的 photo-rate 参考分。
5. 满意后点击 Export (A)，或结束编辑后按 `A`。无调整时会验证 JPEG 并原样去重导出。存在调整时会以质量 95 编码全尺寸 RGB JPEG。
6. 不保留当前项时点击 Reject (R)，或按 `R`。Reject 只记录当前会话决策，不删除 run 文件，也不会自动翻页。

导出成功或复用同内容路径后，当前项才标记为 Accepted。导出不会把路径写到 stdout。

### JPEG-only 流程

已有相机 JPEG 时可以跳过 `pick.sh` 和真实 RAW 显影。下面的命令把 JPEG 目录交给没有 `--raw` 的 `photo-flow`。

```bash
mkdir -p rundata/jpeg-input
cp /path/to/jpeg/*.JPG rundata/jpeg-input/

./target/release/photo-flow rundata/jpeg-input \
  --out rundata/flow_jpeg -v
./review.sh rundata/flow_jpeg rundata/favorites-jpeg
```

`photo-flow` 仍会使用 `photo-retouch` 的 NIMA 选档和自动调色，但来源是 JPEG 全尺寸像素。`rundata/flow_jpeg` 符合 `review.sh` 的 `flow_*` 查找规则，也可以直接把它传给 `photo-review`。

如果只需要自动修图而不需要 run 清单，可以直接运行。

```bash
./target/release/photo-retouch rundata/jpeg-input \
  --output rundata/retouched-jpeg --save-recipe -v
```

### Dry-run 和检查命令

下面的命令用于在写入前检查输入、输出计划和评分。它们不会创建相应的输出文件。

```bash
# 只看对焦筛选结果，日志在 stderr
./target/release/arw-focus rundata/picked -v > /tmp/passed.txt

# 只查看 RAW 显影输出计划
./target/release/photo-develop rundata/picked \
  --output /tmp/developed -n -v

# 输出每个 RAW 的显影指标 JSON，不创建 JPEG
./target/release/photo-develop rundata/picked --stats > /tmp/raw-stats.jsonl

# 只评分并查看 photo-rate 的移动计划
./target/release/photo-rate -n -v

# 计算四个修图候选并查看选择，不写 JPEG
./target/release/photo-retouch -n -v

# 查看完整参数帮助
./target/release/photo-flow --help
./target/release/phototool --help
```

`photo-flow` 没有 `--dry-run` 选项。需要只检查 flow 输入时，可以先用 `photo-retouch -n`、`photo-develop --stats` 和 `photo-rate -n` 检查，再决定是否运行 flow。

## 命令行工具参考

所有工具都支持 `-h, --help` 和 `-V, --version`。相对路径都使用进程当前工作目录，除非特别说明。

### `arw-focus`

#### 输入和输出

输入是一个或多个 RAW 文件或目录。目录递归查找 `.arw`、`.cr2`、`.cr3`，扩展名不区分大小写。stdout 每行输出一个 PASS 路径，日志和错误走 stderr。工具只筛选，不复制，也不创建输出目录。

默认模式从 RAW 的内嵌 JPEG 预览检测人脸和五点关键点。加 `--raw` 后调用 `photo-develop` 解码真实传感器数据，显影失败会让该图片处理失败，并且不会改用 RAW 内嵌预览。`--develop-recipe` 只能和 `--raw` 一起使用。

#### 重要参数

| 参数 | 默认值 | 作用 |
| --- | --- | --- |
| `PATH...` | 必填 | RAW 文件或目录，可多个 |
| `--tol <N>` | `0.18` | AF 点或合焦框到最近眼睛关键点的距离阈值，单位是两眼间距的倍数 |
| `--score <N>` | `0.5` | SCRFD 人脸置信度阈值 |
| `-v, --verbose` | 关闭 | 判定细节写入 stderr，stdout 仍只输出路径 |
| `--model <FILE>` | 内嵌 `det_10g.onnx` | 使用自定义 SCRFD ONNX 模型 |
| `--raw` | 关闭 | 使用真实传感器显影图检测 |
| `--develop-recipe <FILE>` | 默认显影配方 | 严格 JSON 显影配方，只能和 `--raw` 同用 |

判定使用 Sony `FocusLocation` 或 Canon `AFInfo2/AFInfo3` 对焦区域。任意一张脸的任意一只眼满足阈值就 PASS。没有对焦元数据、没有可用人眼或默认模式没有内嵌预览时判为 FAIL。

```bash
./target/release/arw-focus /Volumes/CAMERA/DCIM -v > passed.txt
./target/release/arw-focus a.ARW b.CR2 photos/ --tol 0.12
./target/release/arw-focus photos/ --raw \
  --develop-recipe develop.json -v
```

退出码为 0 表示流程正常完成，即使没有 PASS。路径不存在、单文件失败或模型加载失败为 1，参数错误为 2。

### `cp-dedup`

#### 两种输入方式

管道模式下 stdin 每行一个源路径，命令行只给已存在的目标目录。程序边读边复制，stdout 每行输出最终路径。

```bash
./target/release/arw-focus /Volumes/CAMERA/DCIM \
  | ./target/release/cp-dedup -v rundata/picked
```

参数模式下，最后一个参数是已存在的目标目录，前面的参数是源文件。它只复制普通文件，不递归复制目录。

```bash
./target/release/cp-dedup -v a.ARW b.ARW rundata/picked
```

stdin 是终端或读到空输入时使用参数模式。管道中的空行会忽略，行内空格会保留，行尾的 `\r` 会去掉。

#### 重要参数和安全规则

| 参数 | 默认值 | 作用 |
| --- | --- | --- |
| `PATH...` | 见上面的两种模式 | 源文件和目标目录，或只给目标目录 |
| `-v, --verbose` | 关闭 | 复制、跳过和改名细节写入 stderr |

目标目录必须事先存在，命令不会自动创建。默认快速检查使用大小和 mtime。两者相同会直接跳过，不读取内容。大小相同而 mtime 不同才分块比较。需要逐字节确认的 `photo-review` 使用的是库的 verified 路径。

同名文件内容不同或大小不同会保留原文件，并尝试 `name_1.ext`、`name_2.ext`。复制先写隐藏临时文件，发布时采用不覆盖方式，因此不会覆盖已有普通文件、符号链接或竞态中先出现的文件。

退出码为 0 表示全部复制或跳过成功，1 表示源文件或目标目录处理失败，2 表示参数错误。

### `photo-develop`

#### 输入和输出

默认递归读取 `./rundata/picked/` 中的 ARW、CR2、CR3，输出到 `./rundata/developed/`。输入 JPEG、其他 sidecar 和非 RAW 扩展名不会作为显影源。

输出名是 `<stem>_developed.jpg`。JPEG 为完整分辨率、8-bit RGB、sRGB、已经按 EXIF 方向摆正的像素，输出 JPEG 不附带可恢复旋转的 EXIF，也不保留 EXIF、IPTC、XMP 或 ICC 元数据。默认质量为 95。

#### 参数

| 参数 | 默认值 | 作用 |
| --- | --- | --- |
| `INPUT...` | `rundata/picked` | RAW 文件或目录，可多个 |
| `-o, --output <DIR>` | `rundata/developed` | JPEG 输出目录 |
| `--recipe <FILE>` | 全零配方 | 严格 JSON 显影配方 |
| `--quality <1-100>` | `95` | JPEG 质量 |
| `-n, --dry-run` | 关闭 | 只列出计划输出，不创建目录或文件 |
| `-v, --verbose` | 关闭 | 进度和错误写入 stderr |
| `--stats` | 关闭 | 每个 RAW 输出一行指标 JSON，不写 JPEG，且忽略 `-o` |

配方中的字段如下。

| 字段 | 范围 | 含义 |
| --- | --- | --- |
| `exposure_ev` | `-5..=5` | 线性阶段的曝光补偿，单位 EV |
| `contrast` | `-1..=1` | 显示端对比度 |
| `highlights` | `-1..=1` | 高光压缩或提亮 |
| `shadows` | `-1..=1` | 阴影提亮或压暗 |
| `saturation` | `-1..=1` | 饱和度，`-1` 接近灰度 |
| `temperature` | `-1..=1` | 相对冷暖，负值偏冷，正值偏暖。它不是 Kelvin 值 |
| `tint` | `-1..=1` | 相对绿到品红的偏移 |
| `denoise` | `0..=1` | 确定性边缘保持降噪 |
| `sharpen` | `0..=1` | 确定性反锐化遮罩 |

零值 `temperature` 和 `tint` 会保留 rawler 的 as-shot 白平衡。未知字段、越界值和非法 JSON 会以退出码 2 拒绝。

```bash
./target/release/photo-develop
./target/release/photo-develop shot.ARW extra/ \
  --output rendered --recipe recipe.json --quality 95
./target/release/photo-develop rundata/picked \
  --output rendered -n -v
./target/release/photo-develop rundata/picked --stats
```

`--stats` 输出的 `width`、`height`、`mean_luma`、`high_clip_pct`、`low_clip_pct`、`sharpness` 和 `noise` 是启发式参考指标。单张损坏 RAW 会记录失败并继续后续图片。退出码为 0 表示全部成功或没有输入，1 表示至少一张图片失败，2 表示参数、配方或全局初始化错误。

### `photo-rate`

#### 输入、分组和移动

默认读取 `rundata/picked/`，默认移动到 `rundata/rated/1` 到 `rundata/rated/10`。同父目录、同小写 stem 的 RAW 和 JPEG 成组。默认优先用 JPEG 评分，没有可读 JPEG 时读取 RAW 内嵌预览。整组文件一起移动到同一个分桶。

加 `--raw` 后，含 RAW 的组优先用 `photo-develop` 真实显影图评分。真实显影失败时可以继续尝试同组 JPEG。无 RAW 的组仍使用 JPEG。`--develop-recipe` 只能和 `--raw` 一起使用。

NIMA 原始期望分按固定区间 `3.50–5.08` 线性映射到 1–10，超出区间会夹到两端，再四舍五入决定目录。默认文件名前加两位分数前缀，例如 `08_DSC00298.ARW`。

#### 参数

| 参数 | 默认值 | 作用 |
| --- | --- | --- |
| `PATH...` | `rundata/picked` | RAW/JPEG 文件或目录，可多个 |
| `-o, --output <DIR>` | `rundata/rated` | 目标根目录，下面创建 1 到 10 |
| `--model <FILE>` | 内嵌 NIMA | 自定义 NIMA ONNX 模型 |
| `-n, --dry-run` | 关闭 | 评分并打印移动计划，不创建目录、不移动 |
| `--no-prefix` | 关闭 | 去掉文件名分数前缀 |
| `-v, --verbose` | 关闭 | 显示评分来源、原始分和映射分到 stderr |
| `--raw` | 关闭 | 含 RAW 的组改用真实传感器显影图 |
| `--develop-recipe <FILE>` | 默认显影配方 | 严格 JSON 配方，只能和 `--raw` 同用 |

stdout 的每行格式为 `映射分 分桶 源路径 -> 目标路径`，字段以制表符分隔。正式运行会移动输入文件，目标重名时使用 `_1`、`_2`，不会覆盖目标文件。

```bash
./target/release/photo-rate -n -v
./target/release/photo-rate rundata/picked \
  --output rundata/rated --no-prefix
./target/release/photo-rate --raw \
  --develop-recipe recipe.json -n -v
```

退出码为 0 表示全部成功，1 表示图片读取、评分或移动有失败但其他组继续，2 表示参数或模型等全局错误。NIMA 分数是相对模型参考值，适合排序和候选比较，不能单独作为审美或交付结论。

### `photo-retouch`

#### 输入和输出

默认读取 `rundata/picked/`，默认输出到 `rundata/retouched/`。支持 RAW 和 JPEG，按同父目录加小写 stem 分组，每组输出一张 `<stem>_retouched.jpg`。

默认模式使用 JPEG 全尺寸像素，或 RAW 的内嵌 JPEG 预览。它读取相机预览时不会进行真实传感器显影，因此 RAW 结果的分辨率受内嵌预览限制。加 `--raw` 后，含 RAW 的组优先使用 `photo-develop` 的真实显影图，检测、NIMA 和最终修图都使用该来源。真实 RAW 显影失败时会尝试同组 JPEG，路径上没有 JPEG 时该组失败。

#### 参数

| 参数 | 默认值 | 作用 |
| --- | --- | --- |
| `PATH...` | `rundata/picked` | RAW/JPEG 文件或目录，可多个 |
| `-o, --output <DIR>` | `rundata/retouched` | JPEG 输出目录 |
| `--model <FILE>` | `photo-rate` 内嵌 NIMA | 自定义 NIMA ONNX 模型 |
| `--beauty <N>` | `0.5` | 基础美颜强度，范围 `0..=1` |
| `--no-face-wb` | 关闭 | 关闭默认的人脸皮肤白平衡，其他人像效果继续 |
| `--eyes <N>` | `0` | 眼周柔和提亮，范围 `0..=1` |
| `--background <N>` | `0` | 基于人脸区域启发式压暗背景，范围 `0..=1` |
| `--alpha <N>` | NIMA 自动选择 | 固定全局强度，范围 `0..=1`，跳过 NIMA |
| `-n, --dry-run` | 关闭 | 完成计算和选择但不创建目录、不写文件 |
| `-v, --verbose` | 关闭 | 输出四个候选分、共享参数和人脸信息到 stderr |
| `--raw` | 关闭 | 含 RAW 的组使用真实显影图 |
| `--develop-recipe <FILE>` | 默认显影配方 | 只和 `--raw` 同用的严格 JSON 配方 |
| `--save-recipe` | 关闭 | 每个成功 JPEG 旁写同名 version 2 JSON |
| `--report-jsonl <FILE>` | 关闭 | 每组写一行机器可读报告，文件只创建一次 |

基础自动修图的全局强度候选固定为 `0`、`0.5`、`0.75`、`1.0`。NIMA 选择分数最高者，平分时选择更小的 alpha。`--alpha` 会固定强度并跳过 NIMA 模型加载，仍会执行启用的基础美颜、眼周和背景效果。

默认 `--beauty 0.5`。当基础美颜、眼周或背景任一开启时，程序检测人脸，并默认从人脸皮肤估计一组 RGB 增益，再把它应用到整张图。`--no-face-wb` 只关闭这一步。眼周效果依赖五点关键点，背景效果是人脸区域启发式压暗，不是精确抠图。`photo-retouch` 不做大眼、瘦脸、液化、局部修复或生成像素。需要手动液化或污点修复时可在 `photo-review` 中操作。

候选评分使用最长边不超过 512 的代理图，最终同一套参数作用于全尺寸图，JPEG 质量为 95。输入文件不会移动或改写。输出和可选配方发生重名时加 `_1`、`_2`，已有文件保持不变。

```bash
./target/release/photo-retouch
./target/release/photo-retouch rundata/picked \
  --output /tmp/retouched -n -v
./target/release/photo-retouch rundata/picked \
  --raw --develop-recipe develop.json --save-recipe
./target/release/photo-retouch rundata/picked \
  --alpha 0.75 --beauty 0.5 --eyes 0.6 --background 0.4
./target/release/photo-retouch rundata/picked \
  --no-face-wb --save-recipe \
  --report-jsonl /tmp/retouch-report.jsonl
```

`--save-recipe` 写出的 JSON 记录来源、显影配方、alpha、beauty、人脸白平衡开关、eyes、background 和是否自动选档。`--report-jsonl` 只有显式指定时创建，已有文件会导致全局错误并退出码 2，dry-run 不写。

退出码为 0 表示所有组成功，1 表示有组读取、检测、评分或写入失败但其他组继续，2 表示参数、模型加载或输出目录等全局错误。

### `photo-flow`

#### 输入和 run 目录

默认递归读取 `rundata/picked/`，默认输出和复用 `rundata/flow/`。`photo-flow` 不移动或改写输入。它在自身可执行文件目录中查找同级的 `photo-retouch`，RAW 统计和 RAW before 还需要同级的 `photo-develop`。

| 参数 | 默认值 | 作用 |
| --- | --- | --- |
| `PATH...` | `rundata/picked` | RAW/JPEG 文件或目录，可多个 |
| `-o, --out <DIR>` | `rundata/flow` | run 目录。已有目录会复用 |
| `--new-out` | 关闭 | 以 `--out` 或默认值为基名选择新的未占用目录 |
| `--force` | 关闭 | 重跑所有输入组并保留旧结果，manifest 追加新项 |
| `--jobs <N>` | `1` | 后处理并发数，范围 `1..=16` |
| `-v, --verbose` | 关闭 | 实时转发 `photo-retouch` 检测和逐组日志 |
| `--raw` | 关闭 | 透传真实 RAW 显影模式 |
| `--develop-recipe <FILE>` | 默认显影配方 | 只和 `--raw` 同用，透传给显影路径 |
| `--alpha <N>` | NIMA 自动选择 | 透传固定 alpha，跳过 NIMA |
| `--beauty <N>` | `0.5` | 基础美颜强度 |
| `--no-face-wb` | 关闭 | 关闭人脸白平衡，保留其他效果 |
| `--eyes <N>` | `0` | 眼周提亮 |
| `--background <N>` | `0` | 背景压暗 |
| `--model <FILE>` | 内嵌 NIMA | 自定义 NIMA 模型 |

`--force` 和 `--new-out` 作用不同。前者在同一个 run 里追加重跑结果，后者选择一个新的 run。默认增量复用依赖输入文件的规范化路径、大小、修改时间和修图参数指纹。文件内容发生变化但大小和 mtime 恰好保持不变时，使用 `--force`。

`--jobs` 只影响 `photo-retouch` 完成后的 before/after 缩略图、RAW `--stats` 和 manifest 条目生成。报告顺序、item id 和增量复用结果保持稳定。默认值 1 适合大 RAW 或内存较小的机器。

```bash
./target/release/photo-flow
./target/release/photo-flow rundata/picked \
  --out /tmp/photo-run -v
./target/release/photo-flow rundata/picked \
  --force --jobs 4
./target/release/photo-flow rundata/picked \
  --new-out --raw --develop-recipe develop.json
```

单组失败会继续其他组并写入 `status: "failed"` 的 manifest 条目，最终退出码为 1。参数错误、输入不存在、已有 manifest 无效、工具缺失或全局失败为 2。全部组已跳过时退出码为 0，并且不启动修图、不生成报告、不重写 manifest。

### `photo-review`

#### 命令行参数

```text
photo-review <RUN_DIR> [--dest DIR]
```

| 参数 | 默认值 | 作用 |
| --- | --- | --- |
| `RUN_DIR` | 必填 | `photo-flow` run 目录，必须含 version 1 `manifest.json` |
| `--dest <DIR>` | `rundata/favorites` | 初始导出目录，相对当前工作目录解析 |

启动前会验证 manifest 的 JSON、版本和 item id。审阅只允许 `status` 为 `ok` 且 target 位于 run 内的条目。target 不能通过绝对路径、`..` 或符号链接逃逸到 run 外。导出目录必须在 run 外。

`--dest` 只是初始值，窗口中的 Output directory 可以修改。首次成功导出时才创建目标目录。正常关闭退出码为 0，参数、manifest 或 GUI 启动失败为 2。

```bash
./target/release/photo-review rundata/flow
./target/release/photo-review rundata/flow_1 \
  --dest "$HOME/Pictures/favorites"
```

#### 审阅操作和快捷键

| 操作 | 快捷键 | 说明 |
| --- | --- | --- |
| 导出 | `A` | 等同 Export (A)，输入文字、绘制液化或修复笔画、调节画笔时暂停导出快捷键 |
| 拒绝 | `R` | 只记录当前会话的 Reject，不删除文件 |
| 上一项 | `←` 或 `↑` | 切到上一项 |
| 下一项 | `→` 或 `↓` | 切到下一项 |
| 刷新 | `F5` | 重新读取当前 run 的 manifest |
| 缩放 | 预览上滚轮 | 两侧同步缩放，范围为 Fit 到 8 倍 |
| 平移 | 右键或中键拖动任一侧 | 放大后两侧同步平移，也可左键拖动 Before 或调整模式下的 After |
| 液化 | 在 After 上左键拖动 | 液化模式下沿拖动方向推移像素，松开完成一笔 |
| 修复 | 在 After 上左键单击或拖动 | 修复模式下用附近纹理修补小污点，松开完成一笔 |
| 重置视图 | Fit 或双击 Before | 调整模式下也可双击 After |

右侧的调整（Adjust）提供六项全局调整。曝光范围是 `-2..2 EV`，对比度、饱和度、色温和色调范围是 `-100..100`，锐度范围是 `0..100`。重置滑块会保留液化和修复笔画。

液化（Liquify）的画笔半径为图像长边的 1%–30%，强度为 1%–100%，推力向边缘平滑减弱。撤销上一笔（Undo stroke）和重置液化（Reset Liquify）只影响当前照片的液化笔画。两种画笔都需要可用的 After 缩略图。

#### 污点修复（Spot Healing）

切到 **修复（Heal）**，将画笔半径调到能让污点落在圆环内侧、周围留有干净纹理的大小。半径为图像长边的 1%–30%，默认 5%。强度为 1%–100%，默认 100%。左键单击可修一个点，按住拖动可覆盖一小段，松开算一笔。滚轮放大后，右键或中键拖动可平移。撤销上一笔（Undo stroke）或重置修复（Reset Heal）只撤销或清空当前照片的修复，保留液化和全局调整。

程序从附近多个方向自动选取边缘颜色最匹配的纹理块，校正局部色差并羽化边缘。每笔都在上一笔的结果上取样。源块必须完全位于图内，且与这笔的覆盖区分离。没有合适位置时，原像素保持不变。可缩小半径或分成几笔再试。修复在本地完成，无需模型，适用于小痘印、灰尘点和背景小杂物。大面积涂抹、复杂纹理和明显轮廓附近可能留下痕迹，不适合移除大物体。

#### 编辑顺序和会话

无论先用哪个工具，预览、评分和导出都按 **全局调整（含锐化）→ 液化（Liquify）→ 污点修复（Heal）** 的顺序处理。修复位置相对未裁剪的 After 记录。后来再改液化时，修复仍在液化后的画面上按原位置重放。Before 始终保持原样。

修改全局滑块或增删任一画笔的笔画后，当前评分和上次导出提示会清除，已导出的文件保留。Score after 只对全尺寸最终 After 运行 NIMA。滑块全零且两种画笔都没有笔画时，Export (A) 先完整解码验证 JPEG，再按原字节去重复制。存在编辑时以质量 95 编码全尺寸 JPEG。

切换照片和刷新时会按 item id 保留会话中的微调参数、液化和修复笔画及决策。若 target 在窗口打开后被替换、删除或属性发生变化，评分和导出会暂停并提示按 F5。GUI 不会把会话状态写入 manifest，关闭窗口后笔画会清空。

### `phototool`

#### 启动方式

```bash
./target/release/phototool
./target/release/phototool --help
./target/release/phototool --version
```

普通启动会打开 GUI。设置 `PHOTOTOOL_WORKER` 后，同一个二进制进入无界面 worker 模式，参数、stdout、stderr 和退出码沿用对应工具。

```bash
PHOTOTOOL_WORKER=photo-retouch \
  ./target/release/phototool rundata/picked --raw
PHOTOTOOL_WORKER=photo-flow \
  ./target/release/phototool rundata/picked --no-face-wb
PHOTOTOOL_WORKER=cp-dedup \
  ./target/release/phototool a.ARW rundata/picked
```

worker 的工具名可以是 `arw-focus`、`cp-dedup`、`photo-develop`、`photo-rate`、`photo-retouch`、`photo-flow` 或 `photo-review`。未知名称以退出码 2 结束。`photo-review` worker 仍需要图形会话。

## RAW、JPEG、评分和修图行为

### 相机 JPEG 和真实 RAW

相机 RAW 文件通常同时包含传感器数据和相机生成的 JPEG 预览。默认的 `arw-focus`、`photo-rate` 和 `photo-retouch` 会使用内嵌预览或同组 JPEG，运行较快，也会保留相机已经做出的色调和 JPEG 风格。

真实 RAW 模式会调用 `photo-develop`。rawler 读取传感器数据并执行去马赛克、as-shot 白平衡、相机色彩校准和 sRGB 转换。随后工具应用文档化的曝光、色调、色彩、降噪、锐化和方向处理，最后写出 8-bit sRGB JPEG。默认全零配方仍然是完整 RAW 解码，`temperature` 和 `tint` 为零时保留相机的 as-shot 白平衡。

下面的选项会启用真实传感器路径。

```bash
./target/release/photo-develop photo.ARW
./target/release/arw-focus photo.ARW --raw
./target/release/photo-rate rundata/picked --raw
./target/release/photo-retouch rundata/picked --raw
./target/release/photo-flow rundata/picked --raw
```

`flow.sh` 已经固定添加 `--raw`，无需重复写入。真实显影依赖 rawler 0.8 的格式支持，建议先用少量样片检查颜色、方向和高光表现。

### 人脸白平衡和人像效果

当 `photo-retouch` 或 `photo-flow` 的基础美颜、眼周或背景效果任一开启时，工具在已摆正的全尺寸图上检测人脸，并从人脸皮肤估计 RGB 增益。增益应用到整张图，基础美颜本身只在皮肤区域进行边缘保持磨皮和轻微提亮。

`--no-face-wb` 关闭肤色白平衡和整图 RGB 增益，保留基础美颜、眼周提亮、背景压暗和全局自动调色。`--eyes` 使用五点关键点附近的柔和区域。`--background` 使用人脸区域的启发式压暗，复杂背景可能影响人物边缘。没有可用人脸或皮肤像素时，人脸白平衡会自动跳过。

### NIMA 分数的用途和限制

NIMA MobileNet 输出的是训练数据意义上的美学期望分。`photo-rate` 把原始分按 `3.50–5.08` 映射到 1–10，`photo-flow` 的 manifest 也保存同一映射作为 photo-rate 参考分。

NIMA 适合在同一批照片中排序、比较自动修图候选和辅助人工审阅。它可能偏好与个人审美、拍摄任务或技术要求不同的结果。分数不表示对焦、曝光安全、版权、隐私或交付质量已经通过人工检查。重要照片应保留原始 RAW，并在全尺寸导出图上复核。

`photo-retouch --alpha` 和 `photo-flow --alpha` 可以跳过候选自动选档。它们仍按指定 alpha 执行全局自动调整和启用的人像效果，适合需要固定风格或避免加载 NIMA 的场景。

### 代理图、全尺寸和手动 after 调整

`photo-retouch` 用最长边不超过 512 的代理图计算统计和候选 NIMA，选出的参数会重新作用于全尺寸图。`photo-flow` 的 `thumbs/` 最长边为 480，供快速审阅。`retouched/` 下的结果才是全尺寸 after。

`photo-review` 的预览也来自缩略图。液化和修复笔画按图像比例记录。Score after 和 Export (A) 会读取 run 内的全尺寸 target。修复在两种分辨率下可能选到不同的纹理块，高光、纹理、锐度和局部变形细节应以导出的 JPEG 为准。手动调整只保存在当前窗口会话中，关闭窗口后需要重新调整。

## 图形界面

### GUI 语言

`phototool` 启动器和独立的 `photo-review` 窗口默认使用简体中文。窗口顶部的语言选择器提供 `中文` 和 `English`，切换后只改变界面文字，文件路径、参数和处理结果保持不变。界面使用系统 CJK 字体回退。若中文显示为空白或方框，请安装可用的系统 CJK 字体并重新启动 GUI。

### `phototool` 启动器

启动器默认打开“流水线”标签页。顶部包含工作目录、标签页、运行状态、取消按钮，底部是输出控制台。一次只能运行一个任务，stdout、stderr 和退出码会显示在控制台中。关闭启动器会停止正在运行的任务。

“流水线”页面包含三个阶段按钮。

1. **运行 pick.sh** 运行根目录的 `pick.sh`。输入路径每行一个，留空时使用 `/Volumes/*/DCIM`。
2. **运行 flow.sh** 运行根目录的 `flow.sh`。输入留空使用 `rundata/picked/`，输出留空复用 `rundata/flow/`。页面提供任务数、强制、新建输出目录、详细实时日志和基于人脸的白平衡。脚本固定使用真实 RAW 模式。
3. **运行 review.sh** 运行 `review.sh`，并打开独立的 `photo-review` 窗口。运行目录留空时选择最新的 `rundata/flow` 或 `flow_*`，目标目录留空使用 `rundata/favorites/`。

Flow 页和独立 `photo-flow` 标签页中的任务数接受 1 到 16，留空使用 1。强制选项默认关闭，勾选后传递 `--force`。基于人脸的白平衡默认开启，取消后传递 `--no-face-wb`。

七个工具标签页依次为 `arw-focus`、`cp-dedup`、`photo-develop`、`photo-rate`、`photo-retouch`、`photo-flow`、`photo-review`。表单提供各工具的主要路径和处理参数。`photo-flow` 标签页提供 `--out`、`--jobs`、`--force`、`--raw`、显影配方、alpha、美颜、人脸白平衡、眼周、背景和模型字段，`--new-out` 与实时 `--verbose` 可从 CLI 使用，Pipeline Flow 页也提供这两个选项。路径多行文本框每行一个参数。单工具标签页中的相对路径相对于工作目录。

启动器会从当前可执行文件目录及其祖先目录寻找同时存在的 `pick.sh`、`flow.sh`、`review.sh`。找不到脚本时 Pipeline 按钮会禁用。源码构建和 Release 包的标准布局可以自动找到脚本。把 `phototool` 单独复制到其他目录时，Pipeline 可能找不到脚本，七个独立工具标签页仍可使用。

### `photo-review` 窗口

Pipeline Review 和 `phototool` 的 photo-review 标签页都会打开独立的审阅窗口。窗口读取当前 run 的 `manifest.json`，显示当前序号、已接受/已拒绝/剩余、来源、target、历史 NIMA 和 photo-rate 分、配方摘要以及 before/after 缩略图。

右侧的调整、液化和修复只改变 after。评分 after 使用全尺寸图运行内嵌 NIMA。导出（A）使用全尺寸结果，未调整时原样复制，存在调整时以质量 95 编码。输出目录可以在窗口底部编辑，目标目录必须位于 run 外。第一次导出成功后才创建目录。

评分和导出期间会锁定切换、刷新和编辑。关闭或点击取消时，启动器会先请求审阅窗口停止工作。审阅窗口最多等待约 2 秒完成编码和临时文件清理，随后启动器继续终止流程。已经发布的 JPEG 会保留，强制终止可能留下隐藏的 `.photo-review-*.part` 文件。

## 故障排查和常见问题

### 脚本找不到或无法运行

确认当前目录是源码根目录或 Release 包根目录，并检查三个脚本和对应二进制。

```bash
ls -l pick.sh flow.sh review.sh
ls -l target/release/arw-focus target/release/cp-dedup \
  target/release/photo-flow target/release/photo-review
```

源码目录可以重新构建。

```bash
cargo build --release --locked
```

Release 包应从包根目录运行，二进制位于 `bin/`。`photo-flow` 还需要同目录的 `photo-retouch`，RAW before 和 `raw_stats` 需要同目录的 `photo-develop`。完整包或 workspace 全量构建可以满足这个布局。

### 模型缺失或加载失败

默认 SCRFD 和 NIMA 模型嵌入对应二进制，正常 Release 包不需要额外下载。使用 `--model FILE` 时，确认文件存在且是对应的 ONNX 模型。

```bash
test -r /path/to/nima.onnx
./target/release/photo-rate photos --model /path/to/nima.onnx -v
```

`--alpha` 可以让 `photo-retouch` 和 `photo-flow` 跳过 NIMA 自动选档，但启用基础美颜、眼周或背景效果时仍需要人脸检测模型。`arw-focus --model` 只替换 SCRFD 模型。

### GUI 中文字体或窗口问题

GUI 需要图形会话和可用的 OpenGL、EGL、X11 或 Wayland 环境。Linux 缺少开发包时先安装[构建依赖](#gui-系统依赖)。当前版本使用系统 CJK 字体回退，中文显示为方框时检查系统字体和桌面字体配置。

### 结果写到了错误目录

直接执行二进制时，先确认 `pwd`。相对的 `rundata/`、`--output`、`--out` 和 `--dest` 都从当前工作目录开始。脚本会切换到脚本根目录，Pipeline 也固定使用脚本根目录。

```bash
pwd
cd /path/to/phototool
./flow.sh
```

单工具 GUI 标签页使用 Working directory。Pipeline 页的 Working directory 不改变脚本根目录。

### 第一次导出没有看到 favorites 目录

这是预期行为。`photo-review` 只在第一次成功 Export 时创建 `--dest` 目录。打开窗口、预览、评分或 Reject 都不会创建它。确认当前项是 `status=ok` 且 target 有效，再按 `A`。

### 文件名重复或旧结果被覆盖

本套工具的文件发布操作都保留已有文件。`cp-dedup` 会复用重复内容，或在内容不同的情况下创建 `_1`、`_2`。显影、自动修图、评分归档和审阅导出也会按各自规则加序号。`photo-flow --force` 会保留旧 manifest item 并追加新 item，不会把旧结果原地替换成新结果。

### 运行很大或内存不足

真实 RAW 显影会创建全分辨率浮点图像，约 24MP 图像的单个处理阶段可能需要数百 MB 以上。`photo-develop` 的 CLI 按图片串行处理。`photo-flow --jobs` 会并行生成缩略图、RAW 统计和清单，较大的值会增加内存压力。

建议先小批量检查，再使用默认 `--jobs 1` 或降低 Jobs 数量。

```bash
./target/release/photo-flow rundata/picked/part-01 \
  --raw --jobs 1 -v
```

### 取消后目录里有临时文件

启动器的 Cancel 会终止任务进程组。Unix 上先发送 TERM，短暂等待后再发送 KILL。Review 任务在强制终止前最多等待约 2 秒完成编码和清理。取消不会撤销已经完成的复制或写入，输出目录可能保留部分结果。确认没有任务运行后，可以检查并清理 `.photo-review-*.part`，再重新运行。

CLI 工具没有单独的回滚机制。长任务中断后应检查 `rundata/` 和自定义输出目录里的已写文件。

### Flow 报告、配方和日志在哪里

- 终端 stdout 通常输出路径、评分移动行或修图结果行
- 终端 stderr 输出进度、检测日志、错误和 Flow 汇总
- `photo-retouch --save-recipe` 在结果 JPEG 旁写 JSON sidecar
- `photo-flow` 强制写 `retouched/` 配方和 `retouch-report*.jsonl`
- `photo-flow` 的完整状态在 `manifest.json`
- `photo-review` 的人工微调、评分和 Accept/Reject 只存在当前会话，不写日志或 manifest
- `phototool` 底部 Output console 显示 worker 的 stdout/stderr，仓库没有统一日志文件

### manifest 无效或 Review 看不到图片

确认 run 含 version 1 的 `manifest.json`，item id 没有重复，且 `target`、缩略图路径位于 run 内。Flow 复用时会严格校验已有 manifest。Review 会对绝对路径、`..`、符号链接越界、缺失文件和非普通文件显示错误或拒绝导出。

```bash
python3 -m json.tool rundata/flow/manifest.json >/dev/null
find rundata/flow -maxdepth 2 -type f -print | sort
```

如果 Flow 重新运行后窗口仍是旧列表，按 `F5` 刷新。target 被替换后也必须按 `F5`，否则评分和导出会暂停。

## 相关文档

- [`arw-focus/README.md`](arw-focus/README.md)
- [`cp-dedup/README.md`](cp-dedup/README.md)
- [`photo-develop/README.md`](photo-develop/README.md)
- [`photo-rate/README.md`](photo-rate/README.md)
- [`photo-retouch/README.md`](photo-retouch/README.md)
- [`photo-flow/README.md`](photo-flow/README.md)
- [`photo-review/README.md`](photo-review/README.md)
- [`phototool/README.md`](phototool/README.md)
- [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md)
