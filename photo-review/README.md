# photo-review

`photo-review` 是三阶段流水线的原生 eframe/egui 人工微调窗口。打开 `photo-flow` 的 run，逐张比较 before 和 after，调整 after，按需评分并导出全尺寸 JPEG。所有操作都在本地完成。编辑和决策自动保存在 run 目录外，程序不改写 run 或输入文件。

## 构建

```bash
# workspace 根目录
cargo build --release
# 或只构建本工具
cargo build --release -p photo-review
```

生成 `target/release/photo-review`。预编译包里二进制是 `bin/photo-review`。

Linux 从源码构建原生窗口需要 X11/Wayland 开发包，例如 `libx11-dev`、`libxcb1-dev`、`libxcb-render0-dev`、`libxcb-shape0-dev`、`libxcb-xfixes0-dev`、`libxkbcommon-dev`、`libwayland-dev`、`libgl1-mesa-dev`、`libegl1-mesa-dev`、`pkg-config`（CI 还安装 `libssl-dev` 等通用包）。macOS 不需要额外系统包。

## 命令行

```bash
photo-review <RUN_DIR> [--dest DIR] [--state PATH]
photo-review --help
photo-review --version
```

| 参数 | 说明 |
| --- | --- |
| `RUN_DIR` | 必填，`photo-flow` 生成的 run 目录，必须含 version 1 的 `manifest.json` |
| `--dest DIR` | 初始导出目录，默认为 `rundata/favorites`。相对路径以进程工作目录为准。可在窗口的 Output directory 修改，首次导出时才创建 |
| `--state PATH` | 审阅状态文件，默认与 run 同级的 `<run 目录名>.review.json`。相对路径按进程工作目录解析，必须在 run 外 |
| `-h, --help` | 显示帮助并退出 0 |
| `-V, --version` | 显示版本 |

`manifest.json` 缺失、JSON 非法、版本不是 1、item id 重复或成片、缩略图、配方路径不合规时，程序在创建窗口前把错误写到 stderr，并以非零状态退出。窗口标题包含 run 目录名。

## GUI 内容与键位

窗口默认使用简体中文。顶部的 **语言 / Language** 选择器可以在 **中文** 和 **English** 之间即时切换，选择只在当前窗口会话中生效，不写入持久化设置。静态界面文字、状态、按钮、滑块标签、提示和错误外壳会立即重新渲染。manifest 中的状态值、路径、配方数据、导出路径以及工作线程错误详情保持原样，`Copied` 和 `Skipped` 状态标签会随语言切换。

egui 自带字体不包含中文。窗口启动时会按平台搜索系统 CJK 字体，并将找到的字体作为 Proportional 和 Monospace 字体的追加回退字体使用，不替换内置 Latin 字体。macOS 搜索 Hiragino Sans GB、STHeiti 和 Arial Unicode 等常见路径，Linux 搜索 Noto Sans CJK、WenQuanYi 和 Arphic 等路径，Windows 搜索 Microsoft YaHei、SimHei 和 SimSun 等路径。字体文件不随程序打包。找不到字体时窗口仍会启动，并在顶部显示中文字体警告。

每项显示：

- 当前序号 / 总数、可用项的 Accepted / Rejected / Remaining 进度、不可用数量和当前项决策。
- Before 使用 `before_thumb`，缩略图上限为 8 MiB、4,194,304 像素、每边 32,768 像素。After 从当前项的全尺寸 `target` 生成，不依赖 `after_thumb` 是否同步。打开大图时可能需要等待解码。两侧按比例缩放至长边不超过 480 像素和显卡纹理上限，缺图或解码失败时显示灰色占位。
- `source`、`target`、`status` / `error`；
- Manifest 中的历史 NIMA 和 photo-rate 分数，按 before → after 展示；
- 配方摘要：`alpha`、`beauty`、`eyes`、`background`、`faces`、`auto`，以及配方 JSON 路径；
- 两侧预览共享缩放倍率和可见区域，放大后同步平移。

