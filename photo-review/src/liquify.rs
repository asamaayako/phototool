//! Manual push brush. A session stores only normalized pointer segments, grouped
//! by drag. The inverse map lives only on the current thumbnail or in a worker.
use eframe::egui::{Pos2, Rect, Vec2, pos2, vec2};
use image::{RgbImage, imageops};

use crate::adjust::{MAX_RADIUS, MIN_RADIUS};
use crate::brush::{Point, Segment, valid_settings};
use serde::{Deserialize, Serialize};

const GRID_SIDE: f32 = 512.0;

/// Positions are UVs on the uncropped after image. Radius is a fraction of
/// its long edge, so the brush stays circular on non-square images.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Push {
    #[serde(with = "Point")]
    from: Pos2,
    #[serde(with = "Point")]
    to: Pos2,
    radius: f32,
    strength: f32,
}

impl Push {
    pub fn new(from: Pos2, to: Pos2, radius: f32, strength: f32) -> Option<Self> {
        if !from.is_finite() || !to.is_finite() || !radius.is_finite() || !strength.is_finite() {
            return None;
        }
        let unit = Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0));
        let (from, to) = (unit.clamp(from), unit.clamp(to));
        (from != to && radius > 0.0 && strength > 0.0).then_some(Self {
            from,
            to,
            radius: radius.clamp(MIN_RADIUS, MAX_RADIUS),
            strength: strength.min(1.0),
        })
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Liquify {
    strokes: Vec<Vec<Push>>,
}

impl Liquify {
    pub fn stroke_count(&self) -> usize {
        self.strokes.len()
    }

    pub fn is_identity(&self) -> bool {
        self.strokes.is_empty()
    }

    pub fn valid(&self) -> bool {
        self.strokes.iter().all(|stroke| {
            !stroke.is_empty()
                && stroke.iter().all(|p| {
                    valid_settings(p.radius, p.strength)
                        && p.from != p.to
                        && Segment(p.from, p.to).valid()
                })
        })
    }

    pub fn push(&mut self, push: Push, start: bool) {
        if !start && let Some(stroke) = self.strokes.last_mut() {
            stroke.push(push);
        } else {
            self.strokes.push(vec![push]);
        }
    }

    pub fn undo(&mut self) {
        self.strokes.pop();
    }

    pub fn prepare(&self, base: RgbImage) -> WarpedImage {
        let size = vec2(base.width() as f32, base.height() as f32);
        let scale = GRID_SIDE / size.max_elem().max(1.0);
        let mut image = WarpedImage {
            base,
            scale,
            extent: size * scale,
            offsets: Vec::new(),
            bounds: Rect::NOTHING,
        };
        for &push in self.strokes.iter().flatten() {
            image.append(push);
        }
        image
    }
}

/// Backward displacement in grid units. Compose pushes here instead of
/// repeatedly interpolating the image (which would blur earlier strokes).
pub(crate) struct WarpedImage {
    base: RgbImage,
    scale: f32,
    extent: Vec2,
    offsets: Vec<Vec2>,
    bounds: Rect,
}

impl WarpedImage {
    /// Slider changes replace the source pixels without changing geometry.
    pub fn replace_base(&mut self, base: RgbImage) {
        debug_assert_eq!(base.dimensions(), self.base.dimensions());
        self.base = base;
    }

    fn stride(&self) -> usize {
        self.extent.x.ceil() as usize + 1
    }

    /// Interpolate the prior inverse map, including the last row and column.
    fn offset(&self, point: Vec2) -> Vec2 {
        let p = point.clamp(Vec2::ZERO, self.extent.ceil());
        let stride = self.stride();
        let x = (p.x as usize).min(stride - 2);
        let y = (p.y as usize).min(self.extent.y.ceil() as usize - 1);
        let u = p.x - x as f32;
        let v = p.y - y as f32;
        let row = |i| self.offsets[i] * (1.0 - u) + self.offsets[i + 1] * u;
        let i = y * stride + x;
        row(i) * (1.0 - v) + row(i + stride) * v
    }

    fn dab(&mut self, center: Vec2, delta: Vec2, radius: f32) {
        let min = (center - Vec2::splat(radius)).ceil().max(Vec2::ZERO);
        let max = (center + Vec2::splat(radius))
            .floor()
            .min(self.extent.ceil());
        let stride = self.stride();
        // Work against the direction of motion on both axes. The four nodes
        // sampled upstream are then still from the previous map, even in place.
        for row in min.y as usize..=max.y as usize {
            let y = if delta.y > 0.0 {
                (min.y + max.y) as usize - row
            } else {
                row
            };
            for col in min.x as usize..=max.x as usize {
                let x = if delta.x > 0.0 {
                    (min.x + max.x) as usize - col
                } else {
                    col
                };
                let p = vec2(x as f32, y as f32);
                let t = 1.0 - (p - center).length_sq() / (radius * radius);
                if t > 0.0 {
                    // (1 - d²/r²)² has zero slope at the center and rim.
                    let back = -delta * (t * t);
                    let displacement = back + self.offset(p + back);
                    self.offsets[y * stride + x] = displacement.clamp(-self.extent, self.extent);
                }
            }
        }
    }

