# cp-dedup

把文件复制到目标目录的通用小工具，重名时按内容去重。适合接在 `arw-focus` 之类只输出路径的筛选命令后面。

- 目标目录里没有同名文件：直接复制。
- 有同名文件：依次比较**大小、mtime、SHA-256**，三项全同才算一致。
  - 一致：跳过（不覆盖），仍输出已有路径。
  - 不一致：保留两份；给要复制的文件加序号后缀再复制，如 `DSC00001_1.ARW`、`DSC00001_2.ARW`…（序号递增；带序号的候选文件也按同样三项比较，一致就跳过）
- 复制时保留源文件的 mtime，所以复制后再跑一次，大小/mtime/hash 仍能对上。
- 大小或 mtime 不同时直接判不一致，不算 hash；只有大小和 mtime 都相同才立刻流式算 SHA-256。
- 先写隐藏的 `.临时文件`，成功后再 rename，失败不留半截文件。
- 只复制普通文件内容，不支持递归复制目录。

## 用法

在仓库根目录执行：

```bash
cargo build --release

# 1) 管道模式：stdin 有数据（每行一个源路径），只需要给目标目录
./target/release/arw-focus /Volumes/CAMERA/DCIM -v | ./target/release/cp-dedup ./picked

# 2) cp 模式：stdin 没有数据（终端或空输入）时，第一个起的参数是源，最后一个是目标目录
./target/release/cp-dedup a.ARW b.ARW ~/Pictures/picked

# 看细节
./target/release/cp-dedup -v a.ARW ~/Pictures/picked
```

| 选项 | 说明 |
| --- | --- |
| `-v, --verbose` | 把复制/跳过/改名细节打印到 stderr |

- stdin 为终端，或读完是空数据（只有换行也算空）时，回退到参数模式。
- stdin 为空行分隔，一行一个路径（不 trim 行内空格，只去掉行尾 `\r`）。
- 目标目录必须已经存在，否则报错退出；不会自动创建。
- stdout：每个源文件最终在目标目录里的路径，一行一个（被跳过时输出已存在的那一个）。
- 退出码：`0` 全部成功（含跳过）；`1` 有源文件处理失败或目标目录不可用；`2` 用法/参数错误。

## 为什么不用现成的？

macOS 自带的 `cp -n` 只按「名字存在」跳过，不比内容；`cp -b` 只生成 `~` 备份，不按 hash、不自动加序号。`rsync` 默认用「大小 + mtime」做快速检查，`-c` 才会算校验和；`--ignore-existing` 遇到目标同名文件直接跳过，即使加 `-c` 也不替换（本机 openrsync 实测）。上游 rsync 的 `--backup` 能在覆盖前把目标另外保存成固定后缀（如 `~`），但后缀不会自动递增，目标名仍只有一份；本机的 openrsync 实测 `--backup`/`--suffix` 不生效。`ditto` 直接合并覆盖。本机没装 `fdupes` / `jdupes` / `rmlint` / `rclone`。所以「不一致就两份都保留并自动加序号」原生做不到，单写了这个。

`cp-dedup` 的 hash 是 SHA-256：大小或 mtime 不同直接判不一致，不读内容；只有目标目录里已经存在同名文件、且大小和 mtime 都相同时才立刻计算（源文件 + 目标文件各算一次，流式读完整文件）。没有同名文件时直接复制，不算 hash。

## 文件

- `src/main.rs` — CLI、stdin/参数解析、去重与复制

## 许可

[MIT](LICENSE)