| 操作 | 键位 | 按钮 |
| --- | --- | --- |
| 导出 | `A` | `Export (A)` |
| 调整后评分 | — | `Score after` |
| 当前项滑块归零 | — | `Reset all six adjustments` |
| 液化推移 | 在调整后图像上左键拖动 | `Liquify` |
| 污点修复 | 在调整后图像上左键单击或拖动 | `Heal` |
| 光影 | 在调整后图像上左键单击或拖动 | `Dodge & Burn`，选择 `Dodge` 或 `Burn` |
| 撤销当前画笔的上一笔 | — | 如 `Undo Liquify (2)`、`Undo Heal (1)`、`Undo Dodge & Burn (3)` |
| 清空当前项所选画笔的笔画 | — | `Reset Liquify` / `Reset Heal` / `Reset Dodge & Burn` |
| Reject | `R` | `Reject (R)` |
| 上一项 | `←` 或 `↑` | `Prev` |
| 下一项 | `→` 或 `↓` | `Next` |
| 刷新当前 run | `F5` | `Refresh (F5)` |
| 缩放 | 预览上滚轮 | `-` / `+` |
| 平移（放大后） | 右键或中键拖动任一侧，也可左键拖动 Before 或调整模式下的 After | — |
| 重置缩放 | 双击 Before 或调整模式下的 After | `Fit` |

语言菜单展开时，方向键在菜单内移动焦点，`Esc` 关闭菜单。菜单和文本编辑期间暂停全局快捷键。在第一项继续向前或最后一项继续向后时，缩放、平移和错误提示保持不变。

拖动滑块时按 `R` 不会拒绝照片。滑块或数值框获得焦点、正在拖动时，方向键不会翻页。按 Esc 离开控件后可继续用方向键翻页。拖动全局调整滑块时按 `A` 会停止拖动并按此时的参数导出。绘制笔画期间暂停快捷键，调节画笔时按 `A` 不会导出。

## 微调和评分

画笔标签和撤销按钮中的数字表示当前照片上该工具的笔数。快速拖动保留转折，笔尖离开 After 后再移入会另起一笔。放大后可左拖 Before 同步平移。

右侧 **调整（Adjust）** 的六个滑块只改变 after。Exposure 为 −2 到 +2 EV。Contrast、Saturation、Temperature（冷到暖）和 Tint（绿到品红）为 −100 到 +100。Sharpness 为 0 到 100，使用随图像长边缩放半径的反锐化蒙版。重置滑块会保留所有笔画。

切到 **液化（Liquify）**，在 After 上按住左键拖动，像素沿拖动方向移动，越靠近画笔边缘推力越小。半径为图像长边的 1%–30%，强度为 1%–100%。松开左键完成一笔。**撤销液化** 和 **重置液化** 只影响当前照片的液化。

切到 **修复（Heal，Spot Healing）**，在 After 上左键单击痘印、灰尘点，或沿小杂物拖动，松开即为一笔。用圆环对准污点，让污点落在画笔中心，边缘留出干净的纹理。半径为长边的 1%–30%（默认 5%），强度为 1%–100%（默认 100%）。**撤销修复** 和 **重置修复** 只影响当前照片的修复笔画，保留滑块、液化和光影效果。

每笔修复都会在附近多个方向和距离上寻找边缘颜色最匹配的纹理块，排除越界和与笔画重叠的来源。程序根据边缘色差校正源块的颜色和亮度渐变，再按强度羽化融合。后一笔从已修复的结果取样。修复完全离线，无需模型，适合小范围瑕疵。大物体、复杂纹理或跨越明显轮廓的笔画可能留下痕迹。

预览中所有修复笔都找不到合适纹理或没有改变像素时，右侧会提示**缩小半径或分段涂抹**。笔画仍可撤销，也会随编辑保存。评分和导出时会在全尺寸图上逐笔重新取样，保留生效的修复。

切到 **光影（Dodge & Burn）**，选择 **减淡（提亮）** 或 **加深（压暗）**。在 After 上左键单击或拖动，松开完成一笔。默认减淡，半径为长边的 5%（可调 1%–30%），强度为 50%（可调 1%–100%）。**撤销光影** 和 **重置光影** 只影响当前照片的光影笔画，保留滑块、液化和修复。滚轮缩放，右键或中键拖动平移。

画笔按像素中心到连续路径的距离计算覆盖度。半径内采用 `(1 − 距离² / 半径²)²`，边缘和范围外为零。同一笔重叠处只取最大覆盖度。每一笔按减淡为正、加深为负累加强度与覆盖度的乘积，每次限制在 −2 到 +2。令 `g = 2^累计值`，每个 sRGB 通道 `c` 变为 `255 × g × c / (255 + (g − 1) × c)`，最后四舍五入并限制在 0–255。纯黑和纯白保持不变。

