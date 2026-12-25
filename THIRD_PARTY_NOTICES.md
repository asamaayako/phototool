# 第三方组件与来源声明

本项目代码以 MIT 协议发布（见根目录及各 crate 下的 `LICENSE`）。以下组件有各自独立的许可，MIT 不覆盖它们。

## det_10g.onnx（arw-focus 内嵌模型）

- 文件：`arw-focus/models/det_10g.onnx`
- 来源：InsightFace `buffalo_l` 模型包中的 SCRFD-10G 人脸检测模型
  <https://github.com/deepinsight/insightface>
- 许可：InsightFace 的推理代码为 MIT；公开预训练权重（`buffalo_l`、`cheetah_*` 等）**仅限非商业学术研究使用**，商业产品或生产环境使用需单独取得商业授权。官方授权说明：<https://www.insightface.ai/zh#pricing>
- 影响：`arw-focus` 的源码可按 MIT 分发，但该二进制内嵌了此模型，**分发二进制同样受模型许可约束**；该模型不得用于商业产品或生产环境。若需商用，需要向 InsightFace 取得模型授权，或替换成许可允许商用的模型。本项目不授予任何超出上游模型许可的使用权。

## 方案参考

- [R4ksh4/AnicropStudio](https://github.com/R4ksh4/AnicropStudio)（Apache-2.0）
  `arw-focus` 的筛选方案参考了该项目「AF 对焦点元数据 + 人脸/眼部关键点」的思路，未复制其源代码。
