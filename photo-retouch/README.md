# photo-retouch

本地 CPU 上运行的 NIMA 引导自动修图工具。默认读取 JPEG 或 RAW 的**内嵌 JPEG 预览**，生成固定 4 档强度的确定性修图候选，用 `photo-rate` 的 NIMA 模型选分最高的候选，再把同一套参数应用到全尺寸图并写出 JPEG。默认还会在检测到人脸时只从人脸皮肤估计白平衡（把 RGB 增益应用到整图），并对皮肤做磨皮、轻微提亮；可选 `--eyes` 做眼周提亮、`--background` 做背景压暗（后者基于人脸区域的启发式）。

加 `--raw` 后，含 RAW 的组改用 `photo-develop` 真实解码传感器数据并显影，检测、评分和最终修图都使用该全分辨率图；`--develop-recipe` 指定严格 JSON 显影配方。`--alpha` 可固定全局强度并跳过 NIMA（不加载模型），`--save-recipe` 可在每张成功输出的 JPEG 旁写出可回放的同名 JSON 配方。`--eyes` 和 `--background` 默认 0（关闭）。这些都是显式开关，默认输出路径、候选规则和文件集合不变。

它不是生成式修图：不调用云端服务、不使用 LLM/扩散模型、不改输入文件。NIMA 分数只是候选选择的参考，不是照片质量的绝对结论。

递归输入目录与输出目录不能相同或互相包含。递归扫描和 Flow 一样跳过已有 run。要再处理一张成片，可直接传入该文件路径。

## 用法

```bash
# 默认读取 ./rundata/picked，输出到 ./rundata/retouched
./target/release/photo-retouch

# 只看候选分、共享参数和选择结果；不创建目录、不写文件
./target/release/photo-retouch -n -v

# 指定一个或多个文件/目录，以及输出目录
./target/release/photo-retouch ~/Pictures/picked -o ~/Pictures/retouched

# 调整基础美颜强度；0 关闭基础美颜（眼睛/背景仍可单独启用），默认 0.5
./target/release/photo-retouch rundata/picked --beauty 0.8
./target/release/photo-retouch rundata/picked --beauty 0

# 保留基础美颜和自动调色，单独关闭默认启用的人脸白平衡
./target/release/photo-retouch rundata/picked --no-face-wb

# 眼睛提亮与背景压暗（背景为人脸区域启发式）
./target/release/photo-retouch rundata/picked --eyes 0.6 --background 0.4

# 使用外部 NIMA ONNX 模型（默认不需要此参数）
./target/release/photo-retouch rundata/picked --model /path/to/nima.onnx -v

# 真实 RAW 显影后修图，并保存可回放配方
./target/release/photo-retouch rundata/picked --raw --develop-recipe develop.json --save-recipe

# 手动固定 alpha=0.75（不加载 NIMA），仍按 --beauty/--eyes/--background 检测与处理局部
./target/release/photo-retouch rundata/picked --alpha 0.75 --beauty 0.5 --eyes 0.6 --background 0.4

# 额外写每组一行 JSON 的机器可读报告（仅显式指定时创建）
./target/release/photo-retouch rundata/picked --save-recipe --report-jsonl report.jsonl
```

从源码构建：

```bash
cargo build --release --locked -p photo-retouch
```

## 选项