    /// Subdivide even a fast drag into short overlapping pushes. Each step is
    /// at most 1/4 of the support radius, keeping the inverse map smooth.
    pub fn append(&mut self, push: Push) -> Rect {
        if self.extent.min_elem() <= 0.0 {
            return Rect::NOTHING;
        }
        if self.offsets.is_empty() {
            self.offsets.resize(
                self.stride() * (self.extent.y.ceil() as usize + 1),
                Vec2::ZERO,
            );
        }
        let from = push.from.to_vec2() * self.extent;
        let to = push.to.to_vec2() * self.extent;
        let radius = push.radius * GRID_SIDE;
        // Leave one cell diagonal for interpolation so even a high-resolution
        // destination never changes outside the swept brush.
        let support = radius - std::f32::consts::SQRT_2;
        let steps = ((to - from).length() * 4.0 / support).ceil().max(1.0) as usize;
        let step = (to - from) / steps as f32;
        for i in 0..steps {
            self.dab(
                from + step * (i as f32 + 0.5),
                step * push.strength,
                support,
            );
        }
        let area = Rect::from_two_pos(from.to_pos2(), to.to_pos2()).expand(radius);
        self.bounds = self.bounds.union(area);
        area
    }

    fn pixel_bounds(&self, area: Rect) -> (u32, u32, u32, u32) {
        let (w, h) = self.base.dimensions();
        if w == 0 || h == 0 {
            return (0, 0, 0, 0);
        }
        let min = (area.min.to_vec2() / self.scale).floor().max(Vec2::ZERO);
        let max = (area.max.to_vec2() / self.scale)
            .ceil()
            .min(vec2(w as f32, h as f32));
        (min.x as u32, min.y as u32, max.x as u32, max.y as u32)
    }

    fn sample(&self, x: u32, y: u32) -> image::Rgb<u8> {
        let p = vec2(x as f32, y as f32);
        let offset = self.offset((p + Vec2::splat(0.5)) * self.scale);
        if offset == Vec2::ZERO {
            return self.base[(x, y)];
        }
        let (w, h) = self.base.dimensions();
        let last = vec2((w - 1) as f32, (h - 1) as f32);
        let src = (p + offset / self.scale).clamp(Vec2::ZERO, last);
        imageops::interpolate_bilinear(&self.base, src.x, src.y)
            .unwrap_or_else(|| self.base[(x, y)])
    }

    /// Render the union of the areas returned by a batch of `append` calls.
    pub fn patch(&self, area: Rect) -> ([usize; 2], RgbImage) {
        let (x0, y0, x1, y1) = self.pixel_bounds(area);
        let patch = RgbImage::from_fn(x1 - x0, y1 - y0, |x, y| self.sample(x0 + x, y0 + y));
        ([x0 as usize, y0 as usize], patch)
    }

    pub fn render(&self) -> RgbImage {
        let mut result = self.base.clone();
        if !self.offsets.is_empty() {
            let (x0, y0, x1, y1) = self.pixel_bounds(self.bounds);
            for y in y0..y1 {
                for x in x0..x1 {
                    result[(x, y)] = self.sample(x, y);
                }
            }
        }
        result
    }

