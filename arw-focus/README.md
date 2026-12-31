# arw-focus

按「AF 对焦点/合焦框是否落在眼睛（瞳孔）上」筛选 Sony ARW / Canon CR2 / CR3 原片的命令行工具。默认读取内嵌 JPEG 预览；`--raw` 可改用 `photo-develop` 的真实传感器显影图。

输入 `.arw` / `.cr2` / `.cr3` 文件或文件夹，stdout 只输出符合标准的文件路径（一行一个），日志和错误走 stderr，方便接 `>` / `xargs` / 管道。
本工具只筛选、不复制；需要去重拷贝时用管道接同仓库的 `cp-dedup`（用法见 [`../cp-dedup/README.md`](../cp-dedup/README.md)）。

## 用法

在仓库根目录执行：

```bash
cargo build --release

# 递归筛选一个文件夹，细节打印到 stderr
./target/release/arw-focus ~/Pictures/2026-12 -v > picked.txt

# 多个路径、调宽容忍度
./target/release/arw-focus a.ARW b.CR2 photos/ --tol 0.12

# 相机作为 U 盘挂载后直接筛选，并通过管道把选中的去重复制到目标目录
./target/release/arw-focus /Volumes/CAMERA/DCIM -v | ./target/release/cp-dedup --verified ./rundata/picked

# 改用真实 RAW 显影图检测，并套用显影配方
./target/release/arw-focus ~/Pictures/2026-12 --raw --develop-recipe develop.json -v
```

| 选项 | 默认 | 说明 |
| --- | --- | --- |
| `--tol <TOL>` | `0.18` | AF 点到最近眼睛关键点的距离阈值，单位是「两眼间距」的倍数 |
| `--score <SCORE>` | `0.5` | SCRFD 人脸置信度阈值 |
| `-v, --verbose` | off | 把每张图的判定细节打印到 stderr（stdout 仍只有路径） |
| `--model <FILE>` | 内嵌 | 自定义 SCRFD ONNX 模型路径 |
| `--raw` | off | 用 `photo-develop` 解码真实传感器 RAW 并显影；失败不回退内嵌预览 |
| `--develop-recipe <FILE>` | 默认显影 | 仅配合 `--raw`；严格 JSON 显影配方 |

退出码：`0` 正常（没有 PASS 也是 0）；`1` 路径不存在、单个文件处理失败或模型加载失败；`2` 参数错误。

## 真实 RAW 模式

默认只读 RAW 内嵌的 JPEG 预览，不触碰传感器数据。加 `--raw` 后调用 `photo-develop` 解码真实 RAW 并完成显影，人脸检测使用完整显影图；显影失败直接报错，不会静默回退到预览图。`--develop-recipe <FILE>` 使用 `photo-develop` 的严格 JSON 配方，单独使用或配方非法均为参数错误（退出码 2）。

## 判定方式

1. 打开 RAW 后按需 seek + 读取，解析元数据通常只读几 KB：
   - Sony ARW：TIFF → ExifIFD → Sony MakerNote，读 `0x2027 FocusLocation`（`full_w, full_h, x, y`）。
   - Canon CR2：TIFF IFD0 的 `0x0111/0x0117` 取全尺寸 JPEG 预览，MakerNote 里找 AFInfo2/AFInfo3（`0x0026/0x003C`）。
   - Canon CR3：ISOBMFF 盒读，CMT1 取方向、CMT3 取 AFInfo2/AFInfo3、顶层预览 uuid 的 PRVW 取 JPEG 预览。
2. Canon 解析 AFInfo 时使用内对焦掩码（并补上主对焦点），得到若干合焦框；Sony 得到单个 AF 点。每个点或框都保留自身未旋转的 AF 参考宽高。
3. 读取 EXIF Orientation（CR3 取 CMT1），详细日志里的 AF 中心位置按显示方向换算。
4. 默认只 seek 读内嵌 JPEG 预览并解码，按方向旋正；CR2 预览只取 IFD0 的 strip，避免误读后面的无损 raw 数据。加 `--raw` 时改为调用 `photo-develop` 解码真实传感器 RAW，并用显影后的全分辨率图做检测。
5. 用内嵌的 SCRFD `det_10g.onnx`（ONNX Runtime，CPU）检测人脸和 5 个关键点：左眼、右眼、鼻尖、左嘴角、右嘴角。
6. 先排除旋正后检测图中眼距小于 1.5 像素的人脸。再把左右眼归一化坐标分别按 EXIF 方向逆变换（方向 6 和 8 互逆），乘以当前 AF 区域的参考宽高。在这套坐标中计算两眼间距和最近一眼到 AF 点或合焦框的距离，眼睛在框内或框边时距离为零。对每张脸、每个 AF 区域分别求比值，任意一个满足 `距离 / 两眼间距 <= --tol` 即 PASS。
7. stdout 输出 PASS 的文件路径。筛选本身不写任何文件；`-v` 会打印该文件实际读入了多少 KB。

例如 AF 参考尺寸为 6000×4000，左右眼水平相距画面宽度的 10%，对应眼距为 600 个 AF 像素。最近眼距 AF 点 60 像素时，比例为 0.10。同一构图和关键点在 1500×1000 预览与全尺寸图中均通过。默认阈值 0.18 包含边界，距离 108 像素时通过，109 像素时失败。

## 已知边界

- 坐标映射假定检测图与 AF 参考画面覆盖相同构图。不同裁切、留边或关键点检测差异仍可能影响判定。

