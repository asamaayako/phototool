//! Manual edits on already oriented, developed sRGB images.
use image::{RgbImage, imageops};

use crate::dodge_burn::DodgeBurn;
use crate::heal::Heal;
use crate::liquify::{Liquify, WarpedImage};
use serde::{Deserialize, Serialize};

pub(crate) const MIN_RADIUS: f32 = 0.01;
pub(crate) const MAX_RADIUS: f32 = 0.30;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Edits {
    pub adjustments: ManualAdjustments,
    pub liquify: Liquify,
    pub heal: Heal,
    pub dodge_burn: DodgeBurn,
}

impl Edits {
    pub fn is_identity(&self) -> bool {
        self.heal.is_identity() && self.is_identity_except_heal()
    }

    pub fn is_identity_except_heal(&self) -> bool {
        self.adjustments.is_identity()
            && self.liquify.is_identity()
            && self.dodge_burn.is_identity()
    }

    pub fn valid(&self) -> bool {
        self.adjustments == self.adjustments.clamped()
            && self.liquify.valid()
            && self.heal.valid()
            && self.dodge_burn.valid()
    }

    /// The thumbnail keeps this map for incremental Liquify pushes.
    pub fn warp(&self, after: RgbImage) -> WarpedImage {
        self.liquify.prepare(self.adjustments.apply(after))
    }

    /// Global adjustments (including sharpening) → Liquify → Heal → Dodge & Burn.
    pub fn render_with_count(&self, after: RgbImage) -> (RgbImage, usize) {
        let (healed, effective) = self.heal.apply_with_count(self.warp(after).into_image());
        (self.dodge_burn.apply(healed), effective)
    }

    #[cfg(test)]
    pub fn render(&self, after: RgbImage) -> RgbImage {
        self.render_with_count(after).0
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ManualAdjustments {
    pub exposure: f32,
    pub contrast: f32,
    pub saturation: f32,
    pub temperature: f32,
    pub tint: f32,
    pub sharpness: f32,
}

impl ManualAdjustments {
    pub fn clamped(self) -> Self {
        fn bounded(value: f32, min: f32, max: f32) -> f32 {
            if value.is_nan() {
                0.0
            } else {
                value.clamp(min, max)
            }
        }
        Self {
            exposure: bounded(self.exposure, -2.0, 2.0),
            contrast: bounded(self.contrast, -100.0, 100.0),
            saturation: bounded(self.saturation, -100.0, 100.0),
            temperature: bounded(self.temperature, -100.0, 100.0),
            tint: bounded(self.tint, -100.0, 100.0),
            sharpness: bounded(self.sharpness, 0.0, 100.0),
        }
    }

    pub fn is_identity(self) -> bool {
        self.clamped() == Self::default()
    }

    /// Consume the buffer so full-size jobs can edit in place. Preview callers
    /// clone the original after thumbnail on every edit to avoid accumulating edits.
    pub fn apply(self, mut image: RgbImage) -> RgbImage {
        let a = self.clamped();
        if a.is_identity() {
            return image;
        }
        // Compute exposure in linear light once per possible input value.
        let gain = a.exposure.exp2();
        let exposed: [f32; 256] = std::array::from_fn(|i| {
            let s = i as f32 / 255.0;
            let linear = if s <= 0.04045 {
                s / 12.92
            } else {
                ((s + 0.055) / 1.055).powf(2.4)
            };
            let v = linear * gain;
            255.0
                * if v <= 0.0031308 {
                    12.92 * v
                } else {
                    1.055 * v.powf(1.0 / 2.4) - 0.055
                }
        });
        let warm = a.temperature * 0.002;
        let magenta = a.tint * 0.001;
        let gains = [
            1.0 + warm + magenta,
            1.0 - 2.0 * magenta,
            1.0 - warm + magenta,
        ];
        let contrast = 1.0 + a.contrast / 100.0;
        let saturation = 1.0 + a.saturation / 100.0;
        for pixel in image.pixels_mut() {
            let rgb: [f32; 3] = std::array::from_fn(|i| {
                (exposed[pixel[i] as usize] * gains[i] - 127.5) * contrast + 127.5
            });
            let luma = 0.2126 * rgb[0] + 0.7152 * rgb[1] + 0.0722 * rgb[2];
            pixel.0 = rgb.map(|c| (luma + saturation * (c - luma)).round() as u8);
        }
        if a.sharpness > 0.0 {
            let radius = (image.width().max(image.height()) as f32 / 480.0).max(1.0);
            let blurred = imageops::fast_blur(&image, radius);
            let amount = a.sharpness / 100.0;
            for (value, low) in image.iter_mut().zip(blurred.iter()) {
                let v = *value as f32;
                *value = (v + amount * (v - *low as f32)).round() as u8;
            }
        }
        image
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgb;

    #[test]
    fn identity_is_exact_and_extreme_edits_clamp() {
        let image = RgbImage::from_fn(17, 11, |x, y| Rgb([x as u8 * 15, y as u8 * 25, 255]));
        assert_eq!(ManualAdjustments::default().apply(image.clone()), image);
        let a = ManualAdjustments {
            exposure: 5.0,
            contrast: -105.0,
            saturation: 300.0,
            temperature: -200.0,
            tint: 200.0,
            sharpness: 120.0,
        };
        let limits = ManualAdjustments {
            exposure: 2.0,
            contrast: -100.0,
            saturation: 100.0,
            temperature: -100.0,
            tint: 100.0,
            sharpness: 100.0,
        };
        assert_eq!(a.clamped(), limits);
        assert_eq!(a.apply(image.clone()), limits.apply(image));
        assert!(
            ManualAdjustments {
                exposure: f32::NAN,
                sharpness: -1.0,
                ..Default::default()
            }
            .is_identity()
        );
    }

    #[test]
    fn color_controls_have_expected_directions() {
        let apply =
            |a: ManualAdjustments, rgb| a.apply(RgbImage::from_pixel(1, 1, Rgb(rgb)))[(0, 0)].0;
        let neutral = [100; 3];
        let mut a = ManualAdjustments {
            temperature: 100.0,
            ..Default::default()
        };
        let [r, g, b] = apply(a, neutral);
        assert!(r > g && g > b);
        a.temperature = 0.0;
        a.tint = 80.0;
        let [r, g, b] = apply(a, neutral);
        assert!(r == b && r > g);
        a.tint = 0.0;
        a.exposure = 1.0;
        assert!(apply(a, neutral)[0] > 100);
        a.exposure = 0.0;
        a.contrast = 50.0;
        assert!(apply(a, neutral)[0] < 100);
        a.saturation = -100.0;
        let [r, g, b] = apply(a, [200, 40, 30]);
        assert_eq!(r, g);
        assert_eq!(g, b);
    }

    #[test]
    fn unsharp_preserves_geometry_and_strengthens_edges() {
        let a = ManualAdjustments {
            sharpness: 100.0,
            ..Default::default()
        };
        for width in [480, 1920] {
            let image = RgbImage::from_fn(width, 32, |x, _| {
                Rgb([if x < width / 2 { 80 } else { 170 }; 3])
            });
            let result = a.apply(image);
            assert_eq!(result.dimensions(), (width, 32));
            assert!(result[(width / 2 - 1, 16)][0] < 80);
            assert!(result[(width / 2, 16)][0] > 170);
        }
    }
}
