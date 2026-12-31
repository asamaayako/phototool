//! Normalized After coordinates shared by the manual brushes.
use eframe::egui::{Pos2, Rect, Vec2, pos2, vec2};
use image::math::Rect as PixelRect;
use serde::{Deserialize, Serialize};

use crate::adjust::{MAX_RADIUS, MIN_RADIUS};

// Keep the file format independent of egui's optional serialization features.
#[derive(Serialize, Deserialize)]
#[serde(remote = "Pos2", deny_unknown_fields)]
pub(crate) struct Point {
    x: f32,
    y: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Segment(
    #[serde(with = "Point")] pub Pos2,
    #[serde(with = "Point")] pub Pos2,
);

pub(crate) fn valid_settings(radius: f32, strength: f32) -> bool {
    (MIN_RADIUS..=MAX_RADIUS).contains(&radius) && (0.01..=1.0).contains(&strength)
}

impl Segment {
    pub fn new(from: Pos2, to: Pos2) -> Option<Self> {
        if !from.is_finite() || !to.is_finite() {
            return None;
        }
        let unit = Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0));
        Some(Self(unit.clamp(from), unit.clamp(to)))
    }

    pub fn valid(&self) -> bool {
        Self::new(self.0, self.1) == Some(*self)
    }

    pub fn bounds(self, size: Vec2, radius: f32) -> PixelRect {
        pixel_bounds(
            self.0.to_vec2() * size,
            self.1.to_vec2() * size,
            radius,
            size,
        )
    }

    /// Squared distance at each pixel center to the closest point on the
    /// segment. A click is a segment with identical endpoints.
    pub fn visit(self, size: Vec2, area: PixelRect, mut sample: impl FnMut(u32, u32, f32)) {
        let a = self.0.to_vec2() * size;
        let delta = self.1.to_vec2() * size - a;
        let length_sq = delta.length_sq().max(f32::EPSILON);
        for y in area.y..area.y + area.height {
            for x in area.x..area.x + area.width {
                let p = vec2(x as f32 + 0.5, y as f32 + 0.5) - a;
                let t = (p.dot(delta) / length_sq).clamp(0.0, 1.0);
                sample(x, y, (p - delta * t).length_sq());
            }
        }
    }
}

pub(crate) fn pixel_bounds(a: Vec2, b: Vec2, padding: f32, size: Vec2) -> PixelRect {
    let min = (a.min(b) - Vec2::splat(padding)).floor().min(size);
    let max = (a.max(b) + Vec2::splat(padding)).ceil().min(size);
    let (x, y) = (min.x as u32, min.y as u32);
    PixelRect {
        x,
        y,
        width: max.x as u32 - x,
        height: max.y as u32 - y,
    }
}
