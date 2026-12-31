# photo-flow

`photo-flow` 是一条命令的批量修图工作流：递归收集 JPEG / RAW，按 `photo-retouch` 的 parent+stem 语义分组，调用同目录的 `photo-retouch` 完成检测、NIMA 选档、局部效果和全尺寸输出，再补齐 before/after 缩略图、RAW 显影统计与严格 `manifest.json`。所有处理都在本地 CPU 上完成，不联网，不移动或改写输入。默认增量复用 `rundata/flow/`，跳过已成功完成且结果齐全的组。

`photo-retouch` 负责检测、NIMA 选档、修图和 RAW before 缩略图。`photo-develop --stats` 提供可选的 RAW 显影统计。

## 用法

```bash
# 默认读取 ./rundata/picked，写入/续写 ./rundata/flow
./target/release/photo-flow

# 指定输入与 run 目录，自动跳过已完成的组
./target/release/photo-flow rundata/picked -o /tmp/run

# 强制重跑全部输入组，在原目录追加结果
./target/release/photo-flow rundata/picked --force

# 修图完成后，最多同时处理 4 组缩略图和 RAW 统计
./target/release/photo-flow rundata/picked --jobs 4

# 主动新建独立目录：默认以 rundata/flow 为基名选下一个未使用的 rundata/flow_1、rundata/flow_2……
./target/release/photo-flow rundata/picked --new-out

# 实时显示检测与逐组日志
./target/release/photo-flow rundata/picked -v

# 透传真实 RAW 显影与严格配方
./target/release/photo-flow rundata/picked --raw --develop-recipe develop.json

# 手动固定 alpha，并透传局部效果
./target/release/photo-flow rundata/picked --alpha 0.75 --beauty 0.5 --eyes 0.6 --background 0.4

# 使用自定义 NIMA 模型
./target/release/photo-flow rundata/picked --model /path/to/nima.onnx
```

`photo-retouch` 与 `photo-develop` 从 `photo-flow` 自身可执行文件所在目录查找，因此预编译包解压后直接运行 `bin/photo-flow` 即可；从源码构建则使用 `target/release/photo-flow`。

递归输入目录与输出目录必须分开。相同或互相包含时退出码为 2，例如请用 `photo-flow photos -o flow`。递归扫描跳过含 `.photo-flow.lock` 的 run，也跳过含 `manifest.json` 且有 `retouched/` 或 `thumbs/` 的旧 run。要再次修某张成片，可直接指定它的文件路径。

## 选项

| 选项 | 默认 | 说明 |
| --- | --- | --- |
| `PATH...` | `rundata/picked` | 输入文件或目录，可多个；目录递归扫描 `.arw/.cr2/.cr3/.jpg/.jpeg`（不区分大小写） |
| `-o, --out <DIR>` | `rundata/flow` | 默认和显式指定的 run 目录都会增量复用，保留旧数据 |
| `--force` | off | 不跳过任何输入组，保留原有结果并追加新项 |
| `--new-out` | off | 主动新建独立目录：以 `--out` 值（默认 `rundata/flow`）为基名，选下一个未使用的 `rundata/flow`/`rundata/flow_1`/……；与旧行为不同，必须显式打开 |
| `--jobs <N>` | `1` | 每次最多并行处理 N 组的 before/after 缩略图、RAW 统计和清单条目。只接受 1–16 的整数，其他值退出码为 2 |
| `-v, --verbose` | off | 实时显示 `photo-retouch` 的检测阶段、逐组结果与 `-v` 详细日志；默认仍是缓冲后转发 |
| `--raw` | off | 透传 `photo-retouch`：含 RAW 的组用真实传感器显影图 |
| `--develop-recipe <FILE>` | 内置默认配方 | 透传 `photo-retouch` / `photo-develop` 的严格 JSON 配方；仅 `--raw` 下有效，单独使用退出码 2 |
| `--alpha <ALPHA>` | NIMA 自动选档 | 透传 `photo-retouch`：固定全局强度 `0.0..=1.0`，跳过 NIMA |
| `--beauty <AMOUNT>` | `0.5` | 透传 `photo-retouch`：基础美颜强度 `0.0..=1.0` |
| `--no-face-wb` | off | 透传 `photo-retouch`，单独关闭默认启用的人脸白平衡，保留其他人像效果和自动调色 |
| `--eyes <AMOUNT>` | `0` | 透传 `photo-retouch`：眼周提亮强度 `0.0..=1.0` |
| `--background <AMOUNT>` | `0` | 透传 `photo-retouch`：背景压暗强度 `0.0..=1.0` |
| `--model <FILE>` | 内嵌 NIMA | 透传 `photo-retouch`：自定义 NIMA ONNX 模型 |
| `-h, --help` | | 显示完整选项、run 布局和退出码 |
| `-V, --version` | | 显示版本 |

