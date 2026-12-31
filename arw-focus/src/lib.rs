//! arw-focus 的共享库：Sony ARW / Canon CR2 / CR3 元数据与内嵌预览解析。
//!
//! 命令行筛选逻辑在 `cli.rs`，`main.rs` 只是薄入口；其他工具可以复用
//! 同一套 RAW 解析，不依赖具体品牌模块。

mod canon;
pub mod detect;
pub mod raw;
mod sony;
pub mod tiff;

use image::DynamicImage;

pub use raw::{FocusArea, PreviewRef, RawMeta, parse_raw};

/// 按 EXIF Orientation 把解码后的图摆正。
pub fn apply_orientation(img: DynamicImage, orientation: u16) -> DynamicImage {
    match orientation {
        2 => img.fliph(),
        3 => img.rotate180(),
        4 => img.flipv(),
        5 => img.rotate90().fliph(),
        6 => img.rotate90(),
        7 => img.rotate90().flipv(),
        8 => img.rotate270(),
        _ => img,
    }
}

mod cli;

pub use cli::{Args, run};
