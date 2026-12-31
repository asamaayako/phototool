//! 从最终显影 sRGB 图像计算的确定性选片/质检指标。
//!
//! 这些指标都是相对参考的启发式量，不是 ISO 标准，也不应直接当作绝对
//! 质量阈值。它们只描述当前这张已显影、已摆正的图。

use std::path::Path;

use serde::Serialize;

use crate::develop::DevelopedImage;

const LUMA_WEIGHTS: [f64; 3] = [0.2126, 0.7152, 0.0722];
const CLIP_HIGH: f32 = 0.995;
const CLIP_LOW: f32 = 0.005;
const NOISE_SAMPLE_LIMIT: usize = 262_144;

/// `--stats` 输出的单行 JSON 对象。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ImageStats {
    pub path: String,
    pub width: u32,
    pub height: u32,
    /// Rec.709 luma 均值，范围 0..1。
    pub mean_luma: f64,
    /// 任一 RGB 通道 >= 0.995 的像素百分比，范围 0..100。
    pub high_clip_pct: f64,
    /// 任一 RGB 通道 <= 0.005 的像素百分比，范围 0..100。
    pub low_clip_pct: f64,
    /// luma 的平均绝对 Laplacian（仅内部像素），范围通常 0..1。
    pub sharpness: f64,
    /// 高通残差（luma 减四邻域均值）的 MAD 稳健 sigma 估计。
    pub noise: f64,
}

fn round6(value: f64) -> f64 {
    if value.is_finite() {
        (value * 1_000_000.0).round() / 1_000_000.0
    } else {
        0.0
    }
}

fn luma(pixel: &[f32; 3]) -> f64 {
    LUMA_WEIGHTS[0] * f64::from(pixel[0].clamp(0.0, 1.0))
        + LUMA_WEIGHTS[1] * f64::from(pixel[1].clamp(0.0, 1.0))
        + LUMA_WEIGHTS[2] * f64::from(pixel[2].clamp(0.0, 1.0))
}

fn median_sorted(values: &[f32]) -> f32 {
    debug_assert!(!values.is_empty());
    let middle = values.len() / 2;
    if values.len() % 2 == 1 {
        values[middle]
    } else {
        (values[middle - 1] + values[middle]) * 0.5
    }
}

