## 下载

预编译包：

- `phototool-aarch64-apple-darwin.tar.gz` — macOS arm64
- `phototool-x86_64-unknown-linux-gnu.tar.gz` — Linux x86_64
- `SHA256SUMS` — 校验和

解压后二进制在 `bin/`，根目录有 `pick.sh`。

## 许可提醒

- 本项目代码（包括 `arw-focus` 源码和 `cp-dedup`）以 MIT 发布。
- `arw-focus` 二进制内嵌 InsightFace `buffalo_l` 模型包中的 `det_10g.onnx`。该公开预训练权重**仅限非商业学术研究使用**，不得用于商业产品或生产环境；商用需单独取得模型授权。
- 详见包内 `README.md` 与 `THIRD_PARTY_NOTICES.md`。
