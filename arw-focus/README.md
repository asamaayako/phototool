# arw-focus

按「AF 对焦点是否落在眼睛（瞳孔）上」筛选 Sony ARW 原片的命令行工具。

输入 `.arw` 文件或文件夹，stdout 只输出符合标准的文件路径（一行一个），日志和错误走 stderr，方便接 `>` / `xargs` / 管道。
本工具只筛选、不复制；需要去重拷贝时用管道接同仓库的 `cp-dedup`（用法见 [`../cp-dedup/README.md`](../cp-dedup/README.md)）。

## 用法

在仓库根目录执行：

```bash
cargo build --release

# 递归筛选一个文件夹，细节打印到 stderr
./target/release/arw-focus ~/Pictures/2026-12 -v > picked.txt

# 多个路径、调宽容忍度
./target/release/arw-focus a.ARW photos/ --tol 0.12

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

1. 打开 ARW 后按需 seek + 读取：只读 TIFF 头、IFD/Exif 表、Sony MakerNote 条目表和 8 字节 FocusLocation；解析元数据通常只读几 KB。
2. 解析 ARW（TIFF → ExifIFD → Sony MakerNote）里的 `0x2027 FocusLocation`：`(full_w, full_h, x, y)`，即相机记录的 AF 对焦点。
3. 读取 EXIF Orientation，把对焦点从传感器空间换算到显示空间。
4. 只 seek 读 ARW 中最大的内嵌 JPEG 预览（通常约 1 MB，而不是整张 25 MB 的 ARW）并解码，按方向旋正。
5. 用内嵌的 SCRFD `det_10g.onnx`（ONNX Runtime，CPU）检测人脸和 5 个关键点：左眼、右眼、鼻尖、左嘴角、右嘴角。
6. 计算 AF 点到该图所有脸、所有眼睛关键点的距离，取最近的一只眼；`距离 / 两眼间距 <= --tol` 即 PASS。
7. stdout 输出 PASS 的文件路径。筛选本身不写任何文件；`-v` 会打印该文件实际读入了多少 KB。

## 已知边界

- 「对焦对的是瞳孔」这里是**元数据**口径：相机的 AF 点元数据 vs 检测到的眼部关键点（SCRFD 关键点在眼中部），不是对像素做清晰度或瞳孔分割。
- 只认人脸 + 人眼关键点，不做动物眼。
- 多张脸时，任意一张脸的任意一只眼在阈值内就 PASS，不区分谁是主体。
- 照片里必须存在 Sony `0x2027` 标签；手动对焦或部分机型/模式下可能没有，这种图直接判 FAIL。
- 内嵌模型约 17 MB，不联网；macOS 上显式只用 CPU EP（默认的 CoreML EP 不支持 SCRFD 的动态输出形状）。
- 预览长边缩放到 1280，小脸的眼睛关键点精度会下降。

## 验证记录（2026-12-21）

- 真实 ARW（raw.pixls.us，ILCE-7M3 `_DSC0009.ARW` / `_DSC0010.ARW`）：正确解析 `FocusLocation` `(6000, 4000, 3000, 2000)` 和 1,150,105 字节的预览；两张都不是人像，检测 0 张脸 → FAIL。
- 合成 ARW（公开人像 JPEG + 手写 TIFF/EXIF/MakerNote）：6 张脸全部检出（最高脸分 0.83）；AF 放在眼睛上 → PASS（最近眼距离 0.002 × 眼距）；方向 6 旋转后仍 PASS；AF 放在画面中心 → 3.083 × 眼距 FAIL。
- `cargo test`：TIFF/方向/FocusLocation/预览解析的单元测试通过。
- stdout 只有匹配路径，`-v` 细节走 stderr。
- 按需读取：真实 ARW `_DSC0009.ARW`（25,639,680 B）实测读入 1,125.7 KB（元数据 2,640 B + 预览 1,123.1 KB），不再整文件读取；合成人像 ARW 眼睛处 PASS（0.027 × 眼距）、中心 FAIL（3.083 × 眼距）。

## 文件

- `src/main.rs` — CLI、目录遍历、判定与输出
- `src/tiff.rs` — ARW / TIFF / ExifIFD / Sony MakerNote 解析
- `src/detect.rs` — SCRFD 预处理、推理、后处理、NMS
- `models/det_10g.onnx` — 内嵌的 SCRFD 模型

## 许可

本 crate 的代码以 [MIT](LICENSE) 发布。内嵌的 `models/det_10g.onnx` 来自 InsightFace，仅限非商业学术研究使用，不受 MIT 覆盖；`arw-focus` 二进制同样包含该模型，不能用于商业产品或生产环境。详见 [`../THIRD_PARTY_NOTICES.md`](../THIRD_PARTY_NOTICES.md)。