/// 计算最终摆正后的显示端 sRGB 指标。调用方保证像素已应用配方和方向。
pub fn measure_image(path: &Path, image: &DevelopedImage) -> ImageStats {
    let width = image.width as usize;
    let height = image.height as usize;
    let count = width.saturating_mul(height).max(1);
    let mut luma_plane = Vec::with_capacity(width.saturating_mul(height));
    let mut luma_sum = 0.0f64;
    let mut high = 0usize;
    let mut low = 0usize;

    for pixel in &image.pixels {
        let y = luma(pixel);
        luma_sum += y;
        luma_plane.push(y as f32);
        if pixel[0] >= CLIP_HIGH || pixel[1] >= CLIP_HIGH || pixel[2] >= CLIP_HIGH {
            high += 1;
        }
        if pixel[0] <= CLIP_LOW || pixel[1] <= CLIP_LOW || pixel[2] <= CLIP_LOW {
            low += 1;
        }
    }

    let mut laplacian_sum = 0.0f64;
    if width >= 3 && height >= 3 && luma_plane.len() == width * height {
        for y in 1..height - 1 {
            let row = y * width;
            for x in 1..width - 1 {
                let index = row + x;
                let center = f64::from(luma_plane[index]);
                let laplacian = 4.0 * center
                    - f64::from(luma_plane[index - 1])
                    - f64::from(luma_plane[index + 1])
                    - f64::from(luma_plane[index - width])
                    - f64::from(luma_plane[index + width]);
                laplacian_sum += laplacian.abs();
            }
        }
    }
    let sharpness_count = width
        .saturating_sub(2)
        .saturating_mul(height.saturating_sub(2));

    // 噪声用固定网格采样，保证大图排序开销有上限；采样步长只由尺寸决定。
    let interior = width
        .saturating_sub(2)
        .saturating_mul(height.saturating_sub(2));
    let stride = if interior > NOISE_SAMPLE_LIMIT {
        ((interior as f64 / NOISE_SAMPLE_LIMIT as f64).sqrt().ceil() as usize).max(1)
    } else {
        1
    };
    let mut residuals = Vec::with_capacity(interior.min(NOISE_SAMPLE_LIMIT) + 1);
    if width >= 3 && height >= 3 && luma_plane.len() == width * height {
        let mut y = 1;
        while y < height - 1 {
            let row = y * width;
            let mut x = 1;
            while x < width - 1 {
                let index = row + x;
                let neighborhood = (f64::from(luma_plane[index - 1])
                    + f64::from(luma_plane[index + 1])
                    + f64::from(luma_plane[index - width])
                    + f64::from(luma_plane[index + width]))
                    * 0.25;
                residuals.push(luma_plane[index] - neighborhood as f32);
                x += stride;
            }
            y += stride;
        }
    }
    let noise = if residuals.is_empty() {
        0.0
    } else {
        residuals.sort_unstable_by(f32::total_cmp);
        let median = median_sorted(&residuals);
        let mut deviations: Vec<f32> = residuals
            .iter()
            .map(|value| (*value - median).abs())
            .collect();
        deviations.sort_unstable_by(f32::total_cmp);
        f64::from(median_sorted(&deviations)) * 1.4826
    };

    ImageStats {
        path: path.display().to_string(),
        width: image.width,
        height: image.height,
        mean_luma: round6(luma_sum / count as f64),
        high_clip_pct: round6(high as f64 * 100.0 / count as f64),
        low_clip_pct: round6(low as f64 * 100.0 / count as f64),
        sharpness: round6(if sharpness_count > 0 {
            laplacian_sum / sharpness_count as f64
        } else {
            0.0
        }),
        noise: round6(noise),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(width: u32, height: u32, pixel: [f32; 3]) -> DevelopedImage {
        DevelopedImage {
            width,
            height,
            pixels: vec![pixel; (width * height) as usize],
        }
    }

    #[test]
    fn solid_black_and_white_have_stable_clipping_stats() {
        let black = measure_image(Path::new("black.ARW"), &image(4, 3, [0.0; 3]));
        assert_eq!(black.path, "black.ARW");
        assert_eq!((black.width, black.height), (4, 3));
        assert_eq!(black.mean_luma, 0.0);
        assert_eq!(black.high_clip_pct, 0.0);
        assert_eq!(black.low_clip_pct, 100.0);
        assert_eq!(black.sharpness, 0.0);
        assert_eq!(black.noise, 0.0);

        let white = measure_image(Path::new("white.ARW"), &image(4, 3, [1.0; 3]));
        assert_eq!(white.mean_luma, 1.0);
        assert_eq!(white.high_clip_pct, 100.0);
        assert_eq!(white.low_clip_pct, 0.0);
    }

    #[test]
    fn edge_has_sharpness_and_noise_is_finite_and_deterministic() {
        let mut developed = DevelopedImage {
            width: 9,
            height: 7,
            pixels: vec![[0.1, 0.1, 0.1]; 9 * 7],
        };
        for y in 0..7 {
            for x in 4..9 {
                developed.pixels[y * 9 + x] = [0.9, 0.9, 0.9];
            }
        }
        let first = measure_image(Path::new("edge.ARW"), &developed);
        let second = measure_image(Path::new("edge.ARW"), &developed);
        assert_eq!(first, second);
        assert!(first.sharpness > 0.0);
        assert!(first.noise >= 0.0);
        for value in [
            first.mean_luma,
            first.high_clip_pct,
            first.low_clip_pct,
            first.sharpness,
            first.noise,
        ] {
            assert!(value.is_finite(), "{value}");
        }

        let json = serde_json::to_string(&first).unwrap();
        let value: serde_json::Value = serde_json::from_str(&json).unwrap();
        for key in [
            "path",
            "width",
            "height",
            "mean_luma",
            "high_clip_pct",
            "low_clip_pct",
            "sharpness",
            "noise",
        ] {
            assert!(value.get(key).is_some(), "缺少字段 {key}");
        }
    }

    #[test]
    fn tiny_images_do_not_underflow_or_emit_nan() {
        for (width, height) in [(1, 1), (2, 1), (1, 2), (2, 2)] {
            let stats = measure_image(Path::new("tiny.ARW"), &image(width, height, [0.5; 3]));
            assert!(stats.mean_luma.is_finite());
            assert!(stats.sharpness >= 0.0);
            assert!(stats.noise >= 0.0);
            let json = serde_json::to_string(&stats).unwrap();
            assert!(!json.contains("NaN") && !json.contains("Infinity"));
        }
    }
}
