//! RAW 解码、浮点显影、方向校正和色彩空间转换。

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;

use anyhow::{Context, Result, anyhow, bail};
use image::{DynamicImage, ImageBuffer, Rgb};
use rawler::RawImage;
use rawler::decoders::{Orientation, RawDecodeParams};
use rawler::imgop::develop::{Intermediate, ProcessingStep, RawDevelop};
use rawler::imgop::srgb::srgb_apply_gamma;
use rawler::rawsource::RawSource;
use rayon::prelude::*;

use crate::recipe::DevelopRecipe;

/// 一张已完成的显示端 sRGB 图片。
///
/// 像素是按行优先排列的 RGB，三分量的语义范围均为 `0.0..=1.0`；方向已经
/// 应用到像素上。它是后续裁剪、局部调整或格式转换的共享基础。
#[derive(Debug, Clone)]
pub struct DevelopedImage {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<[f32; 3]>,
}

impl DevelopedImage {
    /// 转为 8-bit RGB，值按四舍五入而非截断。
    pub fn to_rgb8(&self) -> Vec<u8> {
        let mut rgb = Vec::with_capacity(self.pixels.len() * 3);
        for pixel in &self.pixels {
            rgb.push(to_u8(pixel[0]));
            rgb.push(to_u8(pixel[1]));
            rgb.push(to_u8(pixel[2]));
        }
        rgb
    }

    /// 转为 16-bit RGB；当前 CLI 仍只写 8-bit JPEG。
    pub fn to_rgb16(&self) -> Vec<u16> {
        let mut rgb = Vec::with_capacity(self.pixels.len() * 3);
        for pixel in &self.pixels {
            rgb.push(to_u16(pixel[0]));
            rgb.push(to_u16(pixel[1]));
            rgb.push(to_u16(pixel[2]));
        }
        rgb
    }

    /// 返回保留浮点精度的 `image::ImageBuffer<Rgb<f32>>`。
    ///
    /// 当宽高与像素数量不一致时返回 `None`。
    pub fn to_rgb32f(&self) -> Option<ImageBuffer<Rgb<f32>, Vec<f32>>> {
        let mut data = Vec::with_capacity(self.pixels.len() * 3);
        for pixel in &self.pixels {
            data.extend_from_slice(pixel);
        }
        ImageBuffer::from_raw(self.width, self.height, data)
    }

    /// 转为 `image` crate 的动态图片；JPEG 场景是 8-bit RGB。
    pub fn to_dynamic_image(&self) -> Option<DynamicImage> {
        self.to_rgb8_image().map(DynamicImage::ImageRgb8)
    }

    fn to_rgb8_image(&self) -> Option<ImageBuffer<Rgb<u8>, Vec<u8>>> {
        ImageBuffer::from_raw(self.width, self.height, self.to_rgb8())
    }
}

fn to_u8(value: f32) -> u8 {
    (sanitize_display(value) * 255.0 + 0.5) as u8
}

fn to_u16(value: f32) -> u16 {
    (sanitize_display(value) * 65535.0 + 0.5) as u16
}

fn sanitize_display(value: f32) -> f32 {
    if value.is_nan() {
        0.0
    } else {
        value.clamp(0.0, 1.0)
    }
}