预览、评分和导出的顺序固定为 **全局调整（含锐化）→ 液化（Liquify）→ 污点修复（Heal）→ 光影（Dodge & Burn）**。三种画笔都按未裁剪 After 的比例记录位置、半径和强度。即使后来再液化，修复和光影仍在液化后的图像上按原位置依次重放。`before_thumb` 始终保持原样。三种画笔都需要通过成片校验的 After 预览。预览与全尺寸图的取样纹理可能不同，请在导出的 JPEG 上确认细节。

**Score after** 在后台读取全尺寸 `target`，只对完成上述编辑的最终 After 运行 `photo-rate` 内嵌的 NIMA 模型。右侧显示原始期望值和按 3.50–5.08 映射的 1–10 分。修改全局调整或增删笔画会清除当前评分和导出结果提示，历史决策保留。评分或导出期间暂时锁定切换、刷新和编辑，仍可缩放查看。

## 导出和安全检查

- 只有 `status=ok` 且目标有效的项可评分或导出。启动和执行时都检查目标，拒绝绝对路径、`..`、符号链接逃逸、缺失文件和非普通文件。输出目录必须在 run 外。
- 若多个条目指向同一成片，窗口会列出相关 ID。这些条目不能评分、导出或标为已接受，刷新时也不会沿用其 Accept 决策。其他条目仍可操作。请用配套更新的 Flow 和 Retouch 重新生成独立成片，核对新 ID 后再导出。
- 生成预览前后、使用缓存预览和执行任务时会核对目标指纹。检测到变化或无法生成预览时清空预览、当前分数和导出提示，暂停编辑、评分和导出。请检查成片后按 `F5`。
- `Export (A)` 完整解码全尺寸 JPEG。没有调整，或只有修复笔且全尺寸下没有一笔改变像素时，按原始字节复制，保留修改时间。后一种情况会显示原样导出提示。只要有全局调整、液化、光影或至少一笔有效修复，就以质量 95 编码最终的全尺寸 RGB JPEG。
- 原样导出和调整后导出都使用 `cp-dedup` 库的内容校验。即使大小和修改时间都相同，也只有字节完全一致才会复用已有路径。大小或内容不同时依次尝试 `_1`、`_2` 等后缀，对每个候选文件做同样的检查。已有文件不会被覆盖，符号链接始终占用文件名。
- 两种导出都先写入目标目录中的隐藏文件 `.photo-review-*.part`，发布前再检查取消请求和成片指纹。原样复制使用解码时打开的同一个文件。关闭窗口时会请求取消任务并等待工作线程退出。强制终止进程可能留下隐藏临时文件。确认没有导出任务后可手动清理。
- 成功复制或跳过后才记为 Accepted，并显示 Copied 或 Skipped 和最终路径。失败时窗口内显示错误。导出和 Reject 都不自动翻页，Reject 不删除先前导出的文件。编辑输出路径时快捷键暂停。
- 窗口不再向 stdout 写复制路径。`review.sh [RUN_DIR] [DEST_DIR] [--state PATH]` 在脚本根目录运行，传递 run、`--dest` 和可选的 `--state` 并保留退出码。只预览、评分或拒绝不会创建导出目录。正常关闭退出 0，参数、清单或窗口启动失败退出 2。

## 审阅状态与恢复

- 默认按 run 的规范路径，在其**同级**保存 `<run 目录名>.review.json`。例如 `rundata/flow_3/` 对应 `rundata/flow_3.review.json`。CLI、`review.sh` 和 phototool 两个入口均可用 `--state PATH` 覆盖。脚本与 Pipeline 使用脚本根目录，单工具页使用 Working directory。解析目录符号链接后仍须位于 run 外，文件本身不能是符号链接。状态文件应为每个 run 单独指定。
- 版本 2 的本地明文 JSON（读写上限 64 MiB）保存每项的 id、来源和成片指纹、决策、六个滑块、三种笔画及尚未处理的旧编辑。指纹包含规范绝对路径、大小、修改时间和 Unix 上的设备号与 inode。无法识别保留这些属性的原地改写。文件不含照片、评分、导出路径或语言偏好，但路径可能透露用户名和文件名。程序不改写输入、run、manifest、缩略图或 target。
- 没有状态文件时正常启动。重新打开时，只有可用项的 id、来源身份和成片指纹均匹配才自动恢复。旧版状态文件（版本 1）缺少来源身份，其编辑和决策会隔离，下一次保存使用版本 2。恢复的 Accepted 表示历史决策，需要重新评分或导出当前结果。
- 编辑、拒绝、成功导出改变决策或成功刷新后，约 400 毫秒无新更改即保存。先在同目录写完临时文件再原子发布，正常退出时尝试写完待保存的状态。强制终止可能丢失最近的编辑。
- 窗口顶部显示保存状态。读取失败、文件损坏、版本不支持、记录无效或发现外部改写时停用本次自动写回，保留原文件。个别记录无效时其余有效记录仍可恢复。请备份并检查文件，或用其他 `--state` 路径重新打开。如果正常关闭时首次写入失败，窗口会保留错误提示，再次关闭将重试并退出。普通写入失败时仍能编辑，修复目录或权限后再改动会重试。请避免多个窗口同时写同一文件。

