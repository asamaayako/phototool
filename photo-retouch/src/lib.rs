//! 确定性的 NIMA 引导自动修图核心。
//!
//! 本 crate 不包含模型权重，也不直接依赖 ONNX Runtime；NIMA 推理由
//! `photo-rate` 的共享库提供。这里实现方向无关的图像统计、四档强度候选、
//! 平分选择规则，以及最终的 JPEG 编码。人脸白平衡与基础美颜位于 `beauty` 模块。

pub mod beauty;
pub mod recipe;

pub use beauty::{
    apply_portrait_effects, apply_white_balance, beautify, darken_background, enhance_eyes,
    face_white_balance_gains,
};
pub use recipe::{RECIPE_VERSION, RetouchRecipe};

use photo_develop::publication::{ReadyFile, StagedFile};
use photo_develop::stop;
use std::collections::HashSet;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use image::codecs::jpeg::JpegEncoder;
use image::imageops::{self, FilterType};
use image::{ExtendedColorType, ImageEncoder, Rgb, RgbImage};

/// 修图候选的固定强度，顺序也是平分时的优先顺序。
pub const ALPHAS: [f32; 4] = [0.0, 0.5, 0.75, 1.0];
/// 代理图最长边；只缩小，不放大。
pub const PROXY_MAX_EDGE: u32 = 512;
/// 输出 JPEG 质量。
pub const JPEG_QUALITY: u8 = 95;

const LUMA_WEIGHTS: [f32; 3] = [0.2126, 0.7152, 0.0722];
const CLIP_FRACTION: f32 = 0.004;
const TARGET_MEDIAN_LUMA: f64 = 0.46;
const GAMMA_MIN: f64 = 0.85;
const GAMMA_MAX: f64 = 1.30;
const SATURATION: f32 = 1.20;
const CONTRAST_STRENGTH: f32 = 0.80;
const UNSHARP_RADIUS: f32 = 1.5;
const UNSHARP_PERCENT: f32 = 70.0;
const UNSHARP_THRESHOLD: i32 = 3;

/// 由代理图统计得到、同时应用到代理图和全尺寸图的一组共享参数。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RetouchParams {
    pub black_point: f32,
    pub white_point: f32,
    pub luma_scale: f32,
    pub gamma: f32,
    pub contrast_pivot: f32,
    pub saturation: f32,
    pub unsharp_radius: f32,
    pub unsharp_percent: f32,
    pub unsharp_threshold: i32,
}

/// 一个待评分候选。
#[derive(Debug, Clone)]
pub struct Candidate {
    pub alpha: f32,
    pub image: RgbImage,
}

/// 候选评分结果；`index` 指向分数最高、且强度最小的候选。
#[derive(Debug, Clone)]
pub struct Selection {
    pub index: usize,
    pub scores: Vec<f32>,
}

impl Selection {
    pub fn selected_score(&self) -> f32 {
        self.scores[self.index]
    }
}

/// 可注入的评分器，便于在不加载 NIMA 模型的情况下测试选择逻辑。
pub trait Scorer {
    fn score(&mut self, image: &RgbImage) -> Result<f32>;
}

/// 只缩小不放大，把最长边限制为 `max_edge`。
pub fn proxy_image(image: &RgbImage, max_edge: u32) -> RgbImage {
    let (width, height) = image.dimensions();
    let longest = width.max(height);
    if longest <= max_edge {
        return image.clone();
    }
    let scale = max_edge as f64 / longest as f64;
    let new_width = ((width as f64 * scale).round() as u32).max(1);
    let new_height = ((height as f64 * scale).round() as u32).max(1);
    imageops::resize(image, new_width, new_height, FilterType::Lanczos3)
}

fn quantile(sorted: &[f32], q: f32) -> f32 {
    debug_assert!(!sorted.is_empty());
    let pos = q.clamp(0.0, 1.0) * (sorted.len() - 1) as f32;
    let lower = pos.floor() as usize;
    let upper = pos.ceil() as usize;
    if lower == upper {
        return sorted[lower];
    }
    let fraction = pos - lower as f32;
    sorted[lower] * (1.0 - fraction) + sorted[upper] * fraction
}