/// 从磁盘解码真实传感器 RAW 并按配方显影。
///
/// rawler 的普通错误和 panic 都会被转成 `Err`，调用方可以逐张继续批处理。
pub fn develop_file(path: &Path, recipe: &DevelopRecipe) -> Result<DevelopedImage> {
    recipe.validate().map_err(anyhow::Error::msg)?;
    let path = path.to_path_buf();
    let recipe = *recipe;
    let result = catch_unwind(AssertUnwindSafe(|| -> Result<DevelopedImage> {
        let source =
            RawSource::new(&path).with_context(|| format!("打开 RAW 失败：{}", path.display()))?;
        let decoder = rawler::get_decoder(&source)
            .with_context(|| format!("识别 RAW 格式失败：{}", path.display()))?;
        let params = RawDecodeParams::default();
        let metadata = decoder
            .raw_metadata(&source, &params)
            .with_context(|| format!("读取 RAW 元数据失败：{}", path.display()))?;
        let raw = decoder
            .raw_image(&source, &params, false)
            .with_context(|| format!("解码 RAW 传感器数据失败：{}", path.display()))?;
        let orientation = select_orientation(raw.orientation, metadata.exif.orientation);
        develop_raw_with_orientation(&raw, orientation, &recipe)
    }));

    match result {
        Ok(Ok(image)) => Ok(image),
        Ok(Err(error)) => Err(error),
        Err(payload) => Err(anyhow!(
            "rawler 解码 {} 时发生内部 panic：{}",
            path.display(),
            panic_message(payload)
        )),
    }
}

fn panic_message(payload: Box<dyn std::any::Any + Send>) -> String {
    if let Some(message) = payload.downcast_ref::<&str>() {
        (*message).to_string()
    } else if let Some(message) = payload.downcast_ref::<String>() {
        message.clone()
    } else {
        "未知 panic".to_string()
    }
}

fn select_orientation(raw: Orientation, exif: Option<u16>) -> Orientation {
    match raw {
        Orientation::Normal | Orientation::Unknown => exif
            .map(Orientation::from_u16)
            .filter(|orientation| !matches!(orientation, Orientation::Unknown))
            .unwrap_or(raw),
        other => other,
    }
}

/// 使用 `RawImage` 自带的方向元数据进行显影。
pub fn develop_raw(raw: &RawImage, recipe: &DevelopRecipe) -> Result<DevelopedImage> {
    develop_raw_with_orientation(raw, raw.orientation, recipe)
}

/// 解码后以线性浮点 RGB 运行配方，再转换到 sRGB 并校正像素方向。
///
/// `orientation` 应表示原文件相对传感器画面的 EXIF 方向。rawler 对这些
/// 格式可能只提供 `Normal`，所以文件级入口会优先使用 EXIF 元数据兜底。
pub fn develop_raw_with_orientation(
    raw: &RawImage,
    orientation: Orientation,
    recipe: &DevelopRecipe,
) -> Result<DevelopedImage> {
    recipe.validate().map_err(anyhow::Error::msg)?;
    if raw.width == 0 || raw.height == 0 {
        bail!("RAW 尺寸为 0");
    }

    // SRgb 必须留在管线外：曝光需要在线性光下做，最后再统一编码。
    const LINEAR_STEPS: &[ProcessingStep] = &[
        ProcessingStep::Rescale,
        ProcessingStep::Demosaic,
        ProcessingStep::FujiRotate,
        ProcessingStep::CropActiveArea,
        ProcessingStep::WhiteBalance,
        ProcessingStep::Calibrate,
        ProcessingStep::CropDefault,
    ];

    let develop = RawDevelop::new_with(LINEAR_STEPS);
    let intermediate = catch_unwind(AssertUnwindSafe(|| develop.develop_intermediate(raw)))
        .map_err(|payload| anyhow!("rawler 显影时发生内部 panic：{}", panic_message(payload)))?
        .context("rawler 线性显影失败")?;
    let (width, height, pixels) = intermediate_to_rgb(intermediate)?;
    let (width, height, pixels) = apply_orientation(width, height, pixels, orientation);

    let mut image = DevelopedImage {
        width,
        height,
        pixels,
    };
    apply_recipe(&mut image, recipe)?;
    Ok(image)
}