修图参数沿用 `photo-retouch` 的校验。数值非有限、越界或无法解析时退出码为 2。

`photo-flow` 将所有待处理组一次交给 `photo-retouch`，等它退出并校验完整份报告后才按 `--jobs` 指定的并发数处理各组。默认串行。并行时，多个 `photo-develop` 子进程可能同时运行，内存占用也会增加。后处理告警在所有组完成后按报告顺序输出。清单顺序、条目编号和增量复用均不受 `--jobs` 影响。

## run 目录

```text
rundata/flow/
├── .photo-flow.lock            # 同一 run 目录的单写锁（自动创建并保留）
├── manifest.json               # version 1；复用目录时保留旧项、追加新项
├── retouch-report.jsonl        # photo-retouch 机器可读报告（重名时 _1、_2…）
├── retouched/                  # 全尺寸 JPEG 与同名配方 JSON（碰撞加 _1、_2…）
└── thumbs/                     # 最长边 480 的 before/after JPEG，按唯一 item id 命名
```

`photo-flow` 对每个待处理组强制传 `--save-recipe`，并传 `--report-jsonl <run>/retouch-report.jsonl`（已有同名报告时改用 `retouch-report_1.jsonl` 等）。`photo-retouch` 的退出码会被显式处理：`0` 全部成功；`1` 有单组失败但继续；`2` 或信号终止视为全局错误。不会解析人类可读 stdout 来代替 JSON 报告。默认模式缓冲子进程输出再转发；加 `-v/--verbose` 时直接继承终端，检测与逐组日志实时出现。内部 `photo-develop` 调用失败也记录到 stderr，但只把对应字段写成 `null`。

### 运行汇总

默认模式和 `-v` 模式都向 stderr 打印汇总。每个实际处理的组新增一项，成功和失败按本次新增项的最终状态统计。跳过的组单独计数。复用目录时，汇总会显示本次实际使用的报告文件名。

```text
photo-flow: 处理 3 组，跳过 5 组，本次新增 3 项，成功 2 项，失败 1 项
  输出目录：/tmp/flow
  JSONL 报告：/tmp/flow/retouch-report_1.jsonl
  manifest：/tmp/flow/manifest.json
```

如果全部跳过，退出码为 0，汇总显示处理和新增均为 0、实际跳过的组数及「JSONL 报告：本次未生成」。此时不启动 `photo-retouch` 或 `photo-develop`，不创建报告，也不重写清单。

`--new-out` 下的路径指向实际新建的目录。参数或全局错误（退出码 2）沿用原有报错，不打印完成汇总。

### manifest.json

顶层为 `version: 1` 和 `items`。条目字段如下。

| 字段 | 含义 |
| --- | --- |
| `id` | 组序号，如 `0001`；同时用于缩略图文件名和审阅项标识 |
| `source` | 实际用于修图的输入路径（来自 JSONL 报告） |
| `pixel_source` | 可选，实际解码方式为 `jpeg`、`embedded_preview` 或 `developed_raw`。旧项可缺省 |
| `fingerprint` | 可选，记录组内全部输入文件和请求的修图参数，用于增量复用 |
| `target` | 全尺寸结果 JPEG，相对 run 目录；失败时 `null` |
| `recipe` | 同名配方 JSON，相对 run 目录；失败时 `null` |
| `before_thumb` / `after_thumb` | 缩略图相对路径；无法取得时 `null` |
| `nima_before` / `nima_after` | 原始 NIMA 期望分；手动 `--alpha` 或失败时 `null` |
| `photo_rate_before` / `photo_rate_after` | 把上述 NIMA 原分按 photo-rate 的固定区间 3.50–5.08 映射到 1–10 的参考分；仅用于展示，不参与选档；无 NIMA 分时 `null` |
| `alpha` / `beauty` / `eyes` / `background` | 本组实际参数；无法取得时 `null` |
| `faces` | 检测到的人脸数；无法取得时 `null` |
| `auto` | `true` 表示 NIMA 自动选档，`false` 表示手动 `--alpha`；失败时可为 `null` |
| `raw_stats` | `photo-develop --stats` 返回的 JSON 对象；无 RAW 或失败时 `null` |
| `status` | `ok` 或 `failed` |
| `error` | 失败原因；成功时 `null` |

`items` 保持各组 `retouch-report.jsonl` 的报告顺序；默认目录复用时，旧 items 在前，新 items 追加在后。单组失败不会中断后续组，manifest 仍写出。

### 重跑与碰撞