/// 按 baseline 的口径从代理图计算共享修图参数。
pub fn derive_params(proxy: &RgbImage) -> Result<RetouchParams> {
    if proxy.width() == 0 || proxy.height() == 0 {
        bail!("空图像");
    }

    let mut luma = Vec::with_capacity((proxy.width() * proxy.height()) as usize);
    for pixel in proxy.pixels() {
        luma.push(
            LUMA_WEIGHTS[0] * pixel[0] as f32 / 255.0
                + LUMA_WEIGHTS[1] * pixel[1] as f32 / 255.0
                + LUMA_WEIGHTS[2] * pixel[2] as f32 / 255.0,
        );
    }
    luma.sort_unstable_by(f32::total_cmp);

    let black_point = quantile(&luma, CLIP_FRACTION);
    let white_point = quantile(&luma, 1.0 - CLIP_FRACTION);
    let median = quantile(&luma, 0.5);
    let luma_scale = 1.0 / (white_point - black_point).max(1e-4);
    let median_for_log = (median as f64).max(1e-4);
    let gamma = (TARGET_MEDIAN_LUMA.ln() / median_for_log.ln()).clamp(GAMMA_MIN, GAMMA_MAX);
    let median_stretched = ((median - black_point) * luma_scale).clamp(0.0, 1.0);
    let contrast_pivot = (median_stretched as f64).powf(gamma) as f32;

    Ok(RetouchParams {
        black_point,
        white_point,
        luma_scale,
        gamma: gamma as f32,
        contrast_pivot,
        saturation: SATURATION,
        unsharp_radius: UNSHARP_RADIUS,
        unsharp_percent: UNSHARP_PERCENT,
        unsharp_threshold: UNSHARP_THRESHOLD,
    })
}

fn gamma_lut(gamma: f32, pivot: f32) -> [u8; 256] {
    let mut lut = [0u8; 256];
    for (index, value) in lut.iter_mut().enumerate() {
        let gamma_value = (index as f64 / 255.0).powf(gamma as f64);
        let filtered = s_curve(gamma_value as f32, CONTRAST_STRENGTH, pivot);
        *value = (filtered * 255.0).round() as u8;
    }
    lut
}

/// 以 `pivot` 为中心的对比度 S 曲线：`pivot` 本身不动，
/// 低于它压暗、高于它提亮，并保持两端在 0 和 1。
fn s_curve(value: f32, strength: f32, pivot: f32) -> f32 {
    let value = value.clamp(0.0, 1.0);
    let pivot = pivot.clamp(0.0, 1.0);
    (value + 2.0 * strength * value * (1.0 - value) * (value - pivot)).clamp(0.0, 1.0)
}

