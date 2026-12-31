//! Spot Healing on the final, uncropped After image. Keep only normalized
//! paths in the session. Re-select a donor at the resolution being rendered.
use eframe::egui::{Pos2, Rect, Vec2, pos2, vec2};
use image::{RgbImage, math::Rect as PixelRect};

use crate::adjust::{MAX_RADIUS, MIN_RADIUS};

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Heal {
    pub strokes: Vec<Stroke>,
}

impl Heal {
    pub fn is_identity(&self) -> bool {
        self.strokes.is_empty()
    }

    pub fn apply(&self, mut image: RgbImage) -> RgbImage {
        for stroke in &self.strokes {
            stroke.apply(&mut image);
        }
        image
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Stroke {
    segments: Vec<(Pos2, Pos2)>,
    radius: f32,
    strength: f32,
}

impl Stroke {
    pub fn new(from: Pos2, to: Pos2, radius: f32, strength: f32) -> Option<Self> {
        if !radius.is_finite() || !strength.is_finite() || radius <= 0.0 || strength <= 0.0 {
            return None;
        }
        let mut stroke = Self {
            segments: Vec::new(),
            radius: radius.clamp(MIN_RADIUS, MAX_RADIUS),
            strength: strength.min(1.0),
        };
        stroke.extend(from, to).then_some(stroke)
    }

    /// A zero-length segment is a single click. Disconnected segments allow
    /// the pointer to leave and re-enter After without painting across the gap.
    pub fn extend(&mut self, from: Pos2, to: Pos2) -> bool {
        if !from.is_finite() || !to.is_finite() {
            return false;
        }
        let unit = Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0));
        self.segments.push((unit.clamp(from), unit.clamp(to)));
        true
    }

    pub fn bounds(&self, image: &RgbImage) -> PixelRect {
        let size = vec2(image.width() as f32, image.height() as f32);
        let mut path = Rect::NOTHING;
        for &(a, b) in &self.segments {
            path.extend_with(a);
            path.extend_with(b);
        }
        let radius = (self.radius * size.max_elem()).max(1.0);
        pixel_bounds(
            path.min.to_vec2() * size,
            path.max.to_vec2() * size,
            radius + RIM,
            image,
        )
    }

    pub fn apply(&self, image: &mut RgbImage) {
        let Some(mask) = Mask::new(self, image) else {
            return;
        };
        let Some(source) = mask.donor(image) else {
            return;
        };
        let correction = boundary_correction(image, &mask.rim, source);
        let area = mask.area;
        for (row, weights) in mask.weights.chunks_exact(area.width as usize).enumerate() {
            let y = area.y + row as u32;
            for (col, &weight) in weights.iter().enumerate() {
                if weight == 0.0 {
                    continue;
                }
                let x = area.x + col as u32;
                // The donor is disjoint, so writes cannot affect later reads.
                let donor = image[shifted(x, y, source)];
                let offset = correction(x, y);
                let target = &mut image[(x, y)];
                for c in 0..3 {
                    let v = target[c] as f32;
                    let repaired = donor[c] as f32 + offset[c];
                    target[c] = (v + weight * self.strength * (repaired - v)).round() as u8;
                }
            }
        }
    }
}

// Sample just outside the painted area, including for a one-pixel brush.
const RIM: f32 = 1.5;

fn shifted(x: u32, y: u32, (dx, dy): (i64, i64)) -> (u32, u32) {
    ((i64::from(x) + dx) as u32, (i64::from(y) + dy) as u32)
}

fn pixel_bounds(a: Vec2, b: Vec2, padding: f32, image: &RgbImage) -> PixelRect {
    let min = (a.min(b) - Vec2::splat(padding)).floor();
    let max = (a.max(b) + Vec2::splat(padding)).ceil();
    let x = (min.x as u32).min(image.width());
    let y = (min.y as u32).min(image.height());
    PixelRect {
        x,
        y,
        width: (max.x as u32).min(image.width()) - x,
        height: (max.y as u32).min(image.height()) - y,
    }
}

struct Mask {
    area: PixelRect,
    candidates: Vec<(i64, i64)>,
    weights: Vec<f32>,
    rim: Vec<(u32, u32)>,
    // Inclusive row spans of the swept brush and rim, for overlap checks.
    spans: Vec<(i64, i64)>,
}

