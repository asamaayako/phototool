//! cp-dedup 的共享库，支持按大小和 mtime 快速去重或在复用前分块校验内容。
//!
//! 命令行入口与参数定义在 `cli` 模块中，经这里统一公开。

mod cli;
mod photo_groups;

pub use cli::{Args, CopyOutcome, copy_dedup, copy_dedup_verified, publish_staged, run};