/// 应用共享参数：线性亮度拉伸、gamma + S 曲线、饱和度、unsharp mask。
pub fn apply_auto(source: &RgbImage, params: &RetouchParams) -> RgbImage {
    let (width, height) = source.dimensions();

    let stretch = |value: u8| {
        (((value as f32 / 255.0 - params.black_point) * params.luma_scale).clamp(0.0, 1.0) * 255.0)
            .round() as u8
    };
    let mut stretched = RgbImage::new(width, height);
    for (dst, src) in stretched.pixels_mut().zip(source.pixels()) {
        *dst = Rgb([stretch(src[0]), stretch(src[1]), stretch(src[2])]);
    }

    let lut = gamma_lut(params.gamma, params.contrast_pivot);
    let gamma = RgbImage::from_fn(width, height, |x, y| {
        let pixel = stretched.get_pixel(x, y);
        Rgb([
            lut[pixel[0] as usize],
            lut[pixel[1] as usize],
            lut[pixel[2] as usize],
        ])
    });

    // Pillow 的 ImageEnhance.Color 使用 Rec.601 灰度图作为退化图。
    let saturated = RgbImage::from_fn(width, height, |x, y| {
        let pixel = gamma.get_pixel(x, y);
        let r = u32::from(pixel[0]);
        let g = u32::from(pixel[1]);
        let b = u32::from(pixel[2]);
        let gray = ((299 * r + 587 * g + 114 * b + 500) / 1000) as f32;
        let saturate = |value: u8| {
            (gray + params.saturation * (value as f32 - gray))
                .round()
                .clamp(0.0, 255.0) as u8
        };
        Rgb([saturate(pixel[0]), saturate(pixel[1]), saturate(pixel[2])])
    });

    let longest = width.max(height) as f32;
    let radius =
        (params.unsharp_radius * longest / PROXY_MAX_EDGE as f32).max(params.unsharp_radius);
    let blurred = if radius > 4.0 {
        imageops::fast_blur(&saturated, radius)
    } else {
        imageops::blur(&saturated, radius)
    };
    let amount = params.unsharp_percent / 100.0;
    RgbImage::from_fn(width, height, |x, y| {
        let source = saturated.get_pixel(x, y);
        let blur = blurred.get_pixel(x, y);
        let sharpen = |value: u8, blurred: u8| {
            let diff = value as i32 - blurred as i32;
            if diff.abs() > params.unsharp_threshold {
                (value as f32 + amount * diff as f32)
                    .round()
                    .clamp(0.0, 255.0) as u8
            } else {
                value
            }
        };
        Rgb([
            sharpen(source[0], blur[0]),
            sharpen(source[1], blur[1]),
            sharpen(source[2], blur[2]),
        ])
    })
}

/// 按 alpha 把原图与自动修图结果混合。alpha=0 恒等返回原图像素。
pub fn blend(original: &RgbImage, auto: &RgbImage, alpha: f32) -> RgbImage {
    assert_eq!(
        original.dimensions(),
        auto.dimensions(),
        "混合图像尺寸必须一致"
    );
    if alpha <= 0.0 {
        return original.clone();
    }
    if alpha >= 1.0 {
        return auto.clone();
    }
    RgbImage::from_fn(original.width(), original.height(), |x, y| {
        let before = original.get_pixel(x, y);
        let after = auto.get_pixel(x, y);
        let mix = |a: u8, b: u8| {
            (a as f32 * (1.0 - alpha) + b as f32 * alpha)
                .round()
                .clamp(0.0, 255.0) as u8
        };
        Rgb([
            mix(before[0], after[0]),
            mix(before[1], after[1]),
            mix(before[2], after[2]),
        ])
    })
}

/// 生成固定的四个候选，按 alpha 升序排列。
pub fn make_candidates(original: &RgbImage, auto: &RgbImage) -> [Candidate; 4] {
    ALPHAS.map(|alpha| Candidate {
        alpha,
        image: blend(original, auto, alpha),
    })
}

/// 对所有候选评分；最高分胜出，平分时更小 alpha 胜出。
pub fn select_best<S: Scorer>(candidates: &[Candidate], scorer: &mut S) -> Result<Selection> {
    if candidates.is_empty() {
        bail!("没有修图候选");
    }

    let mut scores = Vec::with_capacity(candidates.len());
    let mut best = 0usize;
    let mut best_score = f32::NEG_INFINITY;
    for (index, candidate) in candidates.iter().enumerate() {
        let score = scorer.score(&candidate.image)?;
        if !score.is_finite() {
            bail!("候选 {} 的评分不是有限值", index);
        }
        scores.push(score);
        let wins =
            score > best_score || (score == best_score && candidate.alpha < candidates[best].alpha);
        if wins {
            best = index;
            best_score = score;
        }
    }
    Ok(Selection {
        index: best,
        scores,
    })
}

fn target_base(source: &Path) -> String {
    let stem = source.file_stem().unwrap_or_default().to_string_lossy();
    if stem.is_empty() {
        "image_retouched".to_string()
    } else {
        format!("{stem}_retouched")
    }
}

