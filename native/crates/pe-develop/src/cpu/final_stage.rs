//! Stage Final of `pixelOps.ts` (`finalStage`): sharpening, post-crop vignette and grain, then
//! the 0..1 clamp. Input/output encoded.

use super::noise::grain_noise;
use crate::color::{luma, smoothstep};
use crate::params::RenderParams;

/// Post-crop vignette shape factor (0 in the centre … 1 at the corners) for output pixel (x, y).
/// Roundness 0 follows the frame's aspect (ellipse), +1 is a circle, -1 approaches a rounded
/// rectangle.
pub fn vignette_shape(p: &RenderParams, x: u32, y: u32) -> f64 {
    let (w, h) = (p.geometry.out_width as f64, p.geometry.out_height as f64);
    let qx = (((x as f64 + 0.5) / w - 0.5) * 2.0).abs();
    let qy = (((y as f64 + 0.5) / h - 0.5) * 2.0).abs();
    let ax = 1.0 + (w / h - 1.0) * p.vignette_roundness.max(0.0);
    let power = if p.vignette_roundness < 0.0 { 2.0 - p.vignette_roundness * 6.0 } else { 2.0 };
    let corner = (ax.powf(power) + 1.0).powf(1.0 / power);
    let d = ((qx * ax).powf(power) + qy.powf(power)).powf(1.0 / power) / corner;
    let start = 0.15 + p.vignette_midpoint * 0.75;
    let width = 0.05 + p.vignette_feather * 0.6;
    smoothstep(start - width * 0.5, start + width * 0.5, d)
}

/// Unsharp mask on luma. `blur` is the blurred luma at this pixel, `edge` the gradient
/// magnitude of the blurred luma (only read with edge masking).
// Out of line: keeps the stage small (and fast) when this setting is off.
#[inline(never)]
fn sharpen(rgb: [f64; 3], blur: f64, edge: f64, p: &RenderParams) -> [f64; 3] {
    let mut d = luma(rgb[0], rgb[1], rgb[2]) - blur;
    // Low Detail dampens large differences (halo suppression); high Detail keeps them.
    d *= p.sharpen_detail + (1.0 - p.sharpen_detail) / (1.0 + d.abs() * 30.0);
    let mask = if p.sharpen_masking > 0.0 { smoothstep(p.sharpen_masking * 0.06, p.sharpen_masking * 0.06 + 0.03, edge) } else { 1.0 };
    let add = d * p.sharpen_amount * mask;
    rgb.map(|c| c + add)
}

pub fn final_stage(input: [f64; 3], sharpen_blur: f64, edge: f64, x: u32, y: u32, p: &RenderParams) -> [f64; 3] {
    let mut rgb = input;
    if p.sharpening_active() {
        rgb = sharpen(rgb, sharpen_blur, edge, p);
    }

    if p.vignette_amount != 0.0 {
        let t = vignette_shape(p, x, y);
        let l = luma(rgb[0], rgb[1], rgb[2]);
        if p.vignette_amount < 0.0 {
            let mut k = 1.0 + p.vignette_amount * t;
            k += (1.0 - k) * p.vignette_highlights * smoothstep(0.5, 1.0, l);
            rgb = rgb.map(|c| c * k);
        } else {
            let k = p.vignette_amount * t * 0.8;
            rgb = rgb.map(|c| c + (1.0 - c) * k);
        }
    }

    if p.grain_amount > 0.0 {
        let l = luma(rgb[0], rgb[1], rgb[2]);
        let weight = 0.3 + 0.7 * 4.0 * l * (1.0 - l);
        let n = grain_noise(x, y, p.grain_size, p.grain_roughness) * p.grain_amount * 0.09 * weight;
        rgb = rgb.map(|c| c + n);
    }

    rgb.map(|c| c.clamp(0.0, 1.0))
}