| 选项 | 默认 | 说明 |
| --- | --- | --- |
| `PATH...` | `rundata/picked` | 输入文件或目录，可多个；目录会递归扫描 |
| `-o, --output <DIR>` | `rundata/retouched` | 输出 JPEG 目录 |
| `--model <FILE>` | `photo-rate` 内嵌模型 | 只在显式指定时读取外部 NIMA ONNX 模型 |
| `--beauty <AMOUNT>` | `0.5` | 基础美颜强度，范围 `0.0..=1.0`；`0` 关闭基础美颜，非法值/NaN 退出码 2 |
| `--no-face-wb` | off | 关闭默认启用的人脸白平衡，跳过肤色估计和整图增益。人脸检测、局部效果、自动调色和 RAW 显影照常执行 |
| `--eyes <AMOUNT>` | `0` | 眼周柔和提亮强度，范围 `0.0..=1.0`；依赖五点关键点，默认关闭 |
| `--background <AMOUNT>` | `0` | 背景压暗/轻暗角强度，范围 `0.0..=1.0`；基于人脸区域启发式，非精确抠图，默认关闭 |
| `-n, --dry-run` | off | 仍完整计算并打印选择结果，但不创建目录、不写文件 |
| `-v, --verbose` | off | 额外在 stderr 打印 4 个候选分和共享参数 |
| `--raw` | off | 含 RAW 的组用 `photo-develop` 真实显影图；检测、评分和最终修图都用它 |
| `--develop-recipe <FILE>` | 内置默认配方 | `photo-develop` 严格 JSON 配方；仅 `--raw` 下有效，单独使用退出码 2 |
| `--alpha <ALPHA>` | NIMA 自动选档 | 手动固定全局 auto 强度 `0.0..=1.0`；不加载 NIMA、不生成候选，仍按 `beauty`/`eyes`/`background` 检测和处理局部 |
| `--save-recipe` | off | 每次成功输出 JPEG 时写同名 JSON 配方；dry-run 不写，已有文件不覆盖 |
| `--report-jsonl <FILE>` | off | 整批结束时独占发布，每组一行 JSON。已有报告退出码 2，`-n` 不写 |
| `-h, --help` | | 显示输入支持、默认值、行为和退出码 |
| `-V, --version` | | 显示版本 |

支持的输入扩展名不区分大小写：`.arw`、`.cr2`、`.cr3`、`.jpg`、`.jpeg`。

普通模式每组输出源路径、目标路径、NIMA 前后分、选中的 α、`beauty=<两位小数>` 和实际检测到的 `faces=<数量>`；`eyes`/`background` 任一大于 0 时再追加 `eyes=<两位小数>`、`background=<两位小数>`。`--alpha` 手动模式下不打印 NIMA 分。错误与进度写 stderr。退出码：`0` 全部成功；`1` 有单组读取、检测、评分或写入失败，其余组继续；`2` 参数错误或模型加载、输出目录创建等全局初始化失败。

## 输入、分组与输出

1. 递归收集支持的图片，按“所在目录 + 小写 stem”分组。默认同组优先使用 JPG；没有可读 JPG 时，读取 RAW 元数据里的内嵌 JPEG 预览。`--raw` 下含 RAW 的组改为先由 `photo-develop` 解码并显影真实传感器数据，再回退到同组 JPG；真实显影失败时不会改用内嵌预览冒充真实 RAW。
2. JPEG 按 EXIF Orientation 摆正，`photo-develop` 输出的 RAW 显影图也已摆正。输出是直立像素，不移动、不改写输入。
3. 每组只输出一张 JPEG。默认目标为 `<输出目录>/<原stem>_retouched.jpg`；目标已存在或本批重名时，依次使用 `_retouched_1.jpg`、`_retouched_2.jpg`，绝不覆盖已有文件。
4. 默认 RAW 只解码内嵌预览，**不读取/显影传感器 RAW 数据**，因此输出分辨率受内嵌预览限制。没有内嵌预览的 RAW 会作为单组失败处理；只有 `--raw` 才使用真实传感器数据。

## 算法

所有候选共用从代理图统计出的一套参数，固定为 4 个，α 只能是 `0`、`0.5`、`0.75`、`1.0`：