fn intermediate_to_rgb(intermediate: Intermediate) -> Result<(u32, u32, Vec<[f32; 3]>)> {
    let (width, height, pixels) = match intermediate {
        Intermediate::Monochrome(pixels) => {
            let data = pixels
                .data
                .into_iter()
                .map(|value| [value, value, value])
                .collect();
            (pixels.width, pixels.height, data)
        }
        Intermediate::ThreeColor(pixels) => (pixels.width, pixels.height, pixels.data),
        Intermediate::FourColor(pixels) => {
            let data = pixels
                .data
                .into_iter()
                .map(|pixel| [pixel[0], pixel[1], pixel[2]])
                .collect();
            (pixels.width, pixels.height, data)
        }
    };
    let width = u32::try_from(width).context("图片宽度超过 u32")?;
    let height = u32::try_from(height).context("图片高度超过 u32")?;
    if width == 0 || height == 0 || pixels.len() != width as usize * height as usize {
        bail!("rawler 返回了无效的显影尺寸：{width}x{height}");
    }
    Ok((width, height, pixels))
}

/// 按 EXIF 语义旋转/翻转像素，使输出正立。
pub fn apply_orientation(
    width: u32,
    height: u32,
    pixels: Vec<[f32; 3]>,
    orientation: Orientation,
) -> (u32, u32, Vec<[f32; 3]>) {
    let (transpose, horizontal_flip, vertical_flip) = orientation.to_flips();
    if !transpose && !horizontal_flip && !vertical_flip {
        return (width, height, pixels);
    }

    let w = width as usize;
    let h = height as usize;
    let (out_width, out_height) = if transpose {
        (height, width)
    } else {
        (width, height)
    };
    let out_w = out_width as usize;
    let mut output = vec![[0.0; 3]; pixels.len()];

    for out_y in 0..out_height as usize {
        for out_x in 0..out_w {
            let (x_after_flips, y_after_flips) = if transpose {
                (out_y, out_x)
            } else {
                (out_x, out_y)
            };
            let source_x = if horizontal_flip {
                w - 1 - x_after_flips
            } else {
                x_after_flips
            };
            let source_y = if vertical_flip {
                h - 1 - y_after_flips
            } else {
                y_after_flips
            };
            output[out_y * out_w + out_x] = pixels[source_y * w + source_x];
        }
    }
    let _ = (out_width, out_height);
    (out_width, out_height, output)
}

fn apply_recipe(image: &mut DevelopedImage, recipe: &DevelopRecipe) -> Result<()> {
    if image.width == 0 || image.height == 0 {
        bail!("不能处理空图片");
    }
    let expected = image.width as usize * image.height as usize;
    if image.pixels.len() != expected {
        bail!("图片像素数量与尺寸不一致");
    }

    let exposure = 2.0f32.powf(recipe.exposure_ev);
    let red_balance = 1.0 + 0.15 * recipe.temperature + 0.04 * recipe.tint;
    let green_balance = 1.0 - 0.10 * recipe.tint;
    let blue_balance = 1.0 - 0.15 * recipe.temperature + 0.04 * recipe.tint;
    let tone_active = recipe.highlights != 0.0
        || recipe.shadows != 0.0
        || recipe.contrast != 0.0
        || recipe.saturation != 0.0;

    image.pixels.par_iter_mut().for_each(|pixel| {
        let r = linear_channel(pixel[0], exposure * red_balance);
        let g = linear_channel(pixel[1], exposure * green_balance);
        let b = linear_channel(pixel[2], exposure * blue_balance);
        let mut display = [
            srgb_apply_gamma(r),
            srgb_apply_gamma(g),
            srgb_apply_gamma(b),
        ];
        if tone_active {
            apply_tone_and_color(&mut display, recipe);
        }
        for channel in display.iter_mut() {
            *channel = sanitize_display(*channel);
        }
        *pixel = display;
    });

    let width = image.width as usize;
    let height = image.height as usize;
    if recipe.denoise > 0.0 {
        image.pixels = denoise_filter(&image.pixels, width, height, recipe.denoise);
    }
    if recipe.sharpen > 0.0 {
        image.pixels = sharpen_filter(&image.pixels, width, height, recipe.sharpen);
    }
    Ok(())
}

fn linear_channel(value: f32, multiplier: f32) -> f32 {
    let value = value * multiplier;
    if value.is_nan() || value <= 0.0 {
        0.0
    } else if !value.is_finite() || value > 65504.0 {
        65504.0
    } else {
        value
    }
}

