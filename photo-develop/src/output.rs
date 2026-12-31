//! 输出命名、JPEG 编码与防覆盖写入。

use crate::publication::StagedFile;
use crate::stop;
use std::collections::HashSet;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use image::codecs::jpeg::JpegEncoder;
use image::{ExtendedColorType, ImageEncoder};

use crate::develop::DevelopedImage;

/// 为一个输入预留 `<stem>_developed.jpg`，冲突时依次尝试 `_1`、`_2`。
///
/// `reserved` 记录本次进程已经计划使用的路径，因此多输入同 stem 也能各自落盘。
pub fn unique_output_path(
    output_dir: &Path,
    source: &Path,
    reserved: &mut HashSet<PathBuf>,
) -> PathBuf {
    let stem = source
        .file_stem()
        .filter(|stem| !stem.is_empty())
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_else(|| "image".to_string());
    let base = format!("{stem}_developed");

    for index in 0u64.. {
        let name = if index == 0 {
            format!("{base}.jpg")
        } else {
            format!("{base}_{index}.jpg")
        };
        let candidate = output_dir.join(name);
        if candidate.symlink_metadata().is_err() && !reserved.contains(&candidate) {
            reserved.insert(candidate.clone());
            return candidate;
        }
    }
    unreachable!("输出序号不会耗尽")
}

/// 把完整分辨率的 sRGB 显影结果编码为 8-bit RGB JPEG。
pub fn encode_jpeg(image: &DevelopedImage, quality: u8) -> Result<Vec<u8>> {
    validate_quality(quality)?;
    let rgb = image.to_rgb8();
    let mut bytes = Vec::new();
    let encoder = JpegEncoder::new_with_quality(&mut bytes, quality);
    encoder
        .write_image(&rgb, image.width, image.height, ExtendedColorType::Rgb8)
        .context("编码 JPEG 失败")?;
    Ok(bytes)
}

/// 编码 JPEG 的别名，便于调用方把它当作渲染入口。
pub fn render_jpeg(image: &DevelopedImage, quality: u8) -> Result<Vec<u8>> {
    encode_jpeg(image, quality)
}

fn validate_quality(quality: u8) -> Result<()> {
    if !(1..=100).contains(&quality) {
        bail!("JPEG quality 必须在 1..=100，实际为 {quality}");
    }
    Ok(())
}

/// 在同目录中编码、刷新，再独占发布。调用方负责事先创建父目录。
pub fn write_jpeg(path: &Path, image: &DevelopedImage, quality: u8) -> Result<()> {
    validate_quality(quality)?;
    stop::checkpoint()?;
    let mut staging = StagedFile::create(path)
        .with_context(|| format!("暂存输出文件失败：{}", path.display()))?;
    {
        let mut writer = BufWriter::new(staging.file());
        let rgb = image.to_rgb8();
        JpegEncoder::new_with_quality(&mut writer, quality)
            .write_image(&rgb, image.width, image.height, ExtendedColorType::Rgb8)
            .with_context(|| format!("编码 JPEG 失败：{}", path.display()))?;
        writer.flush().context("刷新 JPEG 失败")?;
    }
    let ready = staging.finish()?;
    stop::checkpoint()?;
    ready
        .publish(path)
        .with_context(|| format!("发布 JPEG 失败：{}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn collision_gets_numbered_suffix_and_reserved_paths_are_not_reused() {
        let dir = tempfile::tempdir().unwrap();
        let source = Path::new("/photos/DSC0001.ARW");
        let mut reserved = HashSet::new();

        let first = unique_output_path(dir.path(), source, &mut reserved);
        assert_eq!(first, dir.path().join("DSC0001_developed.jpg"));
        fs::write(&first, b"existing").unwrap();

        let second = unique_output_path(dir.path(), source, &mut reserved);
        assert_eq!(second, dir.path().join("DSC0001_developed_1.jpg"));
        reserved.insert(second.clone());

        let third = unique_output_path(dir.path(), source, &mut reserved);
        assert_eq!(third, dir.path().join("DSC0001_developed_2.jpg"));
        assert_eq!(fs::read(&first).unwrap(), b"existing");
    }

    #[test]
    fn writes_a_complete_jpeg_and_preserves_collisions_and_bad_parent() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("a.jpg");
        let image = DevelopedImage {
            width: 24,
            height: 16,
            pixels: vec![[0.2, 0.4, 0.6]; 24 * 16],
        };
        write_jpeg(&target, &image, 95).unwrap();
        let encoded = fs::read(&target).unwrap();
        assert_eq!(encoded, encode_jpeg(&image, 95).unwrap());
        assert_eq!(image::image_dimensions(&target).unwrap(), (24, 16));
        assert!(write_jpeg(&target, &image, 10).is_err());
        assert!(write_jpeg(&target.join("bad.jpg"), &image, 95).is_err());
        assert_eq!(fs::read(target).unwrap(), encoded);
        assert_eq!(dir.path().read_dir().unwrap().count(), 1);
    }

    #[test]
    fn jpeg_has_no_exif_orientation_payload() {
        let image = DevelopedImage {
            width: 2,
            height: 1,
            pixels: vec![[0.2, 0.4, 0.6], [0.8, 0.6, 0.4]],
        };
        let bytes = encode_jpeg(&image, 95).unwrap();
        assert!(bytes.starts_with(&[0xff, 0xd8]));
        assert!(!bytes.windows(6).any(|window| window == b"Exif\0\0"));
        assert!(encode_jpeg(&image, 0).is_err());
        assert!(encode_jpeg(&image, 101).is_err());
    }
}
