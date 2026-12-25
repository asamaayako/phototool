# arw-focus

按「AF 对焦点/合焦框是否落在眼睛（瞳孔）上」筛选 Sony ARW / Canon CR2 / CR3 原片的命令行工具。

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
./target/release/arw-focus /Volumes/CAMERA/DCIM -v | ./target/release/cp-dedup ./picked
```

| 选项 | 默认 | 说明 |
| --- | --- | --- |
| `--tol <TOL>` | `0.18` | AF 点到最近眼睛关键点的距离阈值，单位是「两眼间距」的倍数 |
| `--score <SCORE>` | `0.5` | SCRFD 人脸置信度阈值 |
| `-v, --verbose` | off | 把每张图的判定细节打印到 stderr（stdout 仍只有路径） |
| `--model <FILE>` | 内嵌 | 自定义 SCRFD ONNX 模型路径 |

退出码：`0` 正常（没有 PASS 也是 0）；`1` 路径不存在、单个文件处理失败或模型加载失败；`2` 参数错误。

## 判定方式

1. 打开 RAW 后按需 seek + 读取，解析元数据通常只读几 KB：
   - Sony ARW：TIFF → ExifIFD → Sony MakerNote，读 `0x2027 FocusLocation`（`full_w, full_h, x, y`）。
   - Canon CR2：TIFF IFD0 的 `0x0111/0x0117` 取全尺寸 JPEG 预览，MakerNote 里找 AFInfo2/AFInfo3（`0x0026/0x003C`）。
   - Canon CR3：ISOBMFF 盒读，CMT1 取方向、CMT3 取 AFInfo2/AFInfo3、顶层预览 uuid 的 PRVW 取 JPEG 预览。
2. Canon 解析 AFInfo 时使用内对焦掩码（并补上主对焦点），得到若干合焦框；Sony 得到单个 AF 点。框/点坐标先换算到显示空间。
3. 读取 EXIF Orientation（CR3 取 CMT1），把对焦框从传感器空间换算到显示空间。
4. 只 seek 读内嵌 JPEG 预览并解码，按方向旋正。CR2 预览只取 IFD0 的 strip，避免误读后面的无损 raw 数据。
5. 用内嵌的 SCRFD `det_10g.onnx`（ONNX Runtime，CPU）检测人脸和 5 个关键点：左眼、右眼、鼻尖、左嘴角、右嘴角。
6. 计算 AF 点/合焦框边缘到该图所有脸、所有眼睛关键点的最近距离，取最近的一只眼；`距离 / 两眼间距 <= --tol` 即 PASS。多张脸、多个合焦框时任意一个满足即 PASS。
7. stdout 输出 PASS 的文件路径。筛选本身不写任何文件；`-v` 会打印该文件实际读入了多少 KB。

## 已知边界

- 「对焦对的是瞳孔」这里是**元数据**口径：相机的 AF 点元数据 vs 检测到的眼部关键点（SCRFD 关键点在眼中部），不是对像素做清晰度或瞳孔分割。
- 只认人脸 + 人眼关键点，不做动物眼。
- 多张脸时，任意一张脸的任意一只眼在阈值内就 PASS，不区分谁是主体。
- 照片里必须存在 Sony `0x2027` 标签，或 Canon AFInfo2/AFInfo3（`0x0026/0x003C`）合焦框；手动对焦或部分机型/模式下可能没有，这类图直接判 FAIL。
- 佳能目前解析 AFInfo2/AFInfo3（`0x0026/0x003C`），不包含更早的 Canon AFInfo（`0x0012`）；CR2 预览按原版逻辑只取 IFD0 的 strip。
- 内嵌模型约 17 MB，不联网；macOS 上显式只用 CPU EP（默认的 CoreML EP 不支持 SCRFD 的动态输出形状）。
- 预览长边缩放到 1280，小脸的眼睛关键点精度会下降。

## 验证记录（2026-12-21 / 2026-12-25 增补 Canon）

- 真实 ARW（raw.pixls.us，ILCE-7M3 `_DSC0009.ARW` / `_DSC0010.ARW`）：正确解析 `FocusLocation` `(6000, 4000, 3000, 2000)` 和 1,150,105 字节的预览；两张都不是人像，检测 0 张脸 → FAIL。
- 合成 ARW（公开人像 JPEG + 手写 TIFF/EXIF/MakerNote）：6 张脸全部检出（最高脸分 0.83）；AF 放在眼睛上 → PASS（最近眼距离 0.002 × 眼距）；方向 6 旋转后仍 PASS；AF 放在画面中心 → 3.083 × 眼距 FAIL。
- `cargo test`：TIFF/方向/FocusLocation/预览解析的单元测试通过。
- stdout 只有匹配路径，`-v` 细节走 stderr。
- 按需读取：真实 ARW `_DSC0009.ARW`（25,639,680 B）实测读入 1,125.7 KB（元数据 2,640 B + 预览 1,123.1 KB），不再整文件读取；合成人像 ARW 眼睛处 PASS（0.027 × 眼距）、中心 FAIL（3.083 × 眼距）。
- Canon 真实样本：M50 CR3 `canon_eos_m50_02.cr3` 解析出 2 张脸，合焦框落在眼睛上（距离 0.000 × 眼距）→ PASS；M50 的 `IMG_0482_raw.CR3`/`IMG_0483_craw.CR3` 检测 0 张脸 → FAIL；R6M2 CR3 解析 44 个合焦框但画面无人脸 → FAIL；5D3 CR2 正确取 IFD0 的 1,479,160 B JPEG 预览并解析 AF=(0.5000, 0.5000)，画面无人脸 → FAIL。

## 文件

- `src/main.rs` — CLI、目录遍历、判定与输出
- `src/raw.rs` — RAW 公共类型、按需读取的 Source、格式嗅探与分发
- `src/tiff.rs` — ARW/CR2 共用的 TIFF/IFD 层
- `src/sony.rs` — Sony ARW 的 FocusLocation 解析
- `src/canon.rs` — Canon CR2/CR3 的预览、方向与 AFInfo 解析
- `src/detect.rs` — SCRFD 预处理、推理、后处理、NMS
- `models/det_10g.onnx` — 内嵌的 SCRFD 模型

## 许可

本 crate 的代码以 [MIT](LICENSE) 发布。内嵌的 `models/det_10g.onnx` 来自 InsightFace，仅限非商业学术研究使用，不受 MIT 覆盖；`arw-focus` 二进制同样包含该模型，不能用于商业产品或生产环境。详见 [`../THIRD_PARTY_NOTICES.md`](../THIRD_PARTY_NOTICES.md)。
