# photo-rate

用 NIMA（Neural Image Assessment）MobileNet 模型给照片评分，再把 NIMA 原始期望分按固定区间线性映射到 1–10，按映射分把图片移动到 `rundata/rated/1`…`rundata/rated/10` 子目录的命令行工具。

默认读取 `./rundata/picked`，输出到 `./rundata/rated`。同一个 stem 的 RAW/JPG 会成组处理：优先用 JPG 评分，没有 JPG 时读取 RAW 的内嵌 JPEG 预览；整组文件会一起移动到同一个分数目录，并在文件名前加两位分数前缀，方便自然排序。

加 `--raw` 后，含 RAW 的组改为用 `photo-develop` 真实解码传感器数据并显影，再用显影图评分；没有 RAW 的组仍使用 JPG。`--develop-recipe` 可指定 `photo-develop` 的严格 JSON 配方，且只能与 `--raw` 一起使用。默认行为不读取/显影 RAW 传感器数据。

> 映射分是模型按训练数据给出的相对参考值，不是“这张照片好不好看”的绝对结论。筛图时建议先 `-n` 看看排序，再决定最终保留哪些。

## 用法

```bash
# 默认：读取 ./rundata/picked，移动到 ./rundata/rated/1..10
./target/release/photo-rate

# 先只评分并打印计划，不创建目录、不移动文件
./target/release/photo-rate -n

# 指定输入和输出
./target/release/photo-rate ~/Pictures/picked -o ~/Pictures/rated

# 不加分数前缀
./target/release/photo-rate --no-prefix

# 自定义 NIMA ONNX 模型
./target/release/photo-rate --model /path/to/nima.onnx -v

# 真实显影 RAW 后评分；默认配方为 exposure 0 等，也可指定严格 JSON 配方
./target/release/photo-rate --raw
./target/release/photo-rate --raw --develop-recipe recipe.json
```

## 选项

| 选项 | 默认 | 说明 |
| --- | --- | --- |
| `PATH...` | `rundata/picked` | 输入 RAW/JPEG 文件或目录，可多个 |
| `-o, --output <DIR>` | `rundata/rated` | 输出目录，下面创建 `1`…`10` 子目录 |
| `--model <FILE>` | 内嵌模型 | 自定义 NIMA ONNX 模型 |
| `-n, --dry-run` | off | 只评分并打印移动计划，不创建目录、不移动文件 |
| `--no-prefix` | off | 不在文件名前加分数字母前缀 |
| `-v, --verbose` | off | 打印评分来源、NIMA 原始分与映射分到 stderr |
| `--raw` | off | 含 RAW 的组优先用 `photo-develop` 真实显影图评分；无 RAW 的组仍用 JPG |
| `--develop-recipe <FILE>` | 内置默认配方 | `photo-develop` 严格 JSON 配方；仅 `--raw` 下有效，单独使用退出码 2 |

stdout 每行是 `映射分\t分数段\t源路径\t->\t目标路径`，进度和错误走 stderr。

退出码：`0` 全部成功；`1` 有单张图片读取、评分或移动失败（其余继续处理）；`2` 参数错误或模型加载等全局错误。

## 行为

1. 递归查找支持的文件：`.arw` / `.cr2` / `.cr3` / `.jpg` / `.jpeg`（大小写不敏感）。
2. 按“所在目录 + 小写 stem”分组。同组优先用 JPG 评分；没有可读 JPG 时，从 RAW 元数据定位内嵌 JPEG 预览并解码。RAW 和 JPG 都会按 EXIF Orientation 摆正。`--raw` 下，含 RAW 的组改为先由 `photo-develop` 完整解码/显影 RAW，再用该图评分；真实显影失败时仍可回退到同组 JPG。没有 RAW 的组不受影响，分组、整组移动、分数前缀和重名规则不变。
3. NIMA 输入为 224×224 RGB，按官方 NIMA 预处理 `x / 127.5 - 1`。模型输出 10 个分数概率；如果模型输出已经是概率（和约为 1）就直接使用，否则先做 softmax。最终分数是 `Σ((i+1) × p[i])`。
4. 把 NIMA 原始分按固定区间 `3.50–5.08` 线性映射到 `1–10`：`1 + (原始分 - 3.50) / (5.08 - 3.50) × 9`，超出区间的值夹到 1 或 10，再四舍五入作为桶号。例如原始分 4.43 → 映射分约 6.3 → `rundata/rated/6`，文件名前缀 `06_`；原始分 5.08 及以上 → `rundata/rated/10`，前缀 `10_`。`-v` 会同时打印 NIMA 原始分。
5. 默认是**移动**而不是复制。目标已存在同名文件时不会覆盖，会自动加 `_1`、`_2` 后缀；跨文件系统移动会退化为复制后删除，并尽量保留 mtime。
6. `-n` 不创建输出目录、不移动文件，只打印每张图将去的路径；正式运行会先创建输出目录和 `1`…`10` 子目录。

当前映射锚点（3.50 / 5.08）是按现有 `rundata/picked` 的 NIMA 分布固定的；它只改变归档分与目录，不改变模型本身。

## 模型与许可

- 默认内嵌模型：`models/nima_mobilenet_aesthetic.onnx`（NIMA MobileNet）。
- 模型来源：[RicSchonfelder/OpenShoot](https://github.com/RicSchonfelder/OpenShoot) 的 `core/models/nima_mobilenet_aesthetic.onnx`；OpenShoot 记录的来源为 [cromsc/nima-mobilenet-aesthetic](https://huggingface.co/cromsc/nima-mobilenet-aesthetic)。
- NIMA 公开权重没有明确的开源许可，按非商业/学术研究用途使用；**不得用于商业产品或生产环境，商用需向权利人取得授权或替换模型**。本项目代码以 MIT 发布，但模型不受 MIT 覆盖，详见 [`../THIRD_PARTY_NOTICES.md`](../THIRD_PARTY_NOTICES.md)。
- 参考配置与预处理差异见 OpenShoot 的 `core/src/ml.rs` 和官方 NIMA 参考实现；本工具采用官方 NIMA 的 `x / 127.5 - 1` 预处理，并避免重复 softmax。

## 文件

- `src/main.rs` — 薄入口：解析 `Args`、调用库 `run` 并设置退出码
- `src/cli.rs` — CLI、目录遍历、RAW/JPG 成组、评分与移动
- `src/lib.rs` — 共享 NIMA 评分库与 CLI 入口，供 `photo-retouch` 等工具复用，不携带第二份模型
- `src/model.rs` — NIMA ONNX 推理与预处理
- `models/nima_mobilenet_aesthetic.onnx` — 内嵌 NIMA 模型
- `LICENSE` — 本 crate 的 MIT 许可

## 库入口与 phototool

`photo-rate` 保留 `model` 等原有库 API，并公开 CLI 入口 `photo_rate::Args` 与 `photo_rate::run(args) -> anyhow::Result<u8>`。评分、RAW 显影、默认模型和输出命名行为不变。

`phototool` 的 photo-rate 标签页以 `PHOTOTOOL_WORKER=photo-rate` 子进程运行，控制台显示评分日志与退出码；worker 模式也可从命令行无界面调用。
