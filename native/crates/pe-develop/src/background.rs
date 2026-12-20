//! Background removal and replacement behind the AI selection of the subject: the parameter part
//! of `src/modules/develop/pipeline/background.ts` and `params.ts`. The per-pixel maths lives in
//! cpu/background.rs and shaders/background.wgsl.
//!
//! The selection gives a coverage `a` per pixel (1 = subject, 0 = background, in between along
//! soft edges such as hair). A pixel on a soft edge mixes the subject's colour with the old
//! background's, so simply blending in a new background would leave a fringe of the old one. The
//! stage therefore estimates the old background behind every pixel (a blur of the background
//! only, weighted by (1 − a)^4 so pixels that are partly subject barely count: "normalised
//! convolution") and takes it out, in linear light:
//!
//! ```text
//! subject part = clamp(image − (1 − a) × old background, 0, a)
//! result       = subject part + (1 − a) × new background
//! ```
//!
//! "Remove" returns the subject part divided by `a` (its own colour) with `a` as alpha. The stage
//! runs after every other one, so vignette and grain do not touch the new background and the
//! transparency is exact.

use std::sync::Arc;

use crate::color::{apply_mat3, conversion_matrix, decode, ColorSpace, Vec3};
use crate::masks::{AiPlanes, MaskPlane};
use crate::settings::{is_hex_color, Background, BackgroundMode};

/// How strongly the background estimate prefers pure background: weight = (1 − a)^power.
pub const BACKGROUND_WEIGHT_POWER: f64 = 4.0;
/// Weight of a pixel's own colour in its background estimate. Where no background is near
/// (inside the subject) the estimate becomes the pixel itself, which makes the stage a plain
/// blend there.
pub const OWN_WEIGHT: f64 = 0.02;
/// Below this coverage a removed pixel is treated as fully background: black and (almost)
/// transparent, so nothing of the old background is left in the file.
pub const MIN_COVERAGE: f64 = 1e-3;

/// What replaces the background. The values are the mode ids of the shaders
/// (`BACKGROUND_MODE_IDS`; 0 is "keep", which needs no stage).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum Replacement {
    /// Transparency.
    Remove = 1,
    /// A plain colour.
    Color = 2,
    /// The old background, blurred.
    Blur = 3,
}

/// Renderer parameters of a background replacement (the `bg*` fields of `RenderParams`).
#[derive(Clone, Debug)]
pub struct BackgroundParams {
    pub replacement: Replacement,
    /// Coverage of the subject over the uncropped source.
    pub subject: Arc<MaskPlane>,
    /// The colour of `Color`, linear working space.
    pub color: Vec3,
    /// Reach (rendered pixels) of the old-background estimate taken out of soft edges.
    pub edge_sigma: f64,
    /// Blur (rendered pixels) of the background in `Blur` mode.
    pub blur_sigma: f64,
}

impl BackgroundParams {
    /// The parameters of validated settings; None when the background is kept or while the
    /// subject's AI plane is missing (the caller then reports the target as pending). `long_side`
    /// is the full-size long side, `scale` the rendered size relative to it.
    pub fn new(bg: &Background, ai: &AiPlanes, long_side: f64, scale: f64) -> Option<Self> {
        let replacement = match bg.mode {
            BackgroundMode::Keep | BackgroundMode::Unknown => return None,
            BackgroundMode::Remove => Replacement::Remove,
            BackgroundMode::Color => Replacement::Color,
            BackgroundMode::Blur => Replacement::Blur,
        };
        Some(BackgroundParams {
            replacement,
            subject: ai.get(&bg.subject)?.clone(),
            color: hex_to_working(&bg.color),
            // About the width of the soft edges of AI selections.
            edge_sigma: (long_side * scale * 0.02).max(1.0),
            blur_sigma: (long_side * scale * (0.002 + (bg.blur / 100.0) * 0.03)).max(1.0),
        })
    }
}

/// Linear working-space colour of an sRGB "#rrggbb" string; black when it is not one
/// (`hexToWorking`).
pub fn hex_to_working(hex: &str) -> Vec3 {
    if !is_hex_color(hex) {
        return [0.0; 3];
    }
    let channel = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).map_or(0.0, |v| decode(v as f64 / 255.0));
    apply_mat3(&conversion_matrix(ColorSpace::Srgb, ColorSpace::Rec2020), [channel(1), channel(3), channel(5)])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours_are_read_like_the_web_app() {
        assert_eq!(hex_to_working("#000000"), [0.0; 3]);
        assert_eq!(hex_to_working("#00000"), [0.0; 3]);
        assert_eq!(hex_to_working("red"), [0.0; 3]);
        let white = hex_to_working("#FfFfFf");
        assert!(white.iter().all(|&c| (c - 1.0).abs() < 1e-12), "{white:?}");
        let red = hex_to_working("#ff0000");
        assert!(red[0] > 0.6 && red[1] > 0.0 && red[2] > 0.0, "sRGB red lies inside Rec.2020: {red:?}");
    }

    #[test]
    fn the_stage_waits_for_its_plane() {
        let mut ai = AiPlanes::default();
        let blur = Background { mode: BackgroundMode::Blur, blur: 100.0, ..Background::default() };
        assert!(BackgroundParams::new(&blur, &ai, 3000.0, 0.5).is_none());
        ai.insert("subject", Arc::new(MaskPlane::new(2, 2, vec![1.0; 4]).unwrap()));
        let p = BackgroundParams::new(&blur, &ai, 3000.0, 0.5).unwrap();
        assert_eq!(p.replacement, Replacement::Blur);
        assert_eq!(p.edge_sigma, 30.0);
        assert!((p.blur_sigma - 48.0).abs() < 1e-9);
        assert!(BackgroundParams::new(&Background::default(), &ai, 3000.0, 0.5).is_none());
        // At least a pixel, however small the preview.
        assert_eq!(BackgroundParams::new(&blur, &ai, 10.0, 0.5).unwrap().edge_sigma, 1.0);
    }
}
