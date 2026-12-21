# phototool

Sony ARW 筛选与去重拷贝的命令行工具集（Cargo workspace）。

## 工具

- [`arw-focus`](arw-focus/README.md) — 读取 ARW 对焦元数据与内嵌预览，判断 AF 对焦点是否落在人眼（瞳孔）上；stdout 输出通过筛选的文件路径。
- [`cp-dedup`](cp-dedup/README.md) — 按目标目录内容去重拷贝：同名文件按大小、mtime、SHA-256 比较；相同跳过，不同则自动加序号保留两份。

## 构建

```bash
cargo build --release
```

生成：

- `target/release/arw-focus`
- `target/release/cp-dedup`

## 流水线示例

```bash
# 从相机挂载目录筛选对焦在瞳孔上的 ARW，并去重拷贝到目标目录
./target/release/arw-focus /Volumes/CAMERA/DCIM -v \
  | ./target/release/cp-dedup ~/Pictures/picked
```

## 测试

```bash
cargo test --workspace
```