fn target_candidate(output_dir: &Path, base: &str, index: u64) -> PathBuf {
    let name = if index == 0 {
        format!("{base}.jpg")
    } else {
        format!("{base}_{index}.jpg")
    };
    output_dir.join(name)
}

/// 生成 `<stem>_retouched.jpg`，重名时追加 `_1`、`_2`，绝不覆盖。
pub fn unique_target(output_dir: &Path, source: &Path, reserved: &mut HashSet<PathBuf>) -> PathBuf {
    let base = target_base(source);
    for index in 0u64.. {
        let candidate = target_candidate(output_dir, &base, index);
        if candidate.symlink_metadata().is_err() && !reserved.contains(&candidate) {
            return candidate;
        }
    }
    unreachable!("文件后缀编号不会耗尽")
}

// 在通常不区分大小写的系统上，旧文件移走后仍须避开仅大小写不同的名字。
fn reservation_key(path: &Path) -> PathBuf {
    if cfg!(any(target_os = "macos", windows)) {
        PathBuf::from(path.to_string_lossy().to_lowercase())
    } else {
        path.to_owned()
    }
}

/// 为 JPEG 与同名 `.json` 配方一起预留路径；任一文件已存在都跳到下一编号。
///
/// 返回 `(jpeg_path, recipe_path)`。调用方应把两者都加入 `reserved`。
pub fn unique_target_with_recipe(
    output_dir: &Path,
    source: &Path,
    reserved: &HashSet<PathBuf>,
) -> (PathBuf, PathBuf) {
    let base = target_base(source);
    let occupied = |path: &Path| {
        path.symlink_metadata().is_ok()
            || reserved.contains(path)
            || (cfg!(any(target_os = "macos", windows))
                && reserved.contains(&reservation_key(path)))
    };
    for index in 0u64.. {
        let target = target_candidate(output_dir, &base, index);
        let recipe = target.with_extension("json");
        if !occupied(&target) && !occupied(&recipe) {
            return (target, recipe);
        }
    }
    unreachable!("文件后缀编号不会耗尽")
}

fn stage_jpeg(path: &Path, image: &RgbImage) -> Result<ReadyFile> {
    let mut staging = StagedFile::create(path)
        .with_context(|| format!("暂存输出文件失败：{}", path.display()))?;
    {
        let mut writer = BufWriter::new(staging.file());
        JpegEncoder::new_with_quality(&mut writer, JPEG_QUALITY)
            .write_image(
                image.as_raw(),
                image.width(),
                image.height(),
                ExtendedColorType::Rgb8,
            )
            .with_context(|| format!("编码 JPEG 失败：{}", path.display()))?;
        writer.flush().context("刷新 JPEG 失败")?;
    }
    Ok(staging.finish()?)
}

