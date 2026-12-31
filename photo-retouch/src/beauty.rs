//! 基础美颜：在人脸皮肤区域做边缘保持磨皮和轻微提亮。
//!
//! 白平衡由 `face_white_balance_gains` 只从人脸皮肤区域估计，
//! 再用 `apply_white_balance` 应用到整张图；无脸或没有可用皮肤时不估计。
//!
//! 所有几何信息都来自 `arw_focus::detect::Face` 的归一化显示空间坐标，
//! 因此同一份检测结果可以同时用于代理图和全尺寸图。模块只修改皮肤 mask
//! 覆盖的像素，不改变眼睛、眉毛、嘴部中心和区域外像素。

use arw_focus::detect::Face;
use image::{Rgb, RgbImage};

/// 磨皮半径相对人脸对角线的比例；代理图和全尺寸图按同一比例缩放。
const SMOOTH_RADIUS_FACE_RATIO: f32 = 0.035;
const SMOOTH_RADIUS_MIN: f32 = 2.0;
const SMOOTH_RADIUS_MAX: f32 = 96.0;
/// Guided filter 的正则项（像素归一化到 [0,1]）。
const GUIDED_EPS: f32 = 0.0025;
/// amount=1 且 mask=1 时的肤色提亮比例。
const BRIGHTEN_STRENGTH: f32 = 0.08;
/// 人脸肤色目标（sRGB 通道均值比）。只作为白平衡参考，不是整图灰世界假设。
const SKIN_RED_GREEN_TARGET: f32 = 1.23;
const SKIN_BLUE_GREEN_TARGET: f32 = 0.87;
/// 人脸白平衡增益的钳制范围，避免极端场景把整图推歪。
const FACE_WB_MIN_GAIN: f32 = 0.85;
const FACE_WB_MAX_GAIN: f32 = 1.15;
/// 加权皮肤像素总数低于此值时不估计白平衡。
const FACE_WB_MIN_WEIGHT: f64 = 1.0;
/// amount=1、眼部权重=1 时相对补光的最大比例；乘 (1-luma) 避免眼白过曝。
const EYE_BRIGHTEN_STRENGTH: f32 = 0.12;
/// amount=1 时背景最多压暗的比例。
const BACKGROUND_DARKEN_STRENGTH: f32 = 0.28;

#[derive(Debug, Clone, Copy)]
struct Rect {
    x0: u32,
    y0: u32,
    x1: u32,
    y1: u32,
}

impl Rect {
    fn width(self) -> u32 {
        self.x1 - self.x0
    }

    fn height(self) -> u32 {
        self.y1 - self.y0
    }
}

#[derive(Debug, Clone, Copy)]
struct Exclusion {
    cx: f32,
    cy: f32,
    rx: f32,
    ry: f32,
}

#[derive(Debug, Clone)]
struct FaceRegion {
    rect: Rect,
    cx: f32,
    cy: f32,
    rx: f32,
    ry: f32,
    exclusions: Vec<Exclusion>,
    smooth_radius: u32,
}

