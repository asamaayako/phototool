//! Flow 与 Retouch 之间的像素来源和缩略图格式。
#[path = "staged_file.rs"]
mod staged_file;
use staged_file::StagedFile;
use std::io::Write;
use std::path::Path;

use anyhow::{Context, Result};
use image::DynamicImage;
use image::codecs::jpeg::JpegEncoder;
use serde::{Deserialize, Serialize};

pub const BEFORE_DIR_ENV: &str = "PHOTO_FLOW_BEFORE_DIR";
pub const THUMB_MAX_EDGE: u32 = 480;
const THUMB_QUALITY: u8 = 85;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PixelSource {
    Jpeg,
    EmbeddedPreview,
    DevelopedRaw,
}

fn resized(image: &DynamicImage, max_edge: u32) -> DynamicImage {
    let (width, height) = (image.width(), image.height());
    let longest = width.max(height);
    if longest <= max_edge {
        return image.clone();
    }
    let scale = f64::from(max_edge) / f64::from(longest);
    let target_width = ((f64::from(width) * scale).round() as u32).max(1);
    let target_height = ((f64::from(height) * scale).round() as u32).max(1);
    image.resize_exact(
        target_width,
        target_height,
        image::imageops::FilterType::Lanczos3,
    )
}

pub fn save_thumbnail(image: &DynamicImage, dest: &Path) -> Result<()> {
    let thumb = resized(image, THUMB_MAX_EDGE).to_rgb8();
    let mut jpeg = Vec::new();
    JpegEncoder::new_with_quality(&mut jpeg, THUMB_QUALITY)
        .encode_image(&thumb)
        .with_context(|| format!("编码缩略图失败：{}", dest.display()))?;
    write_encoded(&jpeg, dest)
}

pub fn write_encoded(jpeg: &[u8], dest: &Path) -> Result<()> {
    let mut file =
        StagedFile::create(dest).with_context(|| format!("创建缩略图失败：{}", dest.display()))?;
    file.file()
        .write_all(jpeg)
        .with_context(|| format!("写入缩略图失败：{}", dest.display()))?;
    file.finish()?
        .publish(dest)
        .with_context(|| format!("发布缩略图失败：{}", dest.display()))
}