1. **代理图**：最长边超过 512 才等比缩小到 512，不放大小图。代理图用于统计和 NIMA 评分。
2. **人脸检测与白平衡**：仅当 `beauty`/`eyes`/`background` 任一大于 0 时，在已摆正的全尺寸原图上用 SCRFD `det_10g` 检测一次（阈值 0.5），归一化人脸框和五点关键点复用到代理图与全尺寸图。默认只在代理图上估计白平衡：统计人脸椭圆内通过肤色门控、并排除黑发/白领等中性色的皮肤像素，按目标肤色比例（R/G=1.23、B/G=0.87）计算 R/B 增益（G 固定为 1，限制在 0.85–1.15），再把同一组增益应用到整图。无可用人脸或皮肤时自动跳过。指定 `--no-face-wb` 后直接跳过估计，代理图和全尺寸图都不应用增益，`-v` 会明确提示已禁用。白平衡在共享亮度拉伸之前执行；三者都为 0 时不加载检测器，也不估计白平衡。
3. **共享亮度拉伸**：按 Rec.709 亮度权重计算代理图像素亮度，取 0.4% 和 99.6% 分位点，使用同一线性映射 `(value - black) / (white - black)` 拉伸 RGB 并裁剪到 `[0,1]`。
4. **Gamma 与对比度**：用输入亮度中位数推算 gamma，使目标中位亮度为 0.46，并限制在 0.85–1.30；再对 gamma 后的值施加强度 0.80 的 S 型对比度曲线，pivot 取拉伸、gamma 后的实际中位亮度，避免整体压暗或提亮。低于 pivot 的中间调压暗，高于 pivot 的提亮。
5. **饱和度**：共享倍率 1.20。
6. **Unsharp mask**：基准 radius 1.5、percent 70、threshold 3；应用到全尺寸图时 radius 按 `最长边 / 512` 等比放大（不小于 1.5），避免 512 代理图上的锐化在成片分辨率下消失。
7. **皮肤美颜**：在已检测的人脸皮肤区域做 guided filter 边缘保持磨皮和轻微提亮；皮肤 mask 由 bbox 椭圆软边、YCbCr 肤色门控、眼睛/眉毛/嘴部排除和多人脸并集构成。美颜不再在皮肤 mask 内做红/蓝增益；眼睛、眉毛、嘴部和区域外像素不被磨皮或提亮。
8. **候选与选择**：每个候选都先 `blend(balanced_proxy, auto_proxy, α)`（`balanced_proxy` 在未应用增益时就是原代理图），再按需应用 `beautify(..., beauty)` 和 `apply_portrait_effects(..., eyes, background)`；未美颜、未做局部效果的原图不放进四档选择；`before_score` 仍单独对未修改的原代理图评分。NIMA 对 4 个候选打分，选期望分最高者；平分时选更小的 α。给定 `--alpha` 时完全跳过 NIMA、不加载模型，也不生成四个候选，但仍处理已启用的局部效果。
9. **全尺寸输出**：把步骤 3–6 的同一套参数应用到 `balanced_full`（使用与代理图相同的白平衡增益，未应用增益时为原全尺寸图），按选中 α 混合；再按启用情况应用 `beautify(blend(balanced_full, auto_full, α), faces, beauty)` 与 `apply_portrait_effects(..., eyes, background)`，最后以 quality 95 写 JPEG。
10. **进程隔离**：`photo-rate` 的 NIMA 与 `arw-focus` 的 SCRFD 都使用 ONNX Runtime 的单例 Environment。为避免在同一进程中初始化两次，基础美颜、眼周或背景局部任一开启时，由当前 `photo-retouch` 二进制在内部子进程中运行检测，结果回传主进程评分与输出；不新增二进制、子命令或模型文件。`--raw` 时父进程和检测子进程分别用 `photo-develop` 读取真实 RAW，每个进程仍只初始化一个 ORT Environment。

## 边界

