# photo-develop

`photo-develop` 是工作区里的**真实传感器 RAW 显影器**：用 crates.io 的 [rawler](https://crates.io/crates/rawler) 0.8 解码 ARW/CR2/CR3，按可复用的 JSON 配方完成曝光、色调、白平衡、降噪和锐化调整，输出完整分辨率的正立 sRGB JPEG。

它和 `photo-rate` / `photo-retouch` 的默认输入路径不同：后两者默认消费 JPEG 或 RAW 内嵌预览；加 `--raw` 时会复用本 crate 的真实传感器显影路径。`photo-develop` 读取并解出传感器数据，不以相机生成的缩略图/预览 JPEG 充当 RAW 处理结果。`arw-focus --raw` 也通过本 crate 做显影。

## 构建与基本用法

```bash
cargo build --release --locked
./target/release/photo-develop --help
```

命令形式：

```text
photo-develop [OPTIONS] [INPUT]...
```

不带参数时，读取 `./rundata/picked`，递归处理其中的 `.arw`、`.cr2`、`.cr3`（扩展名不区分大小写），输出到 `./rundata/developed`。输入也可以是一个或多个文件/目录。目录中同名 JPG、其他 sidecar 和非 RAW 扩展名不会被处理，也不会把输入 JPG 当作显影来源。

```bash
# 默认输入/输出，全部成功时逐行在 stdout 输出 JPEG 路径
./target/release/photo-develop

# 指定输入、输出、配方和 JPEG 质量
./target/release/photo-develop shot.ARW extra/ -o rendered \
  --recipe recipe.json --quality 95

# 只列出计划输出；不解码、不创建输出目录、不写文件
./target/release/photo-develop rundata/picked -o rendered -n -v

# 输出选片/质检指标，不写 JPEG、不创建输出目录
./target/release/photo-develop rundata/picked --stats
```

`-v` / `--verbose` 的进度和错误信息写 stderr。成功输出路径（dry-run 时是计划输出路径）写 stdout，可以安全地通过管道传给后续工具。

## 输出命名与覆盖保护

- 输出名是 `<stem>_developed.jpg`。
- 目标已存在时自动尝试 `<stem>_developed_1.jpg`、`_2.jpg`……。
- 同一批输入含相同 stem 时也使用同样的序号规则，结果按输入排序确定。
- 在目标目录独占创建隐藏的 `.photo-*.part`，完成 JPEG 编码、刷新和同步后，用硬链接一次发布完整文件。目标被抢占或文件系统不支持硬链接时，该张失败，已有文件保留。
- Unix 上收到 INT 或 TERM 时在发布前或下一张开始前停止。正常失败或取消会清理本次暂存，强杀可能留下隐藏文件。已发布的 JPEG 保留。

普通模式下，输出目录在非 dry-run 且至少有一个输入时创建。空目录被视为无输入，正常退出且不创建输出目录；`--stats` 不创建输出目录。

## 统计模式（`--stats`）

`--stats` 对每张真实显影图输出一行 JSON 指标，不写 JPEG、不创建输出目录，`-o` 被忽略；仍执行真实 RAW 显影和配方。单张失败继续处理其他图，最终退出码与其他模式相同。stdout 不再输出计划/实际文件路径，改为每行一个 JSON 对象（`path` 为输入 RAW 路径）：

| 字段 | 语义 |
|---|---|
| `width` / `height` | 显影并摆正后的像素尺寸 |
| `mean_luma` | Rec.709 luma 均值，范围 0..1 |
| `high_clip_pct` | 任一 RGB 通道 `>= 0.995` 的像素百分比，范围 0..100 |
| `low_clip_pct` | 任一 RGB 通道 `<= 0.005` 的像素百分比，范围 0..100 |
| `sharpness` | 内部像素 luma 平均绝对 Laplacian（通常 0..1） |
| `noise` | luma 减四邻域均值残差的 MAD 稳健 sigma 估计（1.4826×MAD）；固定网格采样，最多约 262144 点 |

指标均四舍五入到 6 位小数，是相对参考的启发式量，不是 ISO 标准，不能当作绝对质量阈值。

## 配方 JSON

所有字段都可省略；省略字段为 `0.0`。未知字段、越界值、JSON 中无法表示的非有限数会被拒绝，退出码为 2。

```json
{
  "exposure_ev": 0.3,
  "contrast": 0.1,
  "highlights": -0.2,
  "shadows": 0.15,
  "saturation": 0.05,
  "temperature": 0.0,
  "tint": 0.0,
  "denoise": 0.1,
  "sharpen": 0.2
}
```

| 字段 | 范围 | 默认值 | 语义 |
|---|---:|---:|---|
| `exposure_ev` | `-5.0..=5.0` | `0` | 曝光补偿，单位 EV；在线性光下乘以 `2^EV` |
| `contrast` | `-1.0..=1.0` | `0` | 显示端对比度；负值降低，正值提高，围绕中灰调整 |
| `highlights` | `-1.0..=1.0` | `0` | 负值压缩/压暗高光，正值提亮高光 |
| `shadows` | `-1.0..=1.0` | `0` | 正值提亮阴影，负值压暗阴影 |
| `saturation` | `-1.0..=1.0` | `0` | `-1` 为灰度，`1` 约两倍色度 |
| `temperature` | `-1.0..=1.0` | `0` | 相对冷暖；负值偏冷，正值偏暖。**不是 Kelvin** |
| `tint` | `-1.0..=1.0` | `0` | 相对绿/品红偏移；负值偏绿，正值偏品红 |
| `denoise` | `0.0..=1.0` | `0` | 确定性边缘保持 3×3 降噪强度；`0` 关闭 |
| `sharpen` | `0.0..=1.0` | `0` | 确定性 3×3 反锐化遮罩强度；`0` 关闭 |

`temperature = 0` 且 `tint = 0` 时保留 rawler 的 as-shot 白平衡，不会重置成 6500K，也不会套用预设白平衡。非零温度/色调只施加文档声明的相对通道调整。

Rust 调用方可以直接使用 `DevelopRecipe::from_json_str`，或让 `serde_json::from_str::<DevelopRecipe>` 触发同样的严格校验。

## 近似处理阶段与确定性

默认全零配方仍执行下面的 RAW 解码、校准、sRGB 转换和方向处理，但不施加任何额外调整。

1. **rawler 原生**：读取真实传感器数据，执行 rescale、demosaic、必要的 Fuji 旋转、有效区域裁剪、as-shot 白平衡、相机色彩校准和默认裁剪。pipeline 在 sRGB transfer 前停止，保留浮点线性数据。
2. **曝光和相对白平衡**：在最接近线性光的浮点阶段乘 `2^exposure_ev`；温度/色调是相对通道乘数近似，零值是恒等变换。
3. **sRGB 转换**：使用 rawler 公开的 `srgb_apply_gamma`。
4. **显示端近似**：高光、阴影、对比度和饱和度在 sRGB 显示端做确定性运算；这些是有意保留的简单调整，不是相机厂商或商业 RAW 软件的专有曲线。
5. **可选滤波**：降噪使用固定空间核和亮度范围核的有理近似双边滤波；锐化使用固定 3×3 高斯核的 unsharp mask，再限制到 `0..=1`。
6. **方向校正**：优先使用 rawler 的 RAW orientation；当它是 `Normal` 或 `Unknown` 时，从 EXIF orientation 兜底。按 EXIF 语义旋转/翻转像素，最后输出已经正立的像素。
7. **JPEG 编码**：转为 8-bit RGB，以 `--quality`（默认 95）编码。JPEG 写入器不附带 EXIF/IPTC/XMP 或 ICC，因此**不会保留旋转标签，也没有旋转 EXIF 与像素方向冲突**。

rawler 0.8 没有公开的曝光、高光、阴影、降噪或锐化处理算子。因此这些名称对应的阶段是本 crate 在 rawler 浮点输出上的补充实现，不应理解为 rawler 原生功能。

相同输入、相同配方、相同二进制和平台下，两次输出应完全一致；多张图串行处理，以避免全分辨率浮点缓冲成倍放大内存峰值。

## 退出码

| 退出码 | 含义 |
|---:|---|
| `0` | 所有输入均成功；空输入集合也算成功 |
| `1` | 一个或多个图片失败，程序继续处理并写出其余成功项 |
| `2` | 参数、配方或全局初始化错误，例如 quality 越界、配方非法、输入不存在、无法准备输出目录 |
| `130` | 在安全边界响应取消，已发布的 JPEG 保留 |

单张损坏或不受 rawler 支持的 RAW 会记为失败，rawler 的 panic 也按图片错误捕获，不会中断后续图片。

## 库接口

```rust
use photo_develop::{DevelopRecipe, develop_file, render_jpeg, write_jpeg};

let recipe = DevelopRecipe::from_json_str(r#"{"exposure_ev": 0.5}"#)?;
let image = develop_file("rundata/picked/shot.ARW".as_ref(), &recipe)?;
let bytes = render_jpeg(&image, 95)?;
write_jpeg("shot.jpg".as_ref(), &image, 95)?;
```

`DevelopedImage` 保存完整分辨率的行主序 `[f32; 3]` 显示端 sRGB 像素，已经完成方向校正。可调用：

- `to_rgb8()` / `to_rgb16()`：得到 8-bit 或 16-bit RGB 字节；
- `to_rgb32f()`：保留浮点精度的 `ImageBuffer<Rgb<f32>>`；
- `to_dynamic_image()`：得到 `image::DynamicImage`；
- `render_jpeg()` / `encode_jpeg()`：得到完整 JPEG 字节；
- `write_jpeg()`：防覆盖写入文件。

`develop_raw()`、`develop_raw_with_orientation()`、`apply_orientation()`、`unique_output_path()`，以及 `measure_image()` / `ImageStats`（`--stats` 的统计实现）也公开给后续选片、质量检查及局部调整流程复用。

## 限制

- **rawler 是 pre-1.0 依赖**：目前使用 crates.io `rawler = "0.8"`。相机型号和格式特性覆盖仍在上游演进中，本工具只把 `.arw`、`.cr2`、`.cr3` 纳入目录发现；实际支持以 rawler 当前版本为准。
- **JPEG 是 8-bit**：虽然解出后用浮点处理，最终只输出 8-bit RGB JPEG；库提供 16-bit/32-bit 中间转换，但 CLI 没有 TIFF/PNG 输出。
- **全局近似调整**：没有镜头校正、色差校正、高级高光重建、局部蒙版、局部人像调整或相机厂商风格曲线；高光/阴影等是明确文档化的显示端近似。
- **方向依赖元数据**：如果 RAW/EXIF 都没有方向信息，按传感器原始方向输出；JPEG 不携带可恢复旋转意图的元数据。
- **内存占用**：全分辨率浮点图像和可选滤波缓冲会占用较多内存，约 24MP 图像单个处理阶段可能需要数百 MB 以上。
- **不附带照片元数据**：输出不保留 EXIF（含拍摄参数、GPS）、IPTC、XMP 或 ICC；JPEG 使用 sRGB 像素但没有内嵌 ICC profile。
- Linux x86_64 和 macOS arm64 使用同一套纯 Rust 代码；不调用 LibRaw、darktable、RawTherapee 或其他外部命令，运行时不需要网络。

## 许可

`photo-develop` 自身源码和文档使用 MIT，见 [LICENSE](LICENSE)。

它链接的 **rawler 0.8 是 LGPL-2.1-only**，来源为 crates.io / 上游 dnglab 项目，不是 MIT；rawler 的版权和许可归上游作者。发布 `photo-develop` 二进制或进行静态链接分发时，需要同时遵守 rawler 的 LGPL-2.1-only 条款。随包提供的 [RAWLER_LICENSE](RAWLER_LICENSE) 是 rawler crate 的 LGPL-2.1 原文；它只覆盖 rawler，不改变本 crate 的 MIT 许可。详情见工作区根目录的 [THIRD_PARTY_NOTICES.md](../THIRD_PARTY_NOTICES.md) 与 [rawler 许可说明](https://crates.io/crates/rawler/0.8.0)。

## 库入口与 phototool

原有显影、测量、输出路径和模型 API 继续公开，同时新增 CLI 入口 `photo_develop::Args` 与 `photo_develop::run(args) -> anyhow::Result<u8>`。独立 CLI 负责安装停止信号处理器。库入口不接管宿主的信号处理。

`phototool` 的 photo-develop 标签页以独立 worker 执行，适合把 working directory 设为 `/tmp` 或其他工作目录，避免临时输出写进用户目录。