fn smoothstep01(value: f32) -> f32 {
    let t = value.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// 椭圆软边：inner 内为 1，outer 外为 0，中间平滑过渡。
fn ellipse_alpha(dx: f32, dy: f32, rx: f32, ry: f32, inner: f32, outer: f32) -> f32 {
    if rx <= 0.0 || ry <= 0.0 {
        return 0.0;
    }
    let distance = ((dx / rx).powi(2) + (dy / ry).powi(2)).sqrt();
    if distance <= inner {
        1.0
    } else if distance >= outer {
        0.0
    } else {
        smoothstep01((outer - distance) / (outer - inner))
    }
}

fn band(value: f32, low: f32, high: f32, feather: f32) -> f32 {
    if value < low {
        smoothstep01((value - (low - feather)) / feather)
    } else if value > high {
        smoothstep01((high + feather - value) / feather)
    } else {
        1.0
    }
}

/// 宽松的 YCbCr 肤色门控，避免把头发、背景等区域当成皮肤。
fn skin_weight(pixel: &Rgb<u8>) -> f32 {
    let r = f32::from(pixel[0]);
    let g = f32::from(pixel[1]);
    let b = f32::from(pixel[2]);
    let y = 0.299 * r + 0.587 * g + 0.114 * b;
    let cb = 128.0 - 0.168_736 * r - 0.331_264 * g + 0.5 * b;
    let cr = 128.0 + 0.5 * r - 0.418_688 * g - 0.081_312 * b;
    band(y, 30.0, 250.0, 10.0) * band(cb, 72.0, 140.0, 8.0) * band(cr, 126.0, 184.0, 8.0)
}

/// 做人脸白平衡统计时用的更严格肤色权重：排除黑发、白领口等中性灰像素。
fn skin_balance_weight(pixel: &Rgb<u8>) -> f32 {
    let weight = skin_weight(pixel);
    if weight <= 0.0 {
        return 0.0;
    }
    let r = f32::from(pixel[0]);
    let g = f32::from(pixel[1]);
    let b = f32::from(pixel[2]);
    let cb = 128.0 - 0.168_736 * r - 0.331_264 * g + 0.5 * b;
    let cr = 128.0 + 0.5 * r - 0.418_688 * g - 0.081_312 * b;
    weight * band(cr - cb, 18.0, 80.0, 8.0)
}

impl FaceRegion {
    fn from_face(face: &Face, width: u32, height: u32) -> Option<Self> {
        let w = width as f32;
        let h = height as f32;
        let bx1 = face.bbox[0].min(face.bbox[2]).clamp(0.0, 1.0);
        let by1 = face.bbox[1].min(face.bbox[3]).clamp(0.0, 1.0);
        let bx2 = face.bbox[0].max(face.bbox[2]).clamp(0.0, 1.0);
        let by2 = face.bbox[1].max(face.bbox[3]).clamp(0.0, 1.0);
        if bx2 <= bx1 || by2 <= by1 {
            return None;
        }

        let x0 = (bx1 * w).floor() as u32;
        let y0 = (by1 * h).floor() as u32;
        let x1 = ((bx2 * w).ceil() as u32).min(width);
        let y1 = ((by2 * h).ceil() as u32).min(height);
        if x1 <= x0 || y1 <= y0 {
            return None;
        }

        let face_w = (bx2 - bx1) * w;
        let face_h = (by2 - by1) * h;
        if face_w < 2.0 || face_h < 2.0 {
            return None;
        }

        let cx = (bx1 + bx2) * 0.5 * w;
        let cy = (by1 + by2) * 0.5 * h;
        // 椭圆略小于 bbox，保证 bbox 外的像素完全不受影响。
        let rx = face_w * 0.48;
        let ry = face_h * 0.48;
        let diagonal = (face_w * face_w + face_h * face_h).sqrt();
        let smooth_radius = (diagonal * SMOOTH_RADIUS_FACE_RATIO)
            .round()
            .clamp(SMOOTH_RADIUS_MIN, SMOOTH_RADIUS_MAX) as u32;

        let eye = |index: usize| -> (f32, f32) {
            (
                face.kps[index][0].clamp(0.0, 1.0) * w,
                face.kps[index][1].clamp(0.0, 1.0) * h,
            )
        };
        let (left_eye_x, left_eye_y) = eye(0);
        let (right_eye_x, right_eye_y) = eye(1);
        let (left_mouth_x, left_mouth_y) = eye(3);
        let (right_mouth_x, right_mouth_y) = eye(4);

        let exclusions = vec![
            // 眼睛
            Exclusion {
                cx: left_eye_x,
                cy: left_eye_y,
                rx: face_w * 0.17,
                ry: face_h * 0.11,
            },
            Exclusion {
                cx: right_eye_x,
                cy: right_eye_y,
                rx: face_w * 0.17,
                ry: face_h * 0.11,
            },
            // 眉毛：位于眼睛上方
            Exclusion {
                cx: left_eye_x,
                cy: left_eye_y - face_h * 0.16,
                rx: face_w * 0.20,
                ry: face_h * 0.08,
            },
            Exclusion {
                cx: right_eye_x,
                cy: right_eye_y - face_h * 0.16,
                rx: face_w * 0.20,
                ry: face_h * 0.08,
            },
            // 嘴部
            Exclusion {
                cx: (left_mouth_x + right_mouth_x) * 0.5,
                cy: (left_mouth_y + right_mouth_y) * 0.5,
                rx: face_w * 0.24,
                ry: face_h * 0.14,
            },
        ];

        Some(Self {
            rect: Rect { x0, y0, x1, y1 },
            cx,
            cy,
            rx,
            ry,
            exclusions,
            smooth_radius,
        })
    }

    fn alpha(&self, x: u32, y: u32) -> f32 {
        let px = x as f32 + 0.5;
        let py = y as f32 + 0.5;
        let face_alpha = ellipse_alpha(px - self.cx, py - self.cy, self.rx, self.ry, 0.70, 1.0);
        if face_alpha <= 0.0 {
            return 0.0;
        }
        let mut exclusion: f32 = 0.0;
        for item in &self.exclusions {
            exclusion = exclusion.max(ellipse_alpha(
                px - item.cx,
                py - item.cy,
                item.rx,
                item.ry,
                0.45,
                1.0,
            ));
        }
        (face_alpha * (1.0 - exclusion)).clamp(0.0, 1.0)
    }
}

fn build_integral(values: &[f32], width: usize, height: usize) -> Vec<f32> {
    let stride = width + 1;
    let mut integral = vec![0.0f32; stride * (height + 1)];
    for y in 0..height {
        let mut row_sum = 0.0;
        for x in 0..width {
            row_sum += values[y * width + x];
            integral[(y + 1) * stride + x + 1] = integral[y * stride + x + 1] + row_sum;
        }
    }
    integral
}

fn rect_sum(integral: &[f32], stride: usize, x0: usize, y0: usize, x1: usize, y1: usize) -> f32 {
    integral[y1 * stride + x1] - integral[y0 * stride + x1] - integral[y1 * stride + x0]
        + integral[y0 * stride + x0]
}

/// 对区域做 guided filter：以亮度为 guide，各通道独立求线性系数。
/// 半径只影响盒式均值窗口，计算量与半径无关。
fn guided_smooth(image: &RgbImage, rect: Rect, radius: u32) -> Vec<[f32; 3]> {
    let width = rect.width() as usize;
    let height = rect.height() as usize;
    let count = width * height;
    let stride = width + 1;
    let radius = radius as usize;

    let mut guide = vec![0.0f32; count];
    let mut guide_sq = vec![0.0f32; count];
    for y in 0..height {
        for x in 0..width {
            let pixel = image.get_pixel(rect.x0 + x as u32, rect.y0 + y as u32);
            let value = (0.299 * f32::from(pixel[0])
                + 0.587 * f32::from(pixel[1])
                + 0.114 * f32::from(pixel[2]))
                / 255.0;
            guide[y * width + x] = value;
            guide_sq[y * width + x] = value * value;
        }
    }
    let integral_guide = build_integral(&guide, width, height);
    let integral_guide_sq = build_integral(&guide_sq, width, height);

    let mut mean_guide = vec![0.0f32; count];
    let mut variance_guide = vec![0.0f32; count];
    for y in 0..height {
        let y0 = y.saturating_sub(radius);
        let y1 = (y + radius + 1).min(height);
        for x in 0..width {
            let x0 = x.saturating_sub(radius);
            let x1 = (x + radius + 1).min(width);
            let area = ((x1 - x0) * (y1 - y0)) as f32;
            let mean = rect_sum(&integral_guide, stride, x0, y0, x1, y1) / area;
            let mean_sq = rect_sum(&integral_guide_sq, stride, x0, y0, x1, y1) / area;
            let index = y * width + x;
            mean_guide[index] = mean;
            variance_guide[index] = (mean_sq - mean * mean).max(0.0);
        }
    }
    drop(integral_guide);
    drop(integral_guide_sq);

    let mut output = vec![[0.0f32; 3]; count];
    for channel in 0..3 {
        let mut values = vec![0.0f32; count];
        let mut guide_values = vec![0.0f32; count];
        for y in 0..height {
            for x in 0..width {
                let pixel = image.get_pixel(rect.x0 + x as u32, rect.y0 + y as u32);
                let value = f32::from(pixel[channel]) / 255.0;
                let index = y * width + x;
                values[index] = value;
                guide_values[index] = guide[index] * value;
            }
        }
        let integral_values = build_integral(&values, width, height);
        let integral_guide_values = build_integral(&guide_values, width, height);

        for y in 0..height {
            let y0 = y.saturating_sub(radius);
            let y1 = (y + radius + 1).min(height);
            for x in 0..width {
                let x0 = x.saturating_sub(radius);
                let x1 = (x + radius + 1).min(width);
                let area = ((x1 - x0) * (y1 - y0)) as f32;
                let index = y * width + x;
                let mean_p = rect_sum(&integral_values, stride, x0, y0, x1, y1) / area;
                let mean_gp = rect_sum(&integral_guide_values, stride, x0, y0, x1, y1) / area;
                let covariance = mean_gp - mean_guide[index] * mean_p;
                let a = covariance / (variance_guide[index] + GUIDED_EPS);
                let b = mean_p - a * mean_guide[index];
                output[index][channel] = (a * guide[index] + b).clamp(0.0, 1.0);
            }
        }
    }
    output
}

/// 对检测到的人脸做基础美颜：皮肤区域边缘保持磨皮、轻微提亮。
///
/// 白平衡在调用本函数前由 [`face_white_balance_gains`] 从人脸估计并应用到整图。
/// `amount` 为 0 或没有人脸时返回与输入逐像素相同的图像。眼睛、眉毛、
/// 嘴部以及人脸椭圆外的像素不会被本函数修改。
pub fn beautify(image: &RgbImage, faces: &[Face], amount: f32) -> RgbImage {
    if faces.is_empty() || !amount.is_finite() || amount <= 0.0 {
        return image.clone();
    }
    let (width, height) = image.dimensions();
    if width == 0 || height == 0 {
        return image.clone();
    }
    let amount = amount.min(1.0);
    let regions: Vec<FaceRegion> = faces
        .iter()
        .filter_map(|face| FaceRegion::from_face(face, width, height))
        .collect();
    if regions.is_empty() {
        return image.clone();
    }

    // 多个人脸 mask 取并集；后续用 -1 标记已处理像素，避免重叠区域重复美颜。
    let pixel_count = (width as usize) * (height as usize);
    let mut union_mask = vec![0.0f32; pixel_count];
    for region in &regions {
        for y in region.rect.y0..region.rect.y1 {
            for x in region.rect.x0..region.rect.x1 {
                let alpha = region.alpha(x, y) * skin_weight(image.get_pixel(x, y));
                if alpha <= 0.0 {
                    continue;
                }
                let index = (y as usize) * (width as usize) + x as usize;
                if alpha > union_mask[index] {
                    union_mask[index] = alpha;
                }
            }
        }
    }

    let mut output = image.clone();
    for region in &regions {
        let smoothed = guided_smooth(image, region.rect, region.smooth_radius);
        let region_width = region.rect.width() as usize;
        for y in region.rect.y0..region.rect.y1 {
            for x in region.rect.x0..region.rect.x1 {
                let index = (y as usize) * (width as usize) + x as usize;
                let union_alpha = union_mask[index];
                if union_alpha < 0.0 {
                    continue;
                }
                let own_alpha = region.alpha(x, y) * skin_weight(image.get_pixel(x, y));
                if own_alpha <= 0.0 || (union_alpha - own_alpha).abs() > 1e-6 {
                    continue;
                }
                union_mask[index] = -1.0;

                let mask = (amount * union_alpha).clamp(0.0, 1.0);
                let smooth = smoothed
                    [(y - region.rect.y0) as usize * region_width + (x - region.rect.x0) as usize];
                let original = image.get_pixel(x, y);
                let brighten = 1.0 + BRIGHTEN_STRENGTH * mask;
                let mut value = [0u8; 3];
                for channel in 0..3 {
                    let source = f32::from(original[channel]) / 255.0;
                    let mixed = source + mask * (smooth[channel] - source);
                    value[channel] = (mixed * brighten * 255.0).round().clamp(0.0, 255.0) as u8;
                }
                output.put_pixel(x, y, Rgb(value));
            }
        }
    }
    output
}

/// 只用人脸椭圆内、通过肤色门控并排除中性色的像素估计全局白平衡增益。
///
/// 返回的增益为 sRGB 各通道的乘法系数（绿通道固定为 1）；`None` 表示
/// 没有可用人脸/皮肤。估计不使用背景或整图平均色。
pub fn face_white_balance_gains(image: &RgbImage, faces: &[Face]) -> Option<[f32; 3]> {
    if faces.is_empty() {
        return None;
    }
    let (width, height) = image.dimensions();
    if width == 0 || height == 0 {
        return None;
    }
    let regions: Vec<FaceRegion> = faces
        .iter()
        .filter_map(|face| FaceRegion::from_face(face, width, height))
        .collect();
    if regions.is_empty() {
        return None;
    }

    let pixel_count = (width as usize) * (height as usize);
    let mut union_mask = vec![0.0f32; pixel_count];
    for region in &regions {
        for y in region.rect.y0..region.rect.y1 {
            for x in region.rect.x0..region.rect.x1 {
                let alpha = region.alpha(x, y) * skin_balance_weight(image.get_pixel(x, y));
                if alpha <= 0.0 {
                    continue;
                }
                let index = (y as usize) * (width as usize) + x as usize;
                if alpha > union_mask[index] {
                    union_mask[index] = alpha;
                }
            }
        }
    }

    let mut sums = [0.0f64; 3];
    let mut total = 0.0f64;
    for (index, &alpha) in union_mask.iter().enumerate() {
        if alpha <= 0.0 {
            continue;
        }
        let x = (index % width as usize) as u32;
        let y = (index / width as usize) as u32;
        let weight = f64::from(alpha) * f64::from(skin_balance_weight(image.get_pixel(x, y)));
        if weight <= 0.0 {
            continue;
        }
        let pixel = image.get_pixel(x, y);
        for channel in 0..3 {
            sums[channel] += f64::from(pixel[channel]) * weight;
        }
        total += weight;
    }
    if total < FACE_WB_MIN_WEIGHT {
        return None;
    }
    let mean = [sums[0] / total, sums[1] / total, sums[2] / total];
    if !mean.iter().all(|value| value.is_finite()) || mean.iter().any(|value| *value <= 1.0) {
        return None;
    }

    let red_gain = (f64::from(SKIN_RED_GREEN_TARGET) * mean[1] / mean[0]) as f32;
    let blue_gain = (f64::from(SKIN_BLUE_GREEN_TARGET) * mean[1] / mean[2]) as f32;
    Some([
        red_gain.clamp(FACE_WB_MIN_GAIN, FACE_WB_MAX_GAIN),
        1.0,
        blue_gain.clamp(FACE_WB_MIN_GAIN, FACE_WB_MAX_GAIN),
    ])
}

/// 把一组 RGB 乘法增益应用到整张图；用于把由人脸估计的白平衡落到全图。
pub fn apply_white_balance(image: &RgbImage, gains: [f32; 3]) -> RgbImage {
    if gains.iter().any(|gain| !gain.is_finite()) || gains == [1.0; 3] {
        return image.clone();
    }
    let mut output = image.clone();
    for pixel in output.pixels_mut() {
        for channel in 0..3 {
            pixel[channel] = (f32::from(pixel[channel]) * gains[channel])
                .round()
                .clamp(0.0, 255.0) as u8;
        }
    }
    output
}

fn valid_point(point: [f32; 2]) -> bool {
    point[0].is_finite()
        && point[1].is_finite()
        && (0.0..=1.0).contains(&point[0])
        && (0.0..=1.0).contains(&point[1])
}

/// 从五点关键点取得双眼；全零、非有限或超出图像时视为无 kps。
fn eye_pair(face: &Face, width: u32, height: u32) -> Option<([f32; 2], [f32; 2])> {
    if !valid_point(face.kps[0]) || !valid_point(face.kps[1]) {
        return None;
    }
    let left = [
        face.kps[0][0] * width as f32,
        face.kps[0][1] * height as f32,
    ];
    let right = [
        face.kps[1][0] * width as f32,
        face.kps[1][1] * height as f32,
    ];
    let distance = (left[0] - right[0]).hypot(left[1] - right[1]);
    (distance >= 1.5).then_some((left, right))
}

/// 在双眼周围做柔和提亮；只加亮度、不改眼形，眼白和亮肤因 (1-luma) 权重收尾。
///
/// 没有可用五点关键点时原样返回。amount=0 时逐像素恒等。
pub fn enhance_eyes(image: &RgbImage, faces: &[Face], amount: f32) -> RgbImage {
    if faces.is_empty() || !amount.is_finite() || amount <= 0.0 {
        return image.clone();
    }
    let (width, height) = image.dimensions();
    if width == 0 || height == 0 {
        return image.clone();
    }
    let amount = amount.min(1.0);
    let mut output = image.clone();

    for face in faces {
        let Some((left, right)) = eye_pair(face, width, height) else {
            continue;
        };
        let eye_distance = (left[0] - right[0]).hypot(left[1] - right[1]);
        let face_width = (face.bbox[0] - face.bbox[2]).abs() * width as f32;
        let radius = (eye_distance * 0.22).clamp(2.0, face_width.max(2.0) * 0.18);
        let reach = radius.ceil() as i32;
        for eye in [left, right] {
            let cx = eye[0].round() as i32;
            let cy = eye[1].round() as i32;
            for y in (cy - reach).max(0)..=(cy + reach).min(height as i32 - 1) {
                for x in (cx - reach).max(0)..=(cx + reach).min(width as i32 - 1) {
                    let dx = x as f32 + 0.5 - eye[0];
                    let dy = y as f32 + 0.5 - eye[1];
                    let distance = dx.hypot(dy);
                    if distance >= radius {
                        continue;
                    }
                    let weight = smoothstep01(1.0 - distance / radius);
                    let pixel = image.get_pixel(x as u32, y as u32);
                    let luma = (0.2126 * f32::from(pixel[0])
                        + 0.7152 * f32::from(pixel[1])
                        + 0.0722 * f32::from(pixel[2]))
                        / 255.0;
                    let delta = amount * EYE_BRIGHTEN_STRENGTH * weight * (1.0 - luma) * 255.0;
                    if delta <= 0.0 {
                        continue;
                    }
                    output.put_pixel(
                        x as u32,
                        y as u32,
                        Rgb([
                            (f32::from(pixel[0]) + delta).round().clamp(0.0, 255.0) as u8,
                            (f32::from(pixel[1]) + delta).round().clamp(0.0, 255.0) as u8,
                            (f32::from(pixel[2]) + delta).round().clamp(0.0, 255.0) as u8,
                        ]),
                    );
                }
            }
        }
    }
    output
}

/// 用人脸框估计头肩区域，做柔和的背景压暗/轻暗角。
///
/// 这是基于人脸框的启发式，不是人像分割或精确抠图；无脸时不生效。
pub fn darken_background(image: &RgbImage, faces: &[Face], amount: f32) -> RgbImage {
    if faces.is_empty() || !amount.is_finite() || amount <= 0.0 {
        return image.clone();
    }
    let (width, height) = image.dimensions();
    if width == 0 || height == 0 {
        return image.clone();
    }
    let amount = amount.min(1.0);
    let w = width as f32;
    let h = height as f32;
    let mut regions = Vec::new();
    for face in faces {
        let x1 = face.bbox[0].min(face.bbox[2]).clamp(0.0, 1.0);
        let y1 = face.bbox[1].min(face.bbox[3]).clamp(0.0, 1.0);
        let x2 = face.bbox[0].max(face.bbox[2]).clamp(0.0, 1.0);
        let y2 = face.bbox[1].max(face.bbox[3]).clamp(0.0, 1.0);
        let face_w = (x2 - x1) * w;
        let face_h = (y2 - y1) * h;
        if face_w < 2.0 || face_h < 2.0 {
            continue;
        }
        regions.push((
            (x1 + x2) * 0.5 * w,
            (y1 + y2) * 0.5 * h + face_h * 0.9,
            face_w * 1.4,
            face_h * 1.9,
        ));
    }
    if regions.is_empty() {
        return image.clone();
    }

    let mut output = image.clone();
    for (x, y, pixel) in output.enumerate_pixels_mut() {
        let px = x as f32 + 0.5;
        let py = y as f32 + 0.5;
        let mut portrait: f32 = 0.0;
        for &(cx, cy, rx, ry) in &regions {
            let dx = (px - cx) / rx;
            let dy = (py - cy) / ry;
            let distance = (dx * dx + dy * dy).sqrt();
            let inside = if distance <= 0.65 {
                1.0
            } else if distance >= 1.0 {
                0.0
            } else {
                smoothstep01((1.0 - distance) / 0.35)
            };
            portrait = portrait.max(inside);
        }
        if portrait >= 1.0 {
            continue;
        }
        let factor = 1.0 - amount * BACKGROUND_DARKEN_STRENGTH * (1.0 - portrait);
        *pixel = Rgb([
            (f32::from(pixel[0]) * factor).round().clamp(0.0, 255.0) as u8,
            (f32::from(pixel[1]) * factor).round().clamp(0.0, 255.0) as u8,
            (f32::from(pixel[2]) * factor).round().clamp(0.0, 255.0) as u8,
        ]);
    }
    output
}

/// 同时应用眼睛提亮与背景压暗；两者都为 0 时返回逐像素相同的图。
pub fn apply_portrait_effects(
    image: &RgbImage,
    faces: &[Face],
    eyes: f32,
    background: f32,
) -> RgbImage {
    if eyes <= 0.0 && background <= 0.0 {
        return image.clone();
    }
    let image = if eyes > 0.0 {
        enhance_eyes(image, faces, eyes)
    } else {
        image.clone()
    };
    if background > 0.0 {
        darken_background(&image, faces, background)
    } else {
        image
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn face() -> Face {
        Face {
            bbox: [0.2, 0.2, 0.8, 0.8],
            score: 0.99,
            kps: [
                [0.35, 0.40],
                [0.65, 0.40],
                [0.50, 0.55],
                [0.40, 0.70],
                [0.60, 0.70],
            ],
        }
    }

    #[test]
    fn zero_amount_and_empty_faces_are_identity() {
        let image = RgbImage::from_fn(64, 48, |x, y| Rgb([(x * 3) as u8, (y * 5) as u8, 120]));
        assert_eq!(beautify(&image, &[face()], 0.0), image);
        assert_eq!(beautify(&image, &[], 1.0), image);
    }

    #[test]
    fn white_balance_uses_only_face_skin_and_applies_to_whole_image() {
        let face = face();
        let make = |background: [u8; 3]| {
            let mut image = RgbImage::from_pixel(200, 200, Rgb(background));
            for y in 40..160 {
                for x in 40..160 {
                    image.put_pixel(x, y, Rgb([200, 170, 120]));
                }
            }
            image
        };
        let red_background = make([200, 30, 30]);
        let blue_background = make([30, 30, 200]);
        let gains_a = face_white_balance_gains(&red_background, std::slice::from_ref(&face))
            .expect("应能估计人脸白平衡");
        let gains_b =
            face_white_balance_gains(&blue_background, &[face]).expect("背景不应影响人脸白平衡");
        assert_eq!(gains_a, gains_b, "白平衡只能依赖人脸区域");
        assert!(gains_a[0] > 1.0 && gains_a[2] > 1.0, "{gains_a:?}");

        let output = apply_white_balance(&red_background, gains_a);
        assert_ne!(
            output.get_pixel(0, 0),
            red_background.get_pixel(0, 0),
            "白平衡应应用到整图"
        );
        assert_ne!(
            output.get_pixel(100, 100),
            red_background.get_pixel(100, 100),
            "人脸区域也应被校正"
        );
    }

    #[test]
    fn white_balance_without_usable_face_is_identity() {
        let check = |image: &RgbImage, faces: &[Face]| {
            let gains = face_white_balance_gains(image, faces);
            assert_eq!(gains, None);
            let output = apply_white_balance(image, gains.unwrap_or([1.0; 3]));
            assert_eq!(output, *image);
        };
        let skin = RgbImage::from_pixel(32, 32, Rgb([200, 150, 120]));
        check(&skin, &[]);
        let degenerate = Face {
            bbox: [0.5, 0.2, 0.5, 0.8],
            ..face()
        };
        check(&skin, &[degenerate]);
        for color in [[150; 3], [20, 60, 240]] {
            check(&RgbImage::from_pixel(32, 32, Rgb(color)), &[face()]);
        }
    }

    #[test]
    fn white_balance_ignores_non_skin_inside_face() {
        let faces = [face()];
        let skin = Rgb([200, 150, 120]);
        let clean = RgbImage::from_pixel(100, 100, skin);
        let expected = face_white_balance_gains(&clean, &faces).unwrap();
        assert!(expected[0] < 1.0 && expected[2] > 1.0);

        // 保留一侧脸颊的肤色，另一侧换成中性灰或高饱和色。
        for color in [[150; 3], [20, 60, 240], [20, 240, 60]] {
            let mut mixed = clean.clone();
            for y in 20..80 {
                for x in 50..80 {
                    mixed.put_pixel(x, y, Rgb(color));
                }
            }
            assert_eq!(face_white_balance_gains(&mixed, &faces), Some(expected));
        }
    }

    #[test]
    fn white_balance_pools_two_faces_and_scales_every_pixel() {
        // 将同一张脸分别放到左右半幅，两种肤色的采样权重相等。
        let faces = [0.0, 0.5].map(|offset| {
            let mut f = face();
            for i in [0, 2] {
                f.bbox[i] = f.bbox[i] * 0.5 + offset;
            }
            for point in &mut f.kps {
                point[0] = point[0] * 0.5 + offset;
            }
            f
        });
        let left = Rgb([208, 150, 116]);
        let right = Rgb([156, 130, 120]);
        let image = RgbImage::from_fn(200, 100, |x, y| {
            if y < 20 {
                // 框外即使是肤色也不参与统计。
                left
            } else if !(20..80).contains(&(x % 100)) || y >= 80 {
                Rgb([x as u8, y as u8, 255])
            } else if x < 100 {
                left
            } else {
                right
            }
        });

        let gains = face_white_balance_gains(&image, &faces).unwrap();
        let sum = |c: usize| f32::from(left[c]) + f32::from(right[c]);
        assert_eq!(gains[1], 1.0);
        for (c, target) in [(0, SKIN_RED_GREEN_TARGET), (2, SKIN_BLUE_GREEN_TARGET)] {
            let ratio = sum(c) * gains[c] / sum(1);
            assert!((ratio - target).abs() < 1e-6, "通道 {c} 比例为 {ratio}");
        }

        let output = apply_white_balance(&image, gains);
        assert_eq!(output.dimensions(), image.dimensions());
        for (x, y, pixel) in image.enumerate_pixels() {
            for c in 0..3 {
                let expected = (f32::from(pixel[c]) * gains[c]).round().min(255.0) as u8;
                assert_eq!(output.get_pixel(x, y)[c], expected, "({x},{y}) 通道 {c}");
            }
        }
    }

    #[test]
    fn only_skin_changes_and_eyes_mouth_stay_untouched() {
        let image = RgbImage::from_pixel(200, 200, Rgb([205, 165, 135]));
        let faces = [face()];
        let output = beautify(&image, &faces, 0.8);

        // bbox 外与图像边缘完全不变。
        assert_eq!(output.get_pixel(0, 0), image.get_pixel(0, 0));
        assert_eq!(output.get_pixel(199, 199), image.get_pixel(199, 199));
        // 左眼、右眼、嘴部中心不变。
        for (x, y) in [(70, 80), (130, 80), (100, 140)] {
            assert_eq!(
                output.get_pixel(x, y),
                image.get_pixel(x, y),
                "排除区域 ({x},{y}) 被修改"
            );
        }
        // 脸颊皮肤确实被处理。
        assert_ne!(output.get_pixel(100, 110), image.get_pixel(100, 110));
    }

    #[test]
    fn noisy_skin_gets_smoother_and_brighter() {
        let width = 96u32;
        let height = 96u32;
        let image = RgbImage::from_fn(width, height, |x, y| {
            let noise = ((x * 37 + y * 61) % 23) as i32 - 11;
            Rgb([
                (190 + noise).clamp(0, 255) as u8,
                (150 + noise).clamp(0, 255) as u8,
                (120 + noise).clamp(0, 255) as u8,
            ])
        });
        let faces = [face()];
        let output = beautify(&image, &faces, 1.0);

        let region = |img: &RgbImage| {
            let mut values = Vec::new();
            for y in 44..58 {
                for x in 38..58 {
                    let p = img.get_pixel(x, y);
                    values.push(
                        0.299 * f32::from(p[0]) + 0.587 * f32::from(p[1]) + 0.114 * f32::from(p[2]),
                    );
                }
            }
            values
        };
        let before = region(&image);
        let after = region(&output);
        let mean = |values: &[f32]| values.iter().sum::<f32>() / values.len() as f32;
        let variance = |values: &[f32]| {
            let avg = mean(values);
            values
                .iter()
                .map(|value| (value - avg).powi(2))
                .sum::<f32>()
                / values.len() as f32
        };
        assert!(
            variance(&after) < variance(&before),
            "局部方差未下降：{} -> {}",
            variance(&before),
            variance(&after)
        );
        assert!(
            mean(&after) > mean(&before),
            "肤色亮度未上升：{} -> {}",
            mean(&before),
            mean(&after)
        );
    }

    #[test]
    fn zero_new_effects_are_identity_and_missing_kps_skips_eyes() {
        let image = RgbImage::from_fn(64, 48, |x, y| Rgb([(x * 3) as u8, (y * 5) as u8, 120]));
        assert_eq!(enhance_eyes(&image, &[face()], 0.0), image);
        assert_eq!(darken_background(&image, &[face()], 0.0), image);
        assert_eq!(darken_background(&image, &[], 1.0), image);
        let no_kps = Face {
            kps: [[0.0, 0.0]; 5],
            ..face()
        };
        assert_eq!(enhance_eyes(&image, &[no_kps], 1.0), image);
    }

    #[test]
    fn eyes_brighten_only_local_region_without_changing_eye_shape() {
        let image = RgbImage::from_pixel(128, 96, Rgb([80, 70, 60]));
        let faces = [face()];
        let output = enhance_eyes(&image, &faces, 1.0);
        let eye = output.get_pixel(45, 38);
        assert!(eye[0] > 80 && eye[1] > 70 && eye[2] > 60, "{eye:?}");
        assert!(eye.0.iter().all(|&channel| channel < 250), "{eye:?}");
        assert_eq!(output.get_pixel(0, 0), image.get_pixel(0, 0));
        assert_eq!(output.get_pixel(127, 95), image.get_pixel(127, 95));
    }

    #[test]
    fn background_darkens_outside_portrait_not_face_center() {
        let image = RgbImage::from_pixel(160, 120, Rgb([200, 180, 160]));
        let faces = [face()];
        let output = darken_background(&image, &faces, 1.0);
        assert_eq!(output.get_pixel(80, 45), image.get_pixel(80, 45));
        let corner = output.get_pixel(2, 2);
        assert!(
            corner[0] < 200 && corner[1] < 180 && corner[2] < 160,
            "{corner:?}"
        );
        assert!(corner[0] >= 140, "压暗应保持柔和：{corner:?}");
    }
}