- 全局色调部分只做亮度、gamma、对比度、饱和度和锐化；白平衡只从人脸皮肤估计，并把同一组 RGB 增益应用到整图，不做灰世界/背景采样自动白平衡，RAW 阶段沿用相机 as-shot WB。基础美颜只处理检测到的人脸皮肤区域，并在皮肤 mask 内做磨皮和轻微提亮；局部效果只有眼周提亮与基于人脸区域的背景压暗，**不做大眼、瘦脸、液化、生成像素或局部修复**。`--background` 不是精确抠图，复杂场景可能压到人物边缘或前景。
- 默认不读取 RAW 传感器数据；只有 `--raw` 才通过 `photo-develop` 真实显影，且会复用其配方和 rawler 解码能力，不另带解码器。
- NIMA 只是选择候选的评分器，可能偏好并不符合个人审美或用途的结果；重要照片应保留原图并人工复核。
- 默认模型随 `photo-rate` 与 `arw-focus` 编译进二进制，`photo-retouch` 没有第二份 `.onnx`，也不直接依赖 ONNX Runtime 或 GPU。
- 纯 CPU、离线运行；不读取图片以外的数据，不联网。

## 配方回放

`--save-recipe` 在每张成功写出的 JPEG 旁生成同名 `.json`。当前写出 `version: 2`，字段为：

```json
{
  "version": 2,
  "source": "rundata/picked/DSC00298.ARW",
  "develop": {
    "exposure_ev": 0.0,
    "contrast": 0.0,
    "highlights": 0.0,
    "shadows": 0.0,
    "saturation": 0.0,
    "temperature": 0.0,
    "tint": 0.0,
    "denoise": 0.0,
    "sharpen": 0.0
  },
  "alpha": 0.75,
  "beauty": 0.5,
  "eyes": 0.6,
  "background": 0.4,
  "auto": true
}
```

- `source` 是实际用于检测、评分和最终修图的输入；`develop` 在 `--raw` 时是完整 `DevelopRecipe`，否则为 `null`；`auto=false` 表示 `alpha` 来自 `--alpha`。
- 指定 `--no-face-wb` 时，配方额外写入 `"face_wb": false`，回放时也要加上 `--no-face-wb`。默认和旧配方省略此字段，读取时按启用处理。
- `eyes`、`background` 是局部效果强度。读取 version 1 时二者按 0.0 处理（兼容旧配方）；写出始终为 version 2。
- 读取配方时拒绝未知字段和不支持的版本。`--save-recipe` 只写 sidecar，不改变默认输出文件集合；dry-run 不写任何文件。
- JPEG 与 sidecar 作为一对命名：任一路径已存在或被本批占用，就一起加 `_1`、`_2`，绝不覆盖已有 JSON。
- 回放时使用原始输入和记录值。例如把 `develop` 提取为独立 JSON 后运行：

```bash
./target/release/photo-retouch rundata/picked/DSC00298.ARW \
  --raw --develop-recipe develop.json \
  --alpha 0.75 --beauty 0.5 --eyes 0.6 --background 0.4 -o /tmp/replay
```

同机、同输入、同 JPEG 质量下，固定人脸白平衡开关、`--alpha`、`--beauty`、`--eyes`、`--background` 和同一显影配方的输出是确定性的；已用 ARW、CR2、CR3 样本验证 `alpha`/`beauty`/`develop` 回放，并在 ARW 真实样本上验证 version 2 的 `eyes`/`background` 回放 JPEG 字节一致。

## 发布与取消

JPEG 和配方先分别写入同目录隐藏的 `.photo-*.part`，刷新并同步完成后用硬链接独占发布。已存在的路径不会被覆盖。目标卷不支持硬链接时会报错。使用 `--save-recipe` 时，先写 `.photo-retouch.pending`，再发布 JSON，最后发布 JPEG 并移除标记。两个文件无法同时出现。

启动器请求停止或 Unix 上收到 INT、TERM 时，在发布前或整组结束后停止，响应取消返回 `130`。取消保留已完成的组，正常退出清理本次暂存。强杀可能留下隐藏的 `.part`。若发布中断，下一次使用同一输出目录会提示核对 `.photo-retouch.pending` 并退出 `2`。确认进程已退出后，按标记里的源图、配方和成片绝对路径核对。将不完整的一组单独移出，保留其他任务已有的文件，再移走标记重跑。