impl Mask {
    fn new(stroke: &Stroke, image: &RgbImage) -> Option<Self> {
        let area = stroke.bounds(image);
        if area.width == 0 || area.height == 0 {
            return None;
        }
        let size = vec2(image.width() as f32, image.height() as f32);
        let radius = (stroke.radius * size.max_elem()).max(1.0);
        // A wide stroke may have no room for a donor at all. Check before
        // allocating and rasterizing its distance field.
        let candidates = Self::candidates(image, area, radius);
        if candidates.is_empty() {
            return None;
        }
        let outer = radius + RIM;
        let width = area.width as usize;
        let mut weights = vec![f32::MAX; width * area.height as usize];
        // Sample the closest point on each continuous segment at pixel centers.
        // Taking the minimum distance makes overlaps within one drag paint once.
        for &(a, b) in &stroke.segments {
            let a = a.to_vec2() * size;
            let b = b.to_vec2() * size;
            let bounds = pixel_bounds(a, b, outer, image);
            let delta = b - a;
            let length_sq = delta.length_sq().max(f32::EPSILON);
            for y in bounds.y..bounds.y + bounds.height {
                let row = (y - area.y) as usize * width;
                for x in bounds.x..bounds.x + bounds.width {
                    let p = vec2(x as f32 + 0.5, y as f32 + 0.5) - a;
                    let t = (p.dot(delta) / length_sq).clamp(0.0, 1.0);
                    let d = &mut weights[row + (x - area.x) as usize];
                    *d = d.min((p - delta * t).length_sq());
                }
            }
        }
        let mut rim = Vec::new();
        let mut spans = Vec::with_capacity(area.height as usize);
        for (row, distances) in weights.chunks_exact_mut(width).enumerate() {
            let mut span = (i64::from(area.width), -1);
            for (col, d) in distances.iter_mut().enumerate() {
                if *d > outer * outer {
                    *d = 0.0;
                    continue;
                }
                span.0 = span.0.min(col as i64);
                span.1 = col as i64;
                if *d >= radius * radius {
                    rim.push((area.x + col as u32, area.y + row as u32));
                    *d = 0.0;
                } else {
                    // Full coverage in the inner half, smoothstep to zero.
                    let t = (2.0 * (1.0 - d.sqrt() / radius)).min(1.0);
                    *d = t * t * (3.0 - 2.0 * t);
                }
            }
            spans.push(span);
        }
        Some(Self {
            area,
            candidates,
            weights,
            rim,
            spans,
        })
    }

    fn overlaps(&self, dx: i64, dy: i64) -> bool {
        self.spans.iter().enumerate().any(|(row, &(left, right))| {
            let Some(&(lo, hi)) = self.spans.get((row as i64 + dy) as usize) else {
                return false;
            };
            left <= right && lo <= hi && left + dx <= hi && right + dx >= lo
        })
    }

    /// Only admit translations of the entire footprint, including its rim.
    fn candidates(image: &RgbImage, area: PixelRect, radius: f32) -> Vec<(i64, i64)> {
        let mut offsets = Vec::new();
        for scale in [1.5, 2.0, 2.5, 3.0, 3.5, 4.0] {
            let distance = radius * scale + 2.0 * RIM;
            for i in 0..16 {
                let (sin, cos) = (i as f32 * std::f32::consts::FRAC_PI_8).sin_cos();
                let dx = (cos * distance).round() as i64;
                let dy = (sin * distance).round() as i64;
                let x = i64::from(area.x) + dx;
                let y = i64::from(area.y) + dy;
                if (0..=i64::from(image.width() - area.width)).contains(&x)
                    && (0..=i64::from(image.height() - area.height)).contains(&y)
                {
                    offsets.push((dx, dy));
                }
            }
        }
        offsets
    }

    /// Search in a fixed order, preferring the nearer ring on ties.
    fn donor(&self, image: &RgbImage) -> Option<(i64, i64)> {
        if self.rim.is_empty() {
            return None;
        }
        let mut best = None;
        let mut best_error = u64::MAX;
        for &(dx, dy) in &self.candidates {
            if self.overlaps(dx, dy) {
                continue;
            }
            let mut error = 0;
            for &(px, py) in &self.rim {
                let a = image[(px, py)];
                let b = image[shifted(px, py, (dx, dy))];
                for c in 0..3 {
                    error += u64::from(a[c].abs_diff(b[c])).pow(2);
                }
                if error >= best_error {
                    break;
                }
            }
            if error < best_error {
                best = Some((dx, dy));
                best_error = error;
            }
        }
        best
    }
}