/// 以 quality=95 编码，完成后独占发布。
pub fn write_jpeg(path: &Path, image: &RgbImage) -> Result<()> {
    let jpeg = stage_jpeg(path, image)?;
    stop::checkpoint()?;
    jpeg.publish(path)
        .with_context(|| format!("发布 JPEG 失败：{}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn alpha_zero_is_identity_and_other_alphas_blend() {
        let original = RgbImage::from_pixel(2, 1, Rgb([0, 100, 200]));
        let auto = RgbImage::from_pixel(2, 1, Rgb([100, 200, 50]));

        let identity = blend(&original, &auto, 0.0);
        assert_eq!(identity.get_pixel(0, 0), &Rgb([0, 100, 200]));
        let half = blend(&original, &auto, 0.5);
        assert_eq!(half.get_pixel(0, 0), &Rgb([50, 150, 125]));
        let full = blend(&original, &auto, 1.0);
        assert_eq!(full.get_pixel(0, 0), &Rgb([100, 200, 50]));

        let candidates = make_candidates(&original, &auto);
        assert_eq!(ALPHAS, [0.0, 0.5, 0.75, 1.0]);
        assert_eq!(candidates[0].image, original);
        assert_eq!(candidates[3].image, auto);
    }

    struct FakeScorer {
        scores: Vec<f32>,
        calls: usize,
    }

    impl Scorer for FakeScorer {
        fn score(&mut self, _image: &RgbImage) -> Result<f32> {
            let score = self.scores[self.calls];
            self.calls += 1;
            Ok(score)
        }
    }

    fn candidates_with_colors() -> [Candidate; 4] {
        ALPHAS.map(|alpha| Candidate {
            alpha,
            image: RgbImage::from_pixel(1, 1, Rgb([10, 20, 30])),
        })
    }

    #[test]
    fn selection_prefers_highest_score_then_smaller_alpha() {
        let candidates = candidates_with_colors();
        let mut scorer = FakeScorer {
            scores: vec![3.0, 7.0, 7.0, 6.0],
            calls: 0,
        };
        let selection = select_best(&candidates, &mut scorer).unwrap();
        assert_eq!(selection.index, 1);
        assert_eq!(selection.selected_score(), 7.0);
        assert_eq!(selection.scores, vec![3.0, 7.0, 7.0, 6.0]);
        assert_eq!(scorer.calls, 4);

        let mut tied_scorer = FakeScorer {
            scores: vec![5.0; 4],
            calls: 0,
        };
        assert_eq!(select_best(&candidates, &mut tied_scorer).unwrap().index, 0);
    }

    #[test]
    fn target_names_are_unique_and_never_overwrite() {
        let suffix = format!(
            "{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let dir = std::env::temp_dir().join(format!("photo-retouch-target-{suffix}"));
        fs::create_dir_all(&dir).unwrap();
        let source = Path::new("/photos/DSC00298.JPG");
        let mut reserved = HashSet::new();

        let first = unique_target(&dir, source, &mut reserved);
        assert_eq!(first, dir.join("DSC00298_retouched.jpg"));
        fs::write(&first, b"existing").unwrap();

        let second = unique_target(&dir, source, &mut reserved);
        assert_eq!(second, dir.join("DSC00298_retouched_1.jpg"));
        reserved.insert(second.clone());
        let third = unique_target(&dir, source, &mut reserved);
        assert_eq!(third, dir.join("DSC00298_retouched_2.jpg"));
        assert_eq!(fs::read(&first).unwrap(), b"existing");

        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn contrast_curve_keeps_pivot_and_expands_both_sides() {
        let pivot = 0.25;
        assert!((s_curve(pivot, CONTRAST_STRENGTH, pivot) - pivot).abs() < 1e-6);
        assert!(s_curve(pivot + 0.01, CONTRAST_STRENGTH, pivot) > pivot + 0.01);
        assert!(s_curve(pivot - 0.01, CONTRAST_STRENGTH, pivot) < pivot - 0.01);
        for value in [0.0, 0.02, 0.5, 0.75, 0.98, 1.0] {
            let mapped = s_curve(value, CONTRAST_STRENGTH, pivot);
            assert!((0.0..=1.0).contains(&mapped));
        }
    }

    #[test]
    fn auto_transform_handles_tiny_images() {
        for (width, height) in [(1, 1), (2, 1), (3, 5)] {
            let source = RgbImage::from_fn(width, height, |x, y| {
                Rgb([
                    (x as u8).saturating_mul(40),
                    (y as u8).saturating_mul(40),
                    128,
                ])
            });
            let params = derive_params(&source).unwrap();
            let auto = apply_auto(&source, &params);
            assert_eq!(auto.dimensions(), (width, height));
        }
    }

    #[test]
    fn proxy_only_downscales() {
        let small = RgbImage::new(64, 32);
        assert_eq!(proxy_image(&small, PROXY_MAX_EDGE).dimensions(), (64, 32));
        let large = RgbImage::new(1024, 512);
        assert_eq!(proxy_image(&large, PROXY_MAX_EDGE).dimensions(), (512, 256));
    }
}

mod cli;

pub use cli::{Args, run};
