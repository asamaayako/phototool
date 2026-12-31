# cp-dedup

把文件复制到目标目录，重名时按原名、`_1`、`_2` 等顺序查找可复用或可用的路径。参数模式和管道模式都支持 `--verified`。

**导入原片建议用 `--verified`。** 默认快速模式可能把同名、等长、修改时间相同的不同照片当成同一份。`pick.sh` 强制使用 `--verified`。清卡前还需确认未入选文件也有备份。

- 目标目录里没有同名文件：直接复制。
- 目标目录中的符号链接（包括带序号的链接和悬空链接）会保留并跳过该文件名，继续检查下一个序号。
- 默认快速模式下，同名普通文件大小和 mtime 都相同时直接跳过，不读内容。`-v` 会标明“仅元数据匹配，未校验内容”。
- `--verified` 对每个等长的候选文件分块逐字节比较，即使 mtime 相同也只有内容完全一致才复用。遇到不同字节时停止比较当前候选文件。此选项用于复用前的比较，新复制的文件不会在写入后重新读回校验。
- 大小相同但 mtime 不同时，分块比较内容。字节完全相同就跳过，输出已有路径，保留已有文件的 mtime。
- 大小不同或比较发现内容不同时，依次尝试 `DSC00001_1.ARW`、`DSC00001_2.ARW` 等文件名。每个候选文件都按同样的规则检查。
- 复制时保留源文件的 mtime，所以正常复制后再跑一次，大小和 mtime 能对上。
- 默认管道模式按行即时处理：筛选命令输出一个路径，就立刻去重复制一个，不等上游结束。
- 先在目标目录写隐藏临时文件，写完再原子地放到目标路径。即使复制期间有其他进程占用了该路径，也不会覆盖已有文件。
- 只复制普通文件内容，不支持递归复制目录。

## 用法

在仓库根目录执行：

```bash
cargo build --release

# 1) 管道模式：stdin 有数据（每行一个源路径），只需要给目标目录
./target/release/arw-focus /Volumes/CAMERA/DCIM -v | ./target/release/cp-dedup --verified ./rundata/picked

# 2) cp 模式：stdin 没有数据（终端或空输入）时，第一个起的参数是源，最后一个是目标目录
./target/release/cp-dedup a.ARW b.ARW ~/Pictures/picked

# 逐字节校验并查看细节
./target/release/cp-dedup --verified -v a.ARW ~/Pictures/picked
```

| 选项 | 说明 |
| --- | --- |
| `--verified` | 复用已有路径前逐字节比较内容，默认关闭 |
| `--photo-groups <DIR>` | 配合 `--verified` 使用，收齐路径后按照片组编号，`DIR` 用于保存来源记录 |
| `-v, --verbose` | 把复制/跳过/改名细节打印到 stderr |

- stdin 为终端，或读到空数据（只有换行也算空）时，回退到参数模式。此时只给目标目录会报用法错误。`pick.sh` 读到第一条路径后才启动复制，正常扫描但零入选时保留旧文件并退出 0。
- stdin 每行一个路径，忽略空行（保留行内空格，去掉行尾的 `\r`）；单文件模式边读边处理。
- 目标目录必须已经存在，否则报错退出；不会自动创建。
- stdout：每个源文件最终在目标目录里的路径，一行一个（被跳过时输出已存在的那一个）。
- 退出码：`0` 全部成功（含跳过）；`1` 有源文件处理失败或目标目录不可用；`2` 用法/参数错误。

## Pick 的整组复制

`pick.sh` 将入选 RAW 和配套 JPG 交给 `cp-dedup --verified --photo-groups rundata/.picked-sources`。此模式等到输入结束再按父目录和小写 stem 组装路径，重复路径只复制一次。它只处理明确列出的普通照片文件，不自动搜索其他 RAW。单独使用 `--verified` 仍按文件处理。

- 同一组里的 `.arw`、`.cr2`、`.cr3`、`.jpg`、`.jpeg` 共用一个序号，扩展名忽略大小写。目标里任一上述扩展名的文件、目录或链接都会占用整个 stem。
- 依次尝试原名、`_1`、`_2` 等。复用需要目标成员集合完全匹配、来源记录一致、所有成员逐字节相同。来源按规范化的源路径识别，记录还包含 Unix 目标设备号和 inode。不同目录即使字节相同也分别保存。无法从路径识别挂载在同一位置、文件路径和内容也完全相同的两张卡。
- 来源记录存放在单独的目录，请为此选项指定专用目录。删除记录不会删除图片，下次将保留旧组并另存。此记录包含本地源路径。
- 整组暂存成功后才逐一独占发布。任何成员暂存失败都不会发布本组。发布期间出错会列出已发布和未发布的成员，保留源文件并继续其他组。整组完成后才写入来源记录，stdout 只列成功组的路径。

## 为什么不用现成的？

macOS 自带的 `cp -n` 只按「名字存在」跳过，不比内容；`cp -b` 只生成 `~` 备份，不按 hash、不自动加序号。`rsync` 默认用「大小 + mtime」做快速检查，`-c` 才会算校验和；`--ignore-existing` 遇到目标同名文件直接跳过，即使加 `-c` 也不替换（本机 openrsync 实测）。上游 rsync 的 `--backup` 能在覆盖前把目标另外保存成固定后缀（如 `~`），但后缀不会自动递增，目标名仍只有一份；本机的 openrsync 实测 `--backup`/`--suffix` 不生效。`ditto` 直接合并覆盖。本机没装 `fdupes` / `jdupes` / `rmlint` / `rclone`。所以「不一致就两份都保留并自动加序号」原生做不到，单写了这个。

## 文件

- `src/main.rs` — 薄入口：解析 `Args`、调用库 `run` 并设置退出码
- `src/cli.rs` — CLI、stdin/参数解析、去重与复制
- `src/cli/pick.rs` — 整组校验、暂存及来源记录
- `src/photo_groups.rs` — Pick 和 Rate 共用的照片组命名与发布规则
- `src/lib.rs` — 库入口，公开命令行参数、复制和发布函数

## 许可

[MIT](LICENSE)

## 库入口与 phototool

库调用方可通过 `cp_dedup::Args` 和 `cp_dedup::run(args)` 执行命令行流程，也可直接选择去重方式。

- `copy_dedup(src, dest_dir, verbose)` 对应命令行默认快速模式，大小和 mtime 都相同就复用已有路径。
- `copy_dedup_verified(src, dest_dir, verbose)` 对应 `--verified`，对每个大小相同的候选文件分块比较内容，只复用字节完全一致的文件。
- `publish_staged(file, name)` 在临时文件所在目录发布已写完的文件，采用与 `copy_dedup_verified` 相同的内容校验规则。

三者都按原名、`_1`、`_2` 等顺序检查，不覆盖已有文件。`photo-review` 原样导出时使用 `copy_dedup_verified`，调整后使用 `publish_staged`。

`phototool` 的 cp-dedup 标签页以 `PHOTOTOOL_WORKER=cp-dedup` 子进程运行它，窗口显示复制日志与退出码。无界面调用为 `PHOTOTOOL_WORKER=cp-dedup ./target/release/phototool <src...> <dest>`。