fn apply_tone_and_color(pixel: &mut [f32; 3], recipe: &DevelopRecipe) {
    let mut luma = display_luma(pixel);

    if recipe.shadows != 0.0 {
        let mask = 1.0 - smoothstep(0.0, 0.5, luma);
        let target = (luma + recipe.shadows * 0.25 * mask).max(0.0);
        shift_luma(pixel, luma, target);
        luma = target;
    }

    if recipe.highlights != 0.0 {
        let mask = smoothstep(0.5, 1.0, luma.clamp(0.0, 1.0));
        let target = if recipe.highlights < 0.0 {
            (luma + recipe.highlights * 0.35 * mask).max(0.0)
        } else {
            luma + recipe.highlights * 0.25 * mask
        };
        shift_luma(pixel, luma, target);
    }

    if recipe.contrast != 0.0 {
        let factor = 1.0 + recipe.contrast;
        for channel in pixel.iter_mut() {
            *channel = (*channel - 0.5) * factor + 0.5;
        }
    }

    if recipe.saturation != 0.0 {
        let gray = display_luma(pixel);
        let factor = 1.0 + recipe.saturation;
        for channel in pixel.iter_mut() {
            *channel = gray + (*channel - gray) * factor;
        }
    }
}

fn display_luma(pixel: &[f32; 3]) -> f32 {
    pixel[0] * 0.2126 + pixel[1] * 0.7152 + pixel[2] * 0.0722
}

fn shift_luma(pixel: &mut [f32; 3], old_luma: f32, new_luma: f32) {
    if old_luma > 1e-6 {
        let scale = new_luma / old_luma;
        for channel in pixel.iter_mut() {
            *channel *= scale;
        }
    } else {
        let delta = new_luma - old_luma;
        for channel in pixel.iter_mut() {
            *channel += delta;
        }
    }
}

