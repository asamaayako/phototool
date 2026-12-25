# phototool

Sony ARW / Canon CR2 / CR3 筛选与去重拷贝的命令行工具集（Cargo workspace）。

## 工具

- [`arw-focus`](arw-focus/README.md) — 读取 ARW / CR2 / CR3 对焦元数据与内嵌预览，判断 AF 对焦点/合焦框是否落在人眼（瞳孔）上；stdout 输出通过筛选的文件路径。
- [`cp-dedup`](cp-dedup/README.md) — 按目标目录内容去重拷贝：同名文件按大小、mtime、SHA-256 比较；相同跳过，不同则自动加序号保留两份。

## 下载

[Releases](https://github.com/asamaayako/phototool/releases) 提供预编译包（macOS arm64、Linux x86_64），解压后二进制在 `bin/`，根目录有 `pick.sh`。

注意：`arw-focus` 内嵌了仅限**非商业学术研究**使用的模型，不能用于商业产品或生产环境，详见[协议](#协议)。

推送到 `main` 时，`.github/workflows/release.yml` 会比较两个 `Cargo.toml` 的版本号，只有版本变化才构建并创建 `v<版本号>` 的 Release（两个 crate 的版本必须一致）。也可以推与版本号一致的 `v*` 标签强制发版，或在 Actions 页面手动触发。

## 构建

```bash
cargo build --release
```

生成：

- `target/release/arw-focus`
- `target/release/cp-dedup`

## 简单用法

预编译包用 `./bin/arw-focus`、`./bin/cp-dedup`；从源码构建则用 `target/release/...`。两个工具的 `--help` 都写了完整选项、输入输出格式和退出码。

### arw-focus：筛出对焦在眼睛上的 RAW

```bash
# 递归筛选一个目录，细节走 stderr，stdout 只输出 PASS 的文件路径
./target/release/arw-focus ~/Pictures/2026-12 -v > picked.txt

# 多个路径，或调严/放宽阈值（AF 点到眼睛的距离，单位是两眼间距的倍数）
./target/release/arw-focus a.ARW b.CR2 photos/ --tol 0.12
```

### cp-dedup：去重拷贝

```bash
# 直接给源文件 + 目标目录（目标目录必须已存在）
./target/release/cp-dedup a.ARW b.ARW ~/Pictures/picked

# 从 stdin 接收源路径，只给目标目录
printf '%s\n' a.ARW b.ARW | ./target/release/cp-dedup ~/Pictures/picked
```

同名文件按大小、mtime、SHA-256 比较：完全一致就跳过，不一致则保留原文件，把新文件改名为 `名字_1.ARW` 另存。

### 管道串起来

```bash
# 从相机挂载目录筛选对焦在瞳孔上的 RAW，并去重拷贝到目标目录
./target/release/arw-focus /Volumes/CAMERA/DCIM -v \
  | ./target/release/cp-dedup ./picked
```

## 一键筛选

插卡后直接跑：

```bash
./pick.sh            # 自动找 /Volumes/*/DCIM
./pick.sh 路径...     # 或指定 .arw/.cr2/.cr3 文件 / 目录
```

源码目录里会先自动构建；预编译包里直接用 `bin/` 里的二进制。结果去重拷进 `./picked/`；每张入选的 RAW 会顺带复制同目录同名的 JPG（若存在，只看名字，不参与筛选）。进度日志走 stderr，stdout 输出最终路径。

## 协议

代码以 [MIT](LICENSE) 发布。每个 crate 在各自目录下带有一份 `LICENSE`，可单独调整协议。

注意：`arw-focus` 内嵌的人脸模型 `det_10g.onnx` 来自 InsightFace，**仅限非商业学术研究使用**，不受 MIT 覆盖；`arw-focus` 二进制同样受此约束，不能用于商业产品或生产环境。详见 [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md)。

## 测试

```bash
cargo test --workspace
```
