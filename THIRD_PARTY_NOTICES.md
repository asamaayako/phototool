# 第三方组件与来源声明

本项目代码以 MIT 协议发布（见根目录及各 crate 下的 `LICENSE`）。以下组件有各自独立的许可，MIT 不覆盖它们。

## det_10g.onnx（arw-focus 内嵌模型，photo-retouch / phototool 复用）

- 文件：`arw-focus/models/det_10g.onnx`。`photo-retouch` 通过依赖 `arw-focus` 库使用其中的 `Detector`，仓库没有第二份模型文件；`phototool` 通过链接 `arw-focus` / `photo-retouch` 库把同一份模型带入启动器二进制。
- 来源：InsightFace `buffalo_l` 模型包中的 SCRFD-10G 人脸检测模型
  <https://github.com/deepinsight/insightface>
- 许可：InsightFace 的推理代码为 MIT；公开预训练权重（`buffalo_l`、`cheetah_*` 等）**仅限非商业学术研究使用**，商业产品或生产环境使用需单独取得商业授权。官方授权说明：<https://www.insightface.ai/zh#pricing>
- 影响：`arw-focus` 的源码可按 MIT 分发，但该二进制内嵌了此模型，**分发二进制同样受模型许可约束**；该模型不得用于商业产品或生产环境。`photo-retouch` 在 `--beauty`、`--eyes`、`--background` 任一大于 0 时同样内嵌并使用此模型（默认 `--beauty 0.5`），其二进制分发也受该模型许可约束，不能用于商业产品或生产环境。`phototool` 静态链接这些库，因此在任一 worker 路径中都带着这个模型，分发 `phototool` 二进制同样受此约束。若需商用，需要向 InsightFace 取得模型授权，或替换成许可允许商用的模型。本项目不授予任何超出上游模型许可的使用权。

## nima_mobilenet_aesthetic.onnx（photo-rate 内嵌，photo-retouch / phototool 复用）

- 文件：`photo-rate/models/nima_mobilenet_aesthetic.onnx`（12,867,270 字节；SHA-256 `c58b0c39b5b8f752b1b0ebf10e07e48406780ce3bf9d4647f8c43898748fe69c`）。`photo-retouch` 通过依赖 `photo-rate` 库使用其中的 `AestheticModel`，仓库没有第二份模型文件；`phototool` 通过链接 `photo-rate` / `photo-retouch` 库带入同一个内嵌模型。
- 来源：OpenShoot 仓库的 `core/models/nima_mobilenet_aesthetic.onnx`，对应 NIMA（Neural Image Assessment）MobileNet 模型；OpenShoot 记录的模型来源为 <https://huggingface.co/cromsc/nima-mobilenet-aesthetic>。参考仓库：<https://github.com/RicSchonfelder/OpenShoot>
- 许可：OpenShoot 的 `THIRD_PARTY.md` 将 NIMA/MobileNet 权重标注为没有明确开源许可，按非商业/学术研究用途使用。该模型不受本项目 MIT 覆盖，**不得用于商业产品或生产环境**；商用需向权利人取得模型授权，或替换成许可允许商用的模型。本项目不授予任何超出上游模型许可的使用权。
- 影响：`photo-rate` 的源码可按 MIT 分发，但该二进制内嵌了此模型，**分发二进制同样受模型许可约束**。`photo-retouch` 同样通过 `photo-rate` 库内嵌并使用此模型，其二进制分发也受该模型许可约束，不能用于商业产品或生产环境。`phototool` 的二进制也包含此模型，适用同样限制。两个工具及启动器都没有额外的模型授权。

## rawler 0.8.x（photo-develop、photo-rate、photo-retouch、arw-focus、phototool 链接的 RAW 解码库）

