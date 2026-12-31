# photo-review

`photo-review` 是三阶段流水线的原生 eframe/egui 人工微调窗口。打开 `photo-flow` 的 run，逐张比较 before 和 after，调整 after，按需评分并导出全尺寸 JPEG。所有操作都在本地完成。调整和决策只保留在当前会话中，程序不改写 run 或输入文件。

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
photo-review <RUN_DIR> [--dest DIR]
photo-review --help
photo-review --version
```

| 参数 | 说明 |
| --- | --- |
| `RUN_DIR` | 必填，`photo-flow` 生成的 run 目录，必须含 version 1 的 `manifest.json` |
| `--dest DIR` | 初始导出目录，默认为 `rundata/favorites`。相对路径以进程工作目录为准。可在窗口的 Output directory 修改，首次导出时才创建 |
| `-h, --help` | 显示帮助并退出 0 |
| `-V, --version` | 显示版本 |

`manifest.json` 缺失、JSON 非法、版本不是 1、存在重复 item id 时，程序在创建窗口前把明确错误写到 stderr，并以非零状态退出。窗口标题包含 run 目录名。

## GUI 内容与键位

窗口默认使用简体中文。顶部的 **语言 / Language** 选择器可以在 **中文** 和 **English** 之间即时切换，选择只在当前窗口会话中生效，不写入持久化设置。静态界面文字、状态、按钮、滑块标签、提示和错误外壳会立即重新渲染。manifest 中的状态值、路径、配方数据、导出路径以及工作线程错误详情保持原样，`Copied` 和 `Skipped` 状态标签会随语言切换。

egui 自带字体不包含中文。窗口启动时会按平台搜索系统 CJK 字体，并将找到的字体作为 Proportional 和 Monospace 字体的追加回退字体使用，不替换内置 Latin 字体。macOS 搜索 Hiragino Sans GB、STHeiti 和 Arial Unicode 等常见路径，Linux 搜索 Noto Sans CJK、WenQuanYi 和 Arphic 等路径，Windows 搜索 Microsoft YaHei、SimHei 和 SimSun 等路径。字体文件不随程序打包。找不到字体时窗口仍会启动，并在顶部显示中文字体警告。

每项显示：

- 当前序号 / 总数、Accepted / Rejected / Remaining 进度、当前项决策；
- `before_thumb` 与 `after_thumb`（photo-flow 生成的最长边 480 JPEG），按原始比例缩放；单张缩略图上限为 8 MiB、4,194,304 像素、每边 32,768 像素。解码后按比例缩至最长边不超过 480 像素和显卡纹理上限。缺图、路径不安全、超限或解码失败时显示灰色 `No image` 占位；
- `source`、`target`、`status` / `error`；
- Manifest 中的历史 NIMA 和 photo-rate 分数，按 before → after 展示；
- 配方摘要：`alpha`、`beauty`、`eyes`、`background`、`faces`、`auto`，以及配方 JSON 路径；
- 两侧预览共享缩放倍率和可见区域，放大后同步平移。

| 操作 | 键位 | 按钮 |
| --- | --- | --- |
| 导出 | `A` | `Export (A)` |
| 调整后评分 | — | `Score after` |
| 当前项滑块归零 | — | `Reset` |
| 液化推移 | 在调整后图像上左键拖动 | `Liquify` |
| 污点修复 | 在调整后图像上左键单击或拖动 | `Heal` |
| 撤销当前画笔的上一笔 | — | `Undo stroke` |
| 清空当前项的液化或修复笔画 | — | `Reset Liquify` / `Reset Heal` |
| Reject | `R` | `Reject (R)` |
| 上一项 | `←` 或 `↑` | `Prev` |
| 下一项 | `→` 或 `↓` | `Next` |
| 刷新当前 run | `F5` | `Refresh (F5)` |
| 缩放 | 预览上滚轮 | `-` / `+` |
| 平移（放大后） | 右键或中键拖动任一侧，也可左键拖动 Before 或调整模式下的 After | — |
| 重置缩放 | 双击 Before 或调整模式下的 After | `Fit` |

滑块或数值框获得焦点、正在拖动时，方向键不会翻页。按 Esc 离开控件后可继续用方向键翻页。拖动全局调整滑块时按 `A` 会停止拖动并按此时的参数导出。绘制液化或修复笔画期间暂停快捷键，调节画笔时按 `A` 不会导出。

## 微调和评分

右侧 **调整（Adjust）** 的六个滑块只改变 after。Exposure 为 −2 到 +2 EV。Contrast、Saturation、Temperature（冷到暖）和 Tint（绿到品红）为 −100 到 +100。Sharpness 为 0 到 100，使用随图像长边缩放半径的反锐化蒙版。重置滑块会保留液化和修复笔画。

切到 **液化（Liquify）**，在 After 上按住左键拖动，像素沿拖动方向移动，越靠近画笔边缘推力越小。半径为图像长边的 1%–30%，强度为 1%–100%。松开左键完成一笔。**撤销上一笔** 和 **重置液化** 只影响当前照片的液化。

切到 **修复（Heal，Spot Healing）**，在 After 上左键单击痘印、灰尘点，或沿小杂物拖动，松开即为一笔。用圆环对准污点，让污点落在画笔中心，边缘留出干净的纹理。半径为长边的 1%–30%（默认 5%），强度为 1%–100%（默认 100%）。**撤销上一笔** 和 **重置修复** 只影响当前照片的修复笔画，保留滑块和液化效果。

每笔修复都会在附近多个方向和距离上寻找边缘颜色最匹配的纹理块，排除越界和与笔画重叠的来源。程序根据边缘色差校正源块的颜色和亮度渐变，再按强度羽化融合。后一笔从已修复的结果取样。没有可用来源时像素保持原样，可尝试缩小半径或分成几笔。修复完全离线，无需模型，适合小范围瑕疵。大物体、复杂纹理或跨越明显轮廓的笔画可能留下痕迹。

预览、评分和导出的顺序固定为 **全局调整（含锐化）→ 液化（Liquify）→ 污点修复（Heal）**。两种画笔都按未裁剪 After 的比例记录位置、半径和强度。即使后来再液化，修复仍在液化后的图像上按原位置重放。`before_thumb` 始终保持原样。两种画笔都需要可用的 `after_thumb`。预览最长边不超过 480 像素，缩略图与全尺寸图的取样纹理可能不同，请在导出的 JPEG 上确认细节。

**Score after** 在后台读取全尺寸 `target`，只对完成上述编辑的最终 After 运行 `photo-rate` 内嵌的 NIMA 模型。右侧显示原始期望值和按 3.50–5.08 映射的 1–10 分。修改全局调整或增删笔画会清除当前评分和导出结果提示，历史决策保留。评分或导出期间暂时锁定切换、刷新和编辑，仍可缩放查看。

## 导出和安全检查

- 只有 `status=ok` 且目标有效的项可评分或导出。启动和执行时都检查目标，拒绝绝对路径、`..`、符号链接逃逸、缺失文件和非普通文件。输出目录必须在 run 外。
- 评分和导出时重新核对加载时的目标规范路径、大小、修改时间，以及 Unix 上的设备号和 inode。检测到变化或无法读取时清空预览、当前分数和导出提示，暂停评分和导出。确认 run 的成片和缩略图已同步更新，再按 `F5` 重新加载。历史决策和参数仍按 id 保留。此检查无法识别保留上述所有属性的原地改写。
- `Export (A)` 使用全尺寸成片。滑块全零且没有液化或修复笔画时先验证 JPEG 能完整解码，再原样复制并保留修改时间。调整后以质量 95 编码 RGB JPEG，保留原尺寸和像素方向，新文件使用本次编码的修改时间。
- 原样导出和调整后导出都使用 `cp-dedup` 库的内容校验。即使大小和修改时间都相同，也只有字节完全一致才会复用已有路径。大小或内容不同时依次尝试 `_1`、`_2` 等后缀，对每个候选文件做同样的检查。已有文件不会被覆盖，符号链接始终占用文件名。
- 调整后的 JPEG 先写入目标目录中的隐藏文件 `.photo-review-*.part`，编码完成后才按去重规则发布。关闭窗口时会请求取消任务并等待工作线程退出。强制终止进程可能留下隐藏临时文件。确认没有导出任务后可手动清理。
- 成功复制或跳过后才记为 Accepted，并显示 Copied 或 Skipped 和最终路径。失败时窗口内显示错误。导出和 Reject 都不自动翻页，Reject 不删除先前导出的文件。编辑输出路径时快捷键暂停。
- 窗口不再向 stdout 写复制路径。`review.sh [RUN_DIR] [DEST_DIR]` 在脚本根目录运行，直接传递 run 和 `--dest` 并保留退出码。只预览、评分或拒绝不会创建目录。正常关闭退出 0，参数、清单或窗口启动失败退出 2。

## 刷新

再次运行 `./flow.sh` 后，按 `F5` 或点击窗口顶部的 `Refresh (F5)`，即可重新读取当前 run 的 `manifest.json`，无需重启窗口。

- 刷新后按 id 定位当前项。若该项已移除，沿用原序号，超出范围时选中最后一项。列表为空时显示 `0 / 0`。
- 仍在列表中的 id 保留本次会话的微调参数、液化和修复笔画及决策，清除可能过期的评分和导出提示。切换照片后再返回也会恢复这些编辑。笔画不写入 manifest，关闭窗口后清空。已移除的 id 不再保留状态，新增项均为未决定。序号、总数和进度随之更新，预览重新加载并重置缩放和平移。
- 若清单缺失、格式错误或指定的 target 路径未通过校验，窗口底部会显示错误，原列表、选择、决策和预览保持不变。修复后可再次刷新。没有 target 的失败项仍可查看。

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
```

阶段 2 的 `flow.sh` 最终执行 `photo-flow --raw "$@"`：含 RAW 的组用 `photo-develop` 真实传感器显影图做检测、评分和最终修图，并在阶段 2 就写出 `retouched/` 下的**全尺寸修后 JPG** 与同名配方 JSON；`thumbs/` 只是 480 审阅缩略图。

## 测试

```bash
cargo test -p photo-review --locked
# 合成 JPEG、真实 NIMA 推理、导出，不打开窗口
cargo test -p photo-review --locked synthetic_worker_smoke -- --ignored --nocapture
```

## 库入口与 phototool

`photo_review::ManualAdjustments` 提供 RGB 调整，`photo_review::run(args)` 启动原生窗口。`phototool` 的 Pipeline Review 和独立 photo-review 标签页都打开该窗口，运行期间占用一个任务槽。也可以用 `PHOTOTOOL_WORKER=photo-review ./target/release/phototool <RUN_DIR> --dest <DIR>` 启动。
