//! 从传感器 RAW 显影到 sRGB JPEG 的共享库。
//!
//! `rawler` 负责 RAW 解码、去马赛克、as-shot 白平衡和相机色彩校准；
//! 本 crate 在其浮点输出上应用确定性的曝光、色调、降噪和锐化，最后
//! 做方向校正并编码 8-bit JPEG。具体哪些阶段是 rawler 原生、哪些是
//! 显影后近似，见 crate README。

pub mod develop;
pub mod output;
pub mod publication;
pub mod recipe;
pub mod stats;
pub mod stop;

pub use develop::{DevelopedImage, develop_file, develop_raw, develop_raw_with_orientation};
pub use output::{encode_jpeg, render_jpeg, unique_output_path, write_jpeg};
pub use recipe::DevelopRecipe;
pub use stats::{ImageStats, measure_image};

use std::path::Path;

/// CLI 会收集的 RAW 扩展名（比较时不区分大小写）。
pub const RAW_EXTENSIONS: [&str; 3] = ["arw", "cr2", "cr3"];

/// 判断路径是否具有受支持的 RAW 扩展名。
pub fn is_raw_path(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .map(|extension| {
            let extension = extension.to_ascii_lowercase();
            RAW_EXTENSIONS.contains(&extension.as_str())
        })
        .unwrap_or(false)
}

mod cli;

pub use cli::{Args, run};