- 「对焦对的是瞳孔」这里是**元数据**口径：相机的 AF 点元数据 vs 检测到的眼部关键点（SCRFD 关键点在眼中部），不是对像素做清晰度或瞳孔分割。
- 只认人脸 + 人眼关键点，不做动物眼。
- 多张脸时，任意一张脸的任意一只眼在阈值内就 PASS，不区分谁是主体。
- 默认模式要求照片有可读的内嵌 JPEG 预览；`--raw` 不依赖内嵌预览，但要求该 RAW 能被 rawler 解码，且失败不会回退预览。
- 照片里必须存在 Sony `0x2027` 标签，或 Canon AFInfo2/AFInfo3（`0x0026/0x003C`）合焦框；手动对焦或部分机型/模式下可能没有，这类图直接判 FAIL。
- 佳能目前解析 AFInfo2/AFInfo3（`0x0026/0x003C`），不包含更早的 Canon AFInfo（`0x0012`）；CR2 预览按原版逻辑只取 IFD0 的 strip。
- 内嵌模型约 17 MB，不联网；macOS 上显式只用 CPU EP（默认的 CoreML EP 不支持 SCRFD 的动态输出形状）。
- 预览长边缩放到 1280，小脸的眼睛关键点精度会下降；`--raw` 仍按同一检测路径缩放。
- `--raw` 比默认模式慢，并受 `photo-develop` 默认显影参数影响；需要固定风格时用 `--develop-recipe`。

## 历史验证记录（2026-12-21 / 2026-12-25 增补 Canon）

以下实拍和合成样本的比值来自统一 AF 坐标之前的版本。

- 真实 ARW（raw.pixls.us，ILCE-7M3 `_DSC0009.ARW` / `_DSC0010.ARW`）：正确解析 `FocusLocation` `(6000, 4000, 3000, 2000)` 和 1,150,105 字节的预览；两张都不是人像，检测 0 张脸 → FAIL。
- 合成 ARW（公开人像 JPEG + 手写 TIFF/EXIF/MakerNote）：6 张脸全部检出（最高脸分 0.83）；AF 放在眼睛上 → PASS（最近眼距离 0.002 × 眼距）；方向 6 旋转后仍 PASS；AF 放在画面中心 → 3.083 × 眼距 FAIL。
- `cargo test`：TIFF/方向/FocusLocation/预览解析的单元测试通过。
- stdout 只有匹配路径，`-v` 细节走 stderr。
- 按需读取：真实 ARW `_DSC0009.ARW`（25,639,680 B）实测读入 1,125.7 KB（元数据 2,640 B + 预览 1,123.1 KB），不再整文件读取；合成人像 ARW 眼睛处 PASS（0.027 × 眼距）、中心 FAIL（3.083 × 眼距）。
- Canon 真实样本：M50 CR3 `canon_eos_m50_02.cr3` 解析出 2 张脸，合焦框落在眼睛上（距离 0.000 × 眼距）→ PASS；M50 的 `IMG_0482_raw.CR3`/`IMG_0483_craw.CR3` 检测 0 张脸 → FAIL；R6M2 CR3 解析 44 个合焦框但画面无人脸 → FAIL；5D3 CR2 正确取 IFD0 的 1,479,160 B JPEG 预览并解析 AF=(0.5000, 0.5000)，画面无人脸 → FAIL。
- 真实 RAW 模式（2026-12-28 增补）：`rundata/picked/DSC00298.ARW` 默认与 `--raw` 均 PASS（stdout 相同）；`--raw --develop-recipe` 接受合法配方；`--develop-recipe` 单独用或非法配方退出码 2。

## 文件

- `src/main.rs` — 薄入口：解析 `Args`、调用库 `run` 并设置退出码
- `src/cli.rs` — CLI、目录遍历、判定与输出
- `src/lib.rs` — 供其他工具复用的库入口（CLI 的 `Args`/`run`、RAW/预览解析与方向处理）
- `src/raw.rs` — RAW 公共类型、按需读取的 Source、格式嗅探与分发
- `src/tiff.rs` — ARW/CR2 共用的 TIFF/IFD 层
- `src/sony.rs` — Sony ARW 的 FocusLocation 解析
- `src/canon.rs` — Canon CR2/CR3 的预览、方向与 AFInfo 解析
- `src/detect.rs` — SCRFD 预处理、推理、后处理、NMS
- `models/det_10g.onnx` — 内嵌的 SCRFD 模型
- 依赖 `photo-develop` 以支持 `--raw`；`--raw` 模式会间接链接 rawler

## 许可

本 crate 的代码以 [MIT](LICENSE) 发布。内嵌的 `models/det_10g.onnx` 来自 InsightFace，仅限非商业学术研究使用，不受 MIT 覆盖；`arw-focus` 二进制同样包含该模型，不能用于商业产品或生产环境。`--raw` 模式链接的 rawler 为 LGPL-2.1-only，详见 [`../THIRD_PARTY_NOTICES.md`](../THIRD_PARTY_NOTICES.md)。

## 库入口与 phototool

`arw-focus` 保留全部原有库 API，并公开 CLI 入口：`arw_focus::Args`（`clap::Parser`）和 `arw_focus::run(args) -> anyhow::Result<u8>`。`src/main.rs` 只解析 `Args`、调用 `run` 并按原规则打印错误和设置退出码，原有参数、默认值、帮助文本不变。

`phototool` 的 arw-focus 标签页可运行同一实现：填写表单后以 `PHOTOTOOL_WORKER=arw-focus` 子进程执行，窗口显示其输出与退出码。也可以无界面直接调用 `PHOTOTOOL_WORKER=arw-focus ./target/release/phototool <args...>`。