- 组件：`rawler`，当前 `Cargo.lock` 解析为 0.8.0，`photo-develop/Cargo.toml` 声明 `rawler = "0.8"`；`photo-rate`、`photo-retouch` 与 `arw-focus` 通过路径依赖 `photo-develop` 间接链接它。
- 来源：crates.io <https://crates.io/crates/rawler/0.8.0>；上游项目 <https://github.com/dnglab/dnglab>。
- 上游作者：Daniel Vogelbacher、Pedro Côrte-Real。
- 许可：**GNU Lesser General Public License v2.1 only（LGPL-2.1-only）**。上游 Cargo 元数据写作 `LGPL-2.1`，本项目文档按该许可的全称/SPDX 语义标注为 `LGPL-2.1-only`；**不是 MIT**。
- 用途：为 `photo-develop` 提供真实传感器 RAW 解码、去马赛克、as-shot 白平衡、相机色彩校准和 sRGB transfer 函数；`photo-rate --raw`、`photo-retouch --raw` 和 `arw-focus --raw` 复用这条显影路径。它作为 Rust 库链接进这四个二进制，不通过外部进程调用。
- 影响：`photo-develop`、`photo-rate`、`photo-retouch`、`arw-focus` 与 `phototool` 自身新代码和文档仍以 MIT 发布，但该 MIT 许可**不覆盖 rawler**。保留 rawler 的上游版权与许可声明，遵守其 LGPL-2.1-only 条款；分发这些二进制时应同时提供 rawler 许可证、上游来源和 LGPL 所要求的对应源码/获取方式。不能把 rawler 或其链接产物整体改标为 MIT。`phototool` 链接这四个工具库，因此其二进制同样包含 rawler，尽管 GUI 本身不做解码。随包提供的 `photo-develop/RAWLER_LICENSE` 是 rawler crate 自带的 LGPL-2.1 原文；该文件只适用于 rawler，不改变各 crate 自身的 MIT `LICENSE`。

## photo-flow（编排工具，不内嵌模型或 rawler）

- 组件：`photo-flow` 自身的 Rust 编排、缩略图与 manifest 生成代码。
- 许可：MIT，见 `photo-flow/LICENSE`。
- 影响：`photo-flow` 不编译进 `det_10g`、NIMA 或 rawler，也不新增模型权重；它通过子进程调用同目录的 `photo-retouch` / `photo-develop`。预编译包同时分发这些二进制，**photo-flow 的 MIT 许可不改变上述模型和 rawler 对对应二进制的约束**。

## eframe / egui 0.38.x（photo-review、phototool 原生 GUI）

- 组件：`eframe`、`egui` 及其配套的 `egui_glow`、`emath`、`ecolor`、`epaint` 等 crate。`photo-review/Cargo.toml` 与 `phototool/Cargo.toml` 均声明 `eframe = "0.38.1"`（关闭默认特性，使用 `glow`、`default_fonts`、`x11`、`wayland`）。
- 来源：crates.io 与上游 <https://github.com/emilk/egui>。
- 许可：**MIT OR Apache-2.0 双许可**，由使用者选择；不是本项目单独的 MIT 授权，也不改变各 crate 上游许可。
- 用途：`photo-review` 用它创建原生窗口、绘制界面并通过 OpenGL（glow）渲染；`phototool` 用它提供标签页表单、工作目录、任务状态与输出控制台。它们都不内嵌 webview/浏览器、不启动本地 HTTP 服务、不访问网络；构建与运行不需要 Node.js、Web 资源或许可证联网校验。
- 影响：`photo-review` 与 `phototool` 自身代码以 MIT 发布，但分发其二进制时仍应遵守 eframe/egui 所选许可的版权与许可声明要求；本项目不把 eframe/egui 重新授权为单一 MIT。

## phototool（统一启动器，链接全部工具库）

- 组件：`phototool` 自身 eframe/egui 表单、worker 派发、控制台与库入口代码；路径依赖 `arw-focus`、`cp-dedup`、`photo-develop`、`photo-rate`、`photo-retouch`、`photo-flow`、`photo-review` 七个 workspace crate。
- 许可：MIT，见 `phototool/LICENSE`；它不引入额外的第三方运行库。
- 影响：链接并不是隔离许可边界。因为 `arw-focus`、`photo-rate`、`photo-retouch` 和 `photo-develop` 被编译进同一个可执行文件，`phototool` 二进制同时包含 SCRFD、NIMA 与 rawler，必须同时满足它们各自的许可与分发要求，不能整体按 MIT 重新授权。photo-flow 的编排代码也以 MIT 链接进该二进制，但它不额外内嵌模型或 rawler。运行时实际执行哪个工具不改变二进制分发时的许可义务。

## 方案参考

- [R4ksh4/AnicropStudio](https://github.com/R4ksh4/AnicropStudio)（Apache-2.0）
  `arw-focus` 的筛选方案参考了该项目「AF 对焦点元数据 + 人脸/眼部关键点」的思路，未复制其源代码。