    pub fn into_image(self) -> RgbImage {
        if self.offsets.is_empty() {
            self.base
        } else {
            self.render()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgb;

    fn ramp(w: u32, h: u32) -> RgbImage {
        RgbImage::from_fn(w, h, |x, y| {
            Rgb([
                ((x as f32 + 0.5) * 255.0 / w as f32).round() as u8,
                ((y as f32 + 0.5) * 255.0 / h as f32).round() as u8,
                90,
            ])
        })
    }

    fn right() -> Push {
        Push::new(pos2(0.5, 0.5), pos2(0.56, 0.5), 0.15, 0.85).unwrap()
    }

    #[test]
    fn identity_reuses_exact_pixels_and_invalid_or_empty_pushes_are_ignored() {
        let image = ramp(201, 101);
        let ptr = image.as_ptr();
        let result = Liquify::default().prepare(image).into_image();
        assert_eq!(ptr, result.as_ptr());
        assert_eq!(result, ramp(201, 101));
        let p = pos2(0.1, 0.2);
        assert!(Push::new(p, p, 0.2, 1.0).is_none());
        assert!(Push::new(p, Pos2::ZERO, 0.0, 1.0).is_none());
        assert!(Push::new(p, Pos2::ZERO, 0.1, 0.0).is_none());
        assert!(Push::new(p, Pos2::ZERO, f32::NAN, 1.0).is_none());
        assert!(Push::new(p, Pos2::ZERO, 0.1, f32::INFINITY).is_none());
        assert!(Push::new(pos2(f32::NAN, 0.1), p, 0.1, 1.0).is_none());
    }

    #[test]
    fn right_push_moves_a_marker_with_smooth_falloff_and_exact_local_support() {
        let mut image = ramp(201, 101);
        image[(100, 50)][2] = 255;
        let mut liquify = Liquify::default();
        liquify.push(right(), true);
        let result = liquify.prepare(image.clone()).into_image();
        let peak = (0..201).max_by_key(|&x| result[(x, 50)][2]).unwrap();
        assert!((108..=112).contains(&peak));
        let shift = |y| image[(106, y)][0] - result[(106, y)][0];
        assert!(shift(50) > shift(65) && shift(65) > shift(76));
        for (x, y, pixel) in image.enumerate_pixels() {
            let p = vec2(x as f32, y as f32);
            let nearest = vec2(p.x.clamp(100.0, 100.0 + 0.06 * 201.0), 50.0);
            if (p - nearest).length() >= 0.15 * 201.0 {
                assert_eq!(*pixel, result[(x, y)], "{x}, {y}");
            }
        }
    }

    #[test]
    fn normalized_multi_stroke_positions_match_at_corresponding_pixel_centers() {
        let mut liquify = Liquify::default();
        liquify.push(right(), true);
        liquify.push(
            Push::new(pos2(0.57, 0.5), pos2(0.52, 0.38), 0.12, 0.7).unwrap(),
            true,
        );
        let preview = liquify.prepare(ramp(160, 90)).into_image();
        let full = liquify.prepare(ramp(480, 270)).into_image();
        assert!(preview[(85, 37)][1] > ramp(160, 90)[(85, 37)][1] + 5);
        for (x, y, pixel) in preview.enumerate_pixels() {
            let large = full[(3 * x + 1, 3 * y + 1)];
            for c in 0..3 {
                assert!(
                    pixel[c].abs_diff(large[c]) <= 1,
                    "{x}, {y}: {pixel:?} {large:?}"
                );
            }
        }
    }

    #[test]
    fn incremental_patches_match_full_replay_and_undo_removes_a_whole_drag() {
        let original = ramp(237, 161);
        let mut displayed = original.clone();
        let mut liquify = Liquify::default();
        let mut preview = liquify.prepare(original.clone());
        let mut first = None;
        for (i, push) in [
            right(),
            Push::new(pos2(0.35, 0.6), pos2(0.6, 0.4), 0.09, 0.5).unwrap(),
            Push::new(pos2(0.6, 0.4), pos2(0.62, 0.6), 0.09, 0.5).unwrap(),
        ]
        .into_iter()
        .enumerate()
        {
            let area = preview.append(push);
            let ([x, y], patch) = preview.patch(area);
            assert!(patch.width() < original.width());
            imageops::replace(&mut displayed, &patch, x as i64, y as i64);
            liquify.push(push, i < 2);
            assert_eq!(displayed, liquify.prepare(original.clone()).into_image());
            first.get_or_insert_with(|| displayed.clone());
        }
        liquify.undo();
        assert_eq!(
            liquify.prepare(original.clone()).into_image(),
            first.unwrap()
        );
        liquify.undo();
        assert!(liquify.is_identity());
    }

    #[test]
    fn boundary_pushes_are_finite_and_clamped_even_on_thin_images() {
        let mut liquify = Liquify::default();
        for p in [
            pos2(-0.1, 0.0),
            pos2(1.0, 1.0),
            pos2(0.0, 1.0),
            pos2(1.1, 0.0),
        ] {
            liquify.push(Push::new(p, pos2(0.5, 0.5), 0.045, 3.0).unwrap(), true);
        }
        for (w, h) in [(0, 0), (1, 1), (1, 5000), (97, 1), (99, 137)] {
            let base = RgbImage::from_pixel(w, h, Rgb([230, 130, 80]));
            let warped = liquify.prepare(base.clone());
            assert!(warped.offsets.iter().all(|offset| offset.is_finite()
                && offset.x.abs() <= warped.extent.x
                && offset.y.abs() <= warped.extent.y));
            assert_eq!(warped.into_image(), base);
        }
    }
}