## 刷新

再次运行 `./flow.sh` 后，按 `F5` 或点击窗口顶部的 `Refresh (F5)`，即可重新读取当前 run 的 `manifest.json`，无需重启窗口。

- 刷新后按 id 定位当前项。若该项已移除，沿用原序号，超出范围时选中最后一项。列表为空时显示 `0 / 0`。
- 同一 id 的来源指纹不变时，窗口内按 `F5` 可以保留编辑与决策，即使重新显影更换了成片。刷新后清除旧评分与导出提示，重置缩放和平移，并从当前成片重建 After。移除的 id 不再保留状态，新增项均为未决定。
- 相对 `source` 先按工作目录解析，找不到时再尝试 run 目录。只检查原片路径和文件属性。无法取得来源指纹时保留路径标识，只有前后都缺少指纹、路径标识一致且成片指纹也一致时才自动沿用。
- 同一 id 换了来源、原片被替换或身份无法核实时，旧编辑和决策会隔离。新照片先显示未经人工调整的当前成片。顶部的 **迁移旧编辑（Migrate old edits）** 会替换当前编辑及决策、清除当前评分与导出提示并重建预览。**丢弃旧编辑（Discard old edits）** 只移除这组旧记录，保留当前结果。若同一 id 多次换源，先处理最近一组。已经导出的文件不受影响。
- 旧成片缺失或目标冲突时，`F5` 仍会加载补跑的新条目。不可用项保留序号，可翻页查看原因，旧编辑及决策隔离，不计入可用项进度。恢复成片后按 `F5`，核对照片后再迁移。若清单缺失、格式错误、ID 重复或路径非法（含越界或悬挂链接），窗口会报错并保留原会话。

## 三阶段流水线

```bash
# 阶段 1：从 RAW 筛出对焦在眼睛上的照片，去重拷入 rundata/picked/
./pick.sh /Volumes/CAMERA/DCIM

# 阶段 2：强制真实 RAW 显影，批量修图并生成 run 目录
# 等价于 photo-flow --raw "$@"；默认输入 rundata/picked/，默认输出 rundata/flow/
./flow.sh
# 也可透传 photo-flow 参数，例如：
./flow.sh rundata/picked --alpha 0.75 --beauty 0.5

# 阶段 3：原生 GUI 人工微调、评分、导出
./review.sh                 # 最近修改的 rundata/flow 或 rundata/flow_*，输出到 rundata/favorites/
./review.sh rundata/flow ~/Pictures/favorites
./review.sh rundata/flow_3 --state ~/Pictures/flow_3.review.json
```

阶段 2 的 `flow.sh` 最终执行 `photo-flow --raw "$@"`：含 RAW 的组用 `photo-develop` 真实传感器显影图做检测、评分和最终修图，并在阶段 2 就写出 `retouched/` 下的**全尺寸修后 JPG** 与同名配方 JSON；`thumbs/` 只是 480 审阅缩略图。

## 测试

```bash
cargo test -p photo-review --locked
# 合成 JPEG、真实 NIMA 推理、导出，不打开窗口
cargo test -p photo-review --locked synthetic_worker_smoke -- --ignored --nocapture
```

## 库入口与 phototool

`photo_review::ManualAdjustments` 提供 RGB 调整，`photo_review::run(args)` 启动原生窗口。`phototool` 的 Pipeline Review 和独立 photo-review 标签页都打开该窗口，运行期间占用一个任务槽。也可以用 `PHOTOTOOL_WORKER=photo-review ./target/release/phototool <RUN_DIR> --dest <DIR> --state <PATH>` 启动。