## 机器可读报告

`--report-jsonl <FILE>` 仅在该 flag 出现时创建报告，默认不传时不产生任何文件、不改变输出。报告在指定文件的目录内暂存，处理完全部组后才独占发布。中途取消不发布半份报告，已经存在的报告保持原样并返回退出码 2。`-n` 下既不创建也不写报告。每行是一个固定字段的 JSON 对象，成功与失败都写一行，顺序与分组处理顺序一致：

```json
{"source":"rundata/picked/DSC00298.JPG","pixel_source":"jpeg","target":"rundata/retouched/DSC00298_retouched.jpg","status":"ok","nima_before":4.43,"nima_after":4.66,"alpha":1.0,"beauty":0.5,"eyes":0.0,"background":0.0,"faces":1,"auto":true,"recipe":{"version":2,"source":"rundata/picked/DSC00298.JPG","develop":null,"alpha":1.0,"beauty":0.5,"eyes":0.0,"background":0.0,"auto":true},"error":null}
```

- `status` 为 `ok` 或 `error`。失败时 `error` 为非空字符串，无法取得的数值写 `null`（例如手动 `--alpha` 下的 `nima_before` / `nima_after`）。
- `recipe` 是与 sidecar 相同的配方对象；未传 `--save-recipe` 时为 `null`。
- `pixel_source` 记录实际用作底图的 JPEG（`jpeg`）、RAW 内嵌预览（`embedded_preview`）或真实显影图（`developed_raw`）。失败时为 `null`。配方中的 `develop` 仍记录请求的显影参数。
- `photo-flow` 用该报告组装 `manifest.json`，不解析人类可读 stdout。

## 模型与许可

代码以 MIT 发布（见 `LICENSE`）。默认 NIMA 模型来自 `photo-rate/models/nima_mobilenet_aesthetic.onnx`，人脸检测模型来自 `arw-focus/models/det_10g.onnx`；`beauty`/`eyes`/`background` 任一大于 0 时使用后者。两者都没有明确的开源商业授权，按非商业/学术研究用途使用，**不得用于商业产品或生产环境**；详见 [`../THIRD_PARTY_NOTICES.md`](../THIRD_PARTY_NOTICES.md)。`--raw` 通过 `photo-develop` 间接链接 LGPL-2.1-only 的 rawler，发布时需保留相应声明。

## 文件

- `src/main.rs` — 薄入口：解析 `Args`、调用库 `run` 并设置退出码
- `src/cli.rs` — CLI、递归分组、JPEG/RAW 预览读取、方向修正、检测 worker、局部效果调度、候选评分与输出
- `src/lib.rs` — 确定性修图参数、4 档候选、可注入评分器、选择逻辑、JPEG 编码和 CLI 入口
- `src/recipe.rs` — 严格修图配方序列化、反序列化与版本/范围校验
- `src/beauty.rs` — 人脸皮肤 mask、guided filter 磨皮、提亮、只从人脸皮肤估计的白平衡，以及五点关键点眼周提亮和背景压暗
- `LICENSE` — 本 crate 的 MIT 许可

## 库入口与 phototool

`photo-retouch` 保留全部原有库 API，并公开 CLI 入口 `photo_retouch::Args` 与 `photo_retouch::run(args) -> anyhow::Result<u8>`。默认人脸检测仍使用检测子进程隔离，真实 RAW 显影与评分选档流程不变；全局自动修图的对比度、饱和度和高分辨率锐化已调整，具体参数见“算法”。

`phototool` 的 photo-retouch 标签页只启动 worker 子进程，不在 GUI 进程初始化 ORT；检测子进程经同一入口识别 `PHOTO_RETOUCH_DETECT_WORKER` 后只运行 SCRFD，不加载 NIMA。无界面示例：

```bash
PHOTOTOOL_WORKER=photo-retouch ./target/release/phototool rundata/picked --raw --develop-recipe develop.json
```