/// Fit the low-frequency target-minus-donor color difference on the rim
/// with a plane per channel. This transfers texture intact, while matching
/// the target's local lighting and gradient without sampling the blemish.
fn boundary_correction(
    image: &RgbImage,
    rim: &[(u32, u32)],
    source: (i64, i64),
) -> impl Fn(u32, u32) -> [f32; 3] + use<> {
    let n = rim.len() as f64;
    let cx = rim.iter().map(|&(x, _)| f64::from(x)).sum::<f64>() / n;
    let cy = rim.iter().map(|&(_, y)| f64::from(y)).sum::<f64>() / n;
    let mut mean = [0.0; 3];
    let mut sx = [0.0; 3];
    let mut sy = [0.0; 3];
    // A small diagonal regularizer keeps the fit defined on thin images.
    let (mut xx, mut xy, mut yy) = (1.0, 0.0, 1.0);
    for &(x, y) in rim {
        let u = f64::from(x) - cx;
        let v = f64::from(y) - cy;
        xx += u * u;
        xy += u * v;
        yy += v * v;
        let a = image[(x, y)];
        let b = image[shifted(x, y, source)];
        for c in 0..3 {
            let diff = f64::from(a[c]) - f64::from(b[c]);
            mean[c] += diff;
            sx[c] += u * diff;
            sy[c] += v * diff;
        }
    }
    let det = (xx * yy - xy * xy).max(1.0);
    for c in 0..3 {
        mean[c] /= n;
        let dx = (yy * sx[c] - xy * sy[c]) / det;
        sy[c] = (xx * sy[c] - xy * sx[c]) / det;
        sx[c] = dx;
    }
    move |x, y| {
        let u = f64::from(x) - cx;
        let v = f64::from(y) - cy;
        std::array::from_fn(|c| (mean[c] + sx[c] * u + sy[c] * v) as f32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Edits;
    use image::Rgb;

    fn spot(x: u32, y: u32) -> Stroke {
        let point = pos2((x as f32 + 0.5) / 201.0, (y as f32 + 0.5) / 121.0);
        Stroke::new(point, point, 8.0 / 201.0, 1.0).unwrap()
    }

    #[test]
    fn identity_reuses_the_buffer_and_invalid_inputs_are_ignored() {
        let image = RgbImage::from_pixel(37, 23, Rgb([20, 80, 140]));
        let ptr = image.as_ptr();
        let result = Edits::default().render(image);
        assert_eq!(result.as_ptr(), ptr);
        assert!(result.pixels().all(|p| p.0 == [20, 80, 140]));
        let p = pos2(0.5, 0.5);
        for bad in [0.0, -1.0, f32::NAN, f32::NEG_INFINITY, f32::INFINITY] {
            assert!(Stroke::new(p, p, bad, 1.0).is_none());
            assert!(Stroke::new(p, p, 0.05, bad).is_none());
        }
        let mut stroke = spot(100, 60);
        for bad in [pos2(f32::NAN, 0.0), pos2(0.5, f32::INFINITY)] {
            assert!(Stroke::new(bad, p, 0.05, 1.0).is_none());
            assert!(!stroke.extend(p, bad));
        }
        assert_eq!(stroke, spot(100, 60));
        let clamped = Stroke::new(p, p, 5.0, 3.0).unwrap();
        assert_eq!((clamped.radius, clamped.strength), (MAX_RADIUS, 1.0));
    }

    #[test]
    fn dark_spot_on_textured_gradient_is_repaired_with_a_soft_local_boundary() {
        let clean = RgbImage::from_fn(201, 121, |x, y| {
            let grain = ((x + y) % 2) as u8 * 10;
            Rgb([35 + x as u8 + grain, 60 + y as u8 + grain, 120 + grain])
        });
        let mut image = clean.clone();
        for x in 97..=103 {
            for y in 57..=63 {
                image[(x, y)] = Rgb([3; 3]);
            }
        }
        let center = pos2(0.5, 0.5);
        let stroke = Stroke::new(center, center, 12.0 / 201.0, 1.0).unwrap();
        stroke.apply(&mut image);
        for (x, y, pixel) in image.enumerate_pixels() {
            let distance = vec2(x as f32 - 100.0, y as f32 - 60.0).length();
            let expected = clean[(x, y)];
            if distance >= 12.0 {
                assert_eq!(*pixel, expected, "outside at {x},{y}");
            } else {
                let tolerance = if distance >= 11.0 { 2 } else { 12 };
                for c in 0..3 {
                    assert!(
                        pixel[c].abs_diff(expected[c]) <= tolerance,
                        "{x},{y}: {pixel:?}"
                    );
                }
            }
        }
        assert!(image[(100, 60)][2].abs_diff(image[(101, 60)][2]) >= 9);
    }

    #[test]
    fn donor_is_in_bounds_disjoint_and_matches_the_rim_even_when_farther_away() {
        let mut image = RgbImage::from_pixel(201, 121, Rgb([75; 3]));
        let stroke = spot(100, 60);
        let mask = Mask::new(&stroke, &image).unwrap();
        for &(x, y) in &mask.rim {
            let color = Rgb([x as u8, y as u8, 210]);
            image[(x, y)] = color;
            image[(x + 27, y)] = color;
        }
        for (i, &weight) in mask.weights.iter().enumerate() {
            if weight > 0.0 {
                let x = mask.area.x + i as u32 % mask.area.width;
                let y = mask.area.y + i as u32 / mask.area.width;
                image[(x, y)] = Rgb([0; 3]);
                image[(x + 27, y)] = Rgb([160; 3]);
            }
        }
        let offset = mask.donor(&image).unwrap();
        assert_eq!(offset, (27, 0));
        for y in mask.area.y..mask.area.y + mask.area.height {
            for x in mask.area.x..mask.area.x + mask.area.width {
                let (sx, sy) = shifted(x, y, offset);
                assert!(sx < image.width() && sy < image.height());
                assert_ne!(image[(sx, sy)], Rgb([0; 3]));
            }
        }
        stroke.apply(&mut image);
        assert_eq!(image[(100, 60)], Rgb([160; 3]));
    }

    #[test]
    fn overlapping_donors_are_rejected_even_when_their_bounds_fit() {
        let mut image = RgbImage::from_pixel(101, 101, Rgb([160; 3]));
        image[(50, 50)] = Rgb([0; 3]);
        let p = pos2(0.5, 0.5);
        let stroke = Stroke::new(p, p, 21.0 / 101.0, 1.0).unwrap();
        let mask = Mask::new(&stroke, &image).unwrap();
        assert!(!mask.candidates.is_empty());
        assert!(mask.donor(&image).is_none());
        let original = image.clone();
        stroke.apply(&mut image);
        assert_eq!(image, original);
    }

    #[test]
    fn fast_drag_and_retracing_have_continuous_single_strength_coverage() {
        let a = pos2(0.4, 0.5);
        let b = pos2(0.6, 0.5);
        let mut stroke = Stroke::new(a, b, 0.05, 0.5).unwrap();
        stroke.extend(b, a);
        let mut image = RgbImage::from_pixel(201, 121, Rgb([180; 3]));
        for x in 80..=120 {
            image[(x, 60)] = Rgb([20; 3]);
        }
        stroke.apply(&mut image);
        for x in 80..=120 {
            assert_eq!(image[(x, 60)], Rgb([100; 3]));
        }
    }

    #[test]
    fn replay_is_deterministic_and_samples_the_previously_healed_result() {
        let clean = RgbImage::from_pixel(201, 121, Rgb([180; 3]));
        let second = spot(100, 60);
        let donor = Mask::new(&second, &clean).unwrap().donor(&clean).unwrap();
        let (sx, sy) = shifted(100, 60, donor);
        let first = spot(sx, sy);
        let mut image = clean.clone();
        image[(sx, sy)] = Rgb([10; 3]);
        image[(100, 60)] = Rgb([20; 3]);
        let mut heal = Heal {
            strokes: vec![first, second],
        };
        let forward = heal.apply(image.clone());
        assert_eq!(forward, clean);
        assert_eq!(forward, heal.apply(image.clone()));
        heal.strokes.reverse();
        assert_eq!(heal.apply(image)[(100, 60)], Rgb([10; 3]));
    }

    #[test]
    fn clipped_corner_thin_empty_and_no_donor_are_safe() {
        for (uv, corner) in [(pos2(-100.0, -1.0), (0, 0)), (pos2(3.0, 5.0), (200, 120))] {
            let mut image = RgbImage::from_pixel(201, 121, Rgb([175; 3]));
            image[corner] = Rgb([0; 3]);
            let stroke = Stroke::new(uv, uv, 0.05, 1.0).unwrap();
            let mask = Mask::new(&stroke, &image).unwrap();
            assert!(mask.weights.iter().all(|w| (0.0..=1.0).contains(w)));
            stroke.apply(&mut image);
            assert_eq!(image[corner], Rgb([175; 3]));
        }
        let p = pos2(0.5, 0.5);
        let stroke = Stroke::new(p, p, MAX_RADIUS, 1.0).unwrap();
        for (w, h) in [
            (0, 0),
            (0, 9),
            (10, 0),
            (1, 1),
            (1, 137),
            (201, 1),
            (31, 31),
        ] {
            let original = RgbImage::from_fn(w, h, |x, y| Rgb([x as u8, y as u8, 0]));
            let mut image = original.clone();
            stroke.apply(&mut image);
            assert_eq!(image, original);
        }
    }
}
