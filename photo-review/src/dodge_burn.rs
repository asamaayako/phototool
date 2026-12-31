//! Local tone adjustments, always applied after healing. One drag contributes
//! only its maximum coverage at each pixel, independent of pointer event rate.
use eframe::egui::{Vec2, vec2};
use image::{RgbImage, math::Rect};
use serde::{Deserialize, Serialize};

use crate::brush::{Segment, pixel_bounds, valid_settings};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Tone {
    #[default]
    Dodge,
    Burn,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Stroke {
    pub segments: Vec<Segment>,
    pub tone: Tone,
    pub radius: f32,
    pub strength: f32,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DodgeBurn {
    pub strokes: Vec<Stroke>,
}

impl Stroke {
    fn valid(&self) -> bool {
        valid_settings(self.radius, self.strength)
            && !self.segments.is_empty()
            && self.segments.iter().all(Segment::valid)
    }

    fn radius_px(&self, size: Vec2) -> f32 {
        self.radius * size.max_elem()
    }

    pub fn bounds(&self, image: &RgbImage) -> Rect {
        let size = vec2(image.width() as f32, image.height() as f32);
        let mut path = eframe::egui::Rect::NOTHING;
        for &Segment(from, to) in &self.segments {
            path.extend_with(from);
            path.extend_with(to);
        }
        pixel_bounds(
            path.min.to_vec2() * size,
            path.max.to_vec2() * size,
            self.radius_px(size),
            size,
        )
    }
}

fn intersect(a: Rect, b: Rect) -> Option<Rect> {
    let x = a.x.max(b.x);
    let y = a.y.max(b.y);
    let width = (a.x + a.width).min(b.x + b.width).saturating_sub(x);
    let height = (a.y + a.height).min(b.y + b.height).saturating_sub(y);
    (width > 0 && height > 0).then_some(Rect {
        x,
        y,
        width,
        height,
    })
}

impl DodgeBurn {
    pub fn is_identity(&self) -> bool {
        self.strokes.is_empty()
    }

    pub fn valid(&self) -> bool {
        self.strokes.iter().all(Stroke::valid)
    }

    pub fn apply(&self, mut image: RgbImage) -> RgbImage {
        let area = Rect {
            x: 0,
            y: 0,
            width: image.width(),
            height: image.height(),
        };
        self.apply_region(&mut image, area);
        image
    }

    /// The input in 'area' must be the unmodified Heal result. The same pass
    /// serves both thumbnail patches and full-resolution jobs. Bound scratch
    /// memory by rendering the latter in strips, even for long diagonal drags.
    pub fn apply_region(&self, image: &mut RgbImage, area: Rect) {
        if self.is_identity() || area.width == 0 || area.height == 0 {
            return;
        }
        let size = vec2(image.width() as f32, image.height() as f32);
        let width = area.width as usize;
        let mut levels = vec![0.0_f32; width * area.height.min(128) as usize];
        let mut mask = vec![0.0_f32; levels.len()];
        for y in (area.y..area.y + area.height).step_by(128) {
            let strip = Rect {
                y,
                height: (area.y + area.height - y).min(128),
                ..area
            };
            let index = |x, y| (y - strip.y) as usize * width + (x - strip.x) as usize;
            levels.fill(0.0);
            for stroke in &self.strokes {
                let radius = stroke.radius_px(size);
                let mut start = levels.len();
                let mut end = 0;
                for &segment in &stroke.segments {
                    let Some(bounds) = intersect(strip, segment.bounds(size, radius)) else {
                        continue;
                    };
                    start = start.min(index(bounds.x, bounds.y));
                    end = end.max(index(bounds.x + bounds.width, bounds.y + bounds.height - 1));
                    segment.visit(size, bounds, |x, y, d2| {
                        // Zero slope at both center and rim.
                        let t = (1.0 - d2 / (radius * radius)).max(0.0);
                        let w = &mut mask[index(x, y)];
                        *w = w.max(t * t);
                    });
                }
                let amount = match stroke.tone {
                    Tone::Dodge => stroke.strength,
                    Tone::Burn => -stroke.strength,
                };
                for i in start..end {
                    levels[i] = (levels[i] + amount * mask[i]).clamp(-2.0, 2.0);
                    mask[i] = 0.0;
                }
            }
            for row in 0..strip.height {
                for col in 0..strip.width {
                    let (x, y) = (strip.x + col, strip.y + row);
                    let level = levels[index(x, y)];
                    if level == 0.0 {
                        continue;
                    }
                    // Scale c/(255-c) by 2^level, preserving black and white.
                    // Gain stays in [1/4, 4], so the denominator is positive.
                    let gain = level.exp2();
                    let pixel = &mut image[(x, y)];
                    pixel.0 = pixel.0.map(|c| {
                        let v = c as f32;
                        (255.0 * gain * v / (255.0 + v * (gain - 1.0)))
                            .round()
                            .clamp(0.0, 255.0) as u8
                    });
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::pos2;
    use image::Rgb;

    fn spot(tone: Tone) -> Stroke {
        let center = pos2(0.5, 0.5);
        Stroke {
            segments: vec![Segment(center, center)],
            tone,
            radius: 10.0 / 201.0,
            strength: 0.5,
        }
    }

    #[test]
    fn feather_is_circular_bounded_and_exact_outside() {
        let base = RgbImage::from_pixel(201, 81, Rgb([0, 127, 255]));
        assert_eq!(DodgeBurn::default().apply(base.clone()), base);
        for tone in [Tone::Dodge, Tone::Burn] {
            let edits = DodgeBurn {
                strokes: vec![spot(tone)],
            };
            let out = edits.apply(base.clone());
            let center = out[(100, 40)][1];
            let edge = out[(107, 40)][1];
            assert_eq!(edge, out[(100, 47)][1]);
            match tone {
                Tone::Dodge => assert!(center > edge && edge > 127),
                Tone::Burn => assert!(center < edge && edge < 127),
            }
            for (x, y, p) in out.enumerate_pixels() {
                assert_eq!((p[0], p[2]), (0, 255));
                if x.abs_diff(100).pow(2) + y.abs_diff(40).pow(2) >= 100 {
                    assert_eq!(*p, base[(x, y)]);
                }
            }
            let stack = |n| {
                DodgeBurn {
                    strokes: vec![spot(tone); n],
                }
                .apply(base.clone())[(100, 40)][1]
            };
            assert_ne!(stack(2), center);
            assert_eq!(stack(4), stack(100));
            assert!((20..235).contains(&stack(100)));
        }
    }

    #[test]
    fn small_images_do_not_extend_the_brush_past_its_fractional_radius() {
        let mut stroke = spot(Tone::Burn);
        stroke.radius = 0.05;
        let edits = DodgeBurn {
            strokes: vec![stroke],
        };
        let base = RgbImage::from_pixel(8, 4, Rgb([128; 3]));
        // The center falls between four pixels, all farther than 0.4 px.
        assert_eq!(edits.apply(base.clone()), base);
        assert_eq!(edits.apply(RgbImage::new(0, 0)).dimensions(), (0, 0));
    }

    #[test]
    fn paths_cross_strips_and_retrace_once_per_stroke_at_any_scale() {
        let mut stroke = spot(Tone::Dodge);
        let a = pos2(0.0, 0.0);
        let b = pos2(1.0, 1.0);
        stroke.segments = vec![Segment(a, b), Segment(b, a)];
        let mut edits = DodgeBurn {
            strokes: vec![stroke],
        };
        for side in [201, 603] {
            let base = RgbImage::from_pixel(side, side, Rgb([127; 3]));
            let result = edits.apply(base.clone());
            for i in 0..side {
                assert_eq!(result[(i, i)], Rgb([149; 3]));
            }
            let mut patch = base.clone();
            edits.apply_region(
                &mut patch,
                Rect {
                    x: 97,
                    y: 100,
                    width: 60,
                    height: 50,
                },
            );
            for y in 100..150 {
                for x in 97..157 {
                    assert_eq!(patch[(x, y)], result[(x, y)]);
                }
            }
            assert_eq!(patch[(96, 96)], base[(96, 96)]);
        }
        edits.strokes[0].radius = f32::NAN;
        assert!(!edits.valid());
        assert!(Segment::new(a, pos2(f32::INFINITY, 0.0)).is_none());
    }
}