- 默认输出固定为 `rundata/flow/`；已有 `rundata/flow/` 时不再报错，也不自动新建 `rundata/flow_1`。要按旧行为新建独立目录，显式加 `--new-out`（有 `-o` 时把 `-o` 的值当作基名）。
- 复用目录前会读取并严格校验已有 `manifest.json`：版本必须为 1，不能有重复 item id；无效时退出码 2，且不启动修图。若目录没有 manifest，则按新 manifest 生成。
- 新 item id 从已有数字 id 和 `thumbs` 数字前缀的最大值 +1 开始。请配套更新同目录的 `photo-retouch`。它会避开磁盘已有文件和清单中全部历史 `target`、`recipe` 路径，即使旧成片和配方都已移走，新文件也会继续加 `_1`、`_2` 等后缀。报告重名时另取编号，`manifest.json` 用临时文件原子替换。
- 默认在历史中查找指纹相同、`status` 为 `ok` 且 `target`、`before_thumb`、`after_thumb` 三个文件都存在的条目。匹配的组不再修图，也不写入本次报告或追加清单项。仅有失败记录或结果缺失的组会重试。历史失败不会影响本次退出码。
- 指纹包括组内所有 RAW 和 JPEG，以及 `--raw`、`--develop-recipe`、`--alpha`（区分自动和手动）、`--beauty`、`--eyes`、`--background` 和 `--model`。输入、配方和模型文件按规范化绝对路径、大小和修改时间识别。新增同组文件也会触发重跑。如果修改内容后保留了文件大小和修改时间，请用 `--force`。
- 旧版 version 1 清单没有指纹时仍可读取，追加时保留旧项、id 和清单中的扩展字段。缺少指纹的条目不能用于跳过，首次重跑会追加带指纹的新项。`--force` 也保留历史并追加新项。
- 同一个 run 目录同一时刻只允许一个 `photo-flow`：目录内有操作系统文件锁 `.photo-flow.lock`，第二个进程会退出码 2。进程退出或崩溃时锁自动释放，锁文件本身会保留；不要手工删除它来绕过并发保护。

### before 与 raw_stats

- before 依据报告中的 `source` 和 `pixel_source` 生成。选中 JPEG 时直接缩略该 JPEG。选中 RAW 时，Retouch 从已校正方向、尚未应用修图效果的底图生成缩略图。默认用内嵌预览，`--raw` 用真实显影图。缺少 RAW 统计不影响预览。
- Flow 在 run 内独占创建随机临时目录接收 RAW before，只清理本次创建的目录。旧报告没有暂存图时，只有真实显影模式会调用 `photo-develop` 按同一配方补图。内嵌预览缺失时会告警，建议配套更新 Retouch。
- 已有完整的 v1 条目仍按指纹复用。若旧版生成的 before 与成片来源不同，可用 `--force` 追加修正后的结果。
- after 一律从最终 retouched JPEG 生成。
- 缩略图最长边 480，保持宽高比，不放大小图。
- 对待处理组中的每个 RAW 调用一次 `photo-develop --stats`（有 `--develop-recipe` 时透传）。`raw_stats` 保存返回的 JSON 对象；失败时 `null`，不会让整批崩溃。
- 同组有多个 RAW 时，`raw_stats` 保存排序后首个 RAW 的统计对象。

### 审阅

`photo-flow` 只生成 run 目录与 `manifest.json`，不生成静态审阅页。before/after 缩略图、全尺寸结果和配方由 [`photo-review`](../photo-review/README.md) 原生 GUI 读取；阶段 2 之后直接运行 `./review.sh` 进入人工筛选。

## 退出码

| 退出码 | 含义 |
|---:|---|
| `0` | 所有组成功 |
| `1` | 至少一个组失败；manifest 仍写出，其余成功组保留 |
| `2` | 参数错误、输入不存在/无图片、已有 manifest 无效/版本不支持、`photo-retouch` 全局失败或报告无法解析 |

## 文件

- `src/main.rs` — CLI 入口与退出码
- `src/lib.rs` — 分组、子进程编排、缩略图与 manifest 生成
- `LICENSE` — 本 crate 的 MIT 许可

## 许可

代码以 MIT 发布，见 `LICENSE`。`photo-flow` 自身不内嵌模型或 rawler；它调用的 `photo-retouch` / `photo-develop` 分别受 NIMA、`det_10g` 和 rawler LGPL-2.1-only 约束，详见工作区根目录的 `THIRD_PARTY_NOTICES.md`。

## 库入口与 phototool

库入口 `Args` 和 `run(args) -> anyhow::Result<u8>` 从 crate 根导出，由 `main.rs` 调用。`Args::force` 默认为 `false`。

`phototool` 的 photo-flow 标签页启动独立 worker；worker 仍从自身可执行文件所在目录查找同级 `photo-retouch`/`photo-develop`。在源码构建的 `target/debug` 或 `target/release`、以及预编译包的 `bin/` 中都可找到同批构建的工具。
