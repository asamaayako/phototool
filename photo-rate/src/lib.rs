//! photo-rate 的共享库：NIMA 美学评分模型。
//!
//! 命令行评分与归档逻辑位于 `cli.rs`，`main.rs` 只是薄入口；其他工具可以通过这里复用同一个
//! 内嵌 NIMA 模型，而不必再携带一份模型权重。

pub mod model;

mod cli;

pub use cli::{Args, run, spread_score};