fn smoothstep(edge0: f32, edge1: f32, value: f32) -> f32 {
    let t = ((value - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn denoise_filter(input: &[[f32; 3]], width: usize, height: usize, amount: f32) -> Vec<[f32; 3]> {
    const SPATIAL: [[f32; 3]; 3] = [
        [1.0 / 16.0, 2.0 / 16.0, 1.0 / 16.0],
        [2.0 / 16.0, 4.0 / 16.0, 2.0 / 16.0],
        [1.0 / 16.0, 2.0 / 16.0, 1.0 / 16.0],
    ];
    let sigma = 0.04 + 0.10 * amount;
    let range_scale = 1.0 / (sigma * sigma);
    let mut output = vec![[0.0; 3]; input.len()];

    output
        .par_chunks_exact_mut(width)
        .enumerate()
        .for_each(|(y, row)| {
            for (x, out) in row.iter_mut().enumerate() {
                let center = sample(input, width, height, x, y);
                let center_luma = display_luma(&center);
                let mut weight_sum = 0.0;
                let mut filtered = [0.0; 3];

                for (dy, weights) in SPATIAL.iter().enumerate() {
                    for (dx, &spatial_weight) in weights.iter().enumerate() {
                        let neighbor = sample(
                            input,
                            width,
                            height,
                            x.saturating_add(dx).saturating_sub(1),
                            y.saturating_add(dy).saturating_sub(1),
                        );
                        let luma_delta = display_luma(&neighbor) - center_luma;
                        let range_weight = 1.0 / (1.0 + luma_delta * luma_delta * range_scale);
                        let weight = spatial_weight * range_weight;
                        for channel in 0..3 {
                            filtered[channel] += neighbor[channel] * weight;
                        }
                        weight_sum += weight;
                    }
                }
                for channel in 0..3 {
                    let value = filtered[channel] / weight_sum;
                    out[channel] = center[channel] + (value - center[channel]) * amount;
                }
            }
        });
    output
}

fn sharpen_filter(input: &[[f32; 3]], width: usize, height: usize, amount: f32) -> Vec<[f32; 3]> {
    const KERNEL: [[f32; 3]; 3] = [
        [1.0 / 16.0, 2.0 / 16.0, 1.0 / 16.0],
        [2.0 / 16.0, 4.0 / 16.0, 2.0 / 16.0],
        [1.0 / 16.0, 2.0 / 16.0, 1.0 / 16.0],
    ];
    let strength = amount * 1.5;
    let mut output = vec![[0.0; 3]; input.len()];

    output
        .par_chunks_exact_mut(width)
        .enumerate()
        .for_each(|(y, row)| {
            for (x, out) in row.iter_mut().enumerate() {
                let center = sample(input, width, height, x, y);
                let mut blur = [0.0; 3];
                for (dy, weights) in KERNEL.iter().enumerate() {
                    for (dx, &weight) in weights.iter().enumerate() {
                        let neighbor = sample(
                            input,
                            width,
                            height,
                            x.saturating_add(dx).saturating_sub(1),
                            y.saturating_add(dy).saturating_sub(1),
                        );
                        for channel in 0..3 {
                            blur[channel] += neighbor[channel] * weight;
                        }
                    }
                }
                for channel in 0..3 {
                    out[channel] = sanitize_display(
                        center[channel] + (center[channel] - blur[channel]) * strength,
                    );
                }
            }
        });
    output
}

fn sample(input: &[[f32; 3]], width: usize, height: usize, x: usize, y: usize) -> [f32; 3] {
    let x = x.clamp(0, width - 1);
    let y = y.clamp(0, height - 1);
    input[y * width + x]
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::imageops;

    fn mean(pixels: &[[f32; 3]]) -> f32 {
        let sum: f32 = pixels.iter().flat_map(|pixel| pixel.iter()).copied().sum();
        sum / (pixels.len() * 3) as f32
    }

    fn solid_linear(width: u32, height: u32, value: f32) -> DevelopedImage {
        DevelopedImage {
            width,
            height,
            pixels: vec![[value; 3]; width as usize * height as usize],
        }
    }

    #[test]
    fn default_recipe_preserves_linear_to_srgb_conversion() {
        let mut image = solid_linear(4, 4, 0.18);
        apply_recipe(&mut image, &DevelopRecipe::default()).unwrap();
        let expected = srgb_apply_gamma(0.18);
        for channel in image.pixels[0] {
            assert!((channel - expected).abs() < 1e-6, "{channel} != {expected}");
        }
    }

    #[test]
    fn exposure_plus_and_minus_one_changes_brightness_deterministically() {
        let mut brighter = solid_linear(8, 8, 0.18);
        let mut darker = solid_linear(8, 8, 0.18);
        let plus = DevelopRecipe {
            exposure_ev: 1.0,
            ..DevelopRecipe::default()
        };
        let minus = DevelopRecipe {
            exposure_ev: -1.0,
            ..DevelopRecipe::default()
        };
        apply_recipe(&mut brighter, &plus).unwrap();
        apply_recipe(&mut darker, &minus).unwrap();
        assert!(mean(&brighter.pixels) > 0.5);
        assert!(mean(&darker.pixels) < 0.35);

        let mut repeated = solid_linear(8, 8, 0.18);
        apply_recipe(&mut repeated, &plus).unwrap();
        assert_eq!(brighter.pixels, repeated.pixels);
    }

    #[test]
    fn relative_white_balance_is_identity_at_zero() {
        let mut neutral = solid_linear(2, 2, 0.25);
        apply_recipe(&mut neutral, &DevelopRecipe::default()).unwrap();
        assert_eq!(neutral.pixels[0][0], neutral.pixels[0][1]);

        let mut warm = solid_linear(2, 2, 0.25);
        let recipe = DevelopRecipe {
            temperature: 1.0,
            ..DevelopRecipe::default()
        };
        apply_recipe(&mut warm, &recipe).unwrap();
        assert!(warm.pixels[0][0] > warm.pixels[0][2]);
    }

    #[test]
    fn denoise_and_sharpen_are_deterministic_and_preserve_dimensions() {
        let mut pixels = Vec::new();
        for y in 0..16u32 {
            for x in 0..16u32 {
                let value = if (x + y) % 2 == 0 { 0.1 } else { 0.9 };
                pixels.push([value, value, value]);
            }
        }
        let mut image = DevelopedImage {
            width: 16,
            height: 16,
            pixels,
        };
        let original = image.clone();
        let recipe = DevelopRecipe {
            denoise: 0.5,
            sharpen: 0.5,
            ..DevelopRecipe::default()
        };
        apply_recipe(&mut image, &recipe).unwrap();
        assert_eq!(image.pixels.len(), 16 * 16);
        let first = image.pixels;
        let mut repeated = original;
        apply_recipe(&mut repeated, &recipe).unwrap();
        assert_eq!(first, repeated.pixels);
    }

    #[test]
    fn orientation_matches_image_crate_geometry() {
        let width = 2u32;
        let height = 3u32;
        let mut source = ImageBuffer::from_fn(width, height, |x, y| {
            Rgb([(x * 50 + y * 20 + 1) as u8, 100, 200])
        });
        let source_pixels: Vec<[f32; 3]> = source
            .pixels()
            .map(|pixel| {
                [
                    pixel[0] as f32 / 255.0,
                    pixel[1] as f32 / 255.0,
                    pixel[2] as f32 / 255.0,
                ]
            })
            .collect();

        for orientation in [
            Orientation::Normal,
            Orientation::HorizontalFlip,
            Orientation::Rotate180,
            Orientation::VerticalFlip,
            Orientation::Transpose,
            Orientation::Rotate90,
            Orientation::Transverse,
            Orientation::Rotate270,
        ] {
            let (out_w, out_h, oriented) =
                apply_orientation(width, height, source_pixels.clone(), orientation);
            let expected = match orientation {
                Orientation::Normal | Orientation::Unknown => source.clone(),
                Orientation::HorizontalFlip => imageops::flip_horizontal(&source),
                Orientation::Rotate180 => imageops::rotate180(&source),
                Orientation::VerticalFlip => imageops::flip_vertical(&source),
                Orientation::Transpose => {
                    let rotated = imageops::rotate90(&source);
                    imageops::flip_horizontal(&rotated)
                }
                Orientation::Rotate90 => imageops::rotate90(&source),
                Orientation::Transverse => {
                    let rotated = imageops::rotate90(&source);
                    imageops::flip_vertical(&rotated)
                }
                Orientation::Rotate270 => imageops::rotate270(&source),
            };
            assert_eq!((out_w, out_h), (expected.width(), expected.height()));
            for (actual, expected) in oriented.iter().zip(expected.pixels()) {
                for channel in 0..3 {
                    let actual_byte = (sanitize_display(actual[channel]) * 255.0 + 0.5) as u8;
                    assert_eq!(actual_byte, expected[channel], "{orientation:?}");
                }
            }
        }

        // 正常方向不应分配或改变任何像素。
        let (_, _, unchanged) =
            apply_orientation(width, height, source_pixels.clone(), Orientation::Normal);
        assert_eq!(unchanged, source_pixels);
        source.put_pixel(0, 0, Rgb([1, 2, 3]));
    }

    #[test]
    fn corrupted_raw_returns_error_instead_of_escaping_panic() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("broken.arw");
        std::fs::write(&path, b"not a raw file").unwrap();
        let result = develop_file(&path, &DevelopRecipe::default());
        assert!(result.is_err());
    }

    #[test]
    fn rgb_conversions_are_consistent() {
        let image = DevelopedImage {
            width: 1,
            height: 1,
            pixels: vec![[0.0, 0.5, 1.0]],
        };
        assert_eq!(image.to_rgb8(), vec![0, 128, 255]);
        assert_eq!(image.to_rgb16(), vec![0, 32768, 65535]);
        assert_eq!(
            image.to_dynamic_image().unwrap().to_rgb8().into_raw(),
            image.to_rgb8()
        );
        assert!(image.to_rgb32f().is_some());
    }
}
