//! Masks stage: port of the per-pixel functions of `pipeline/maskOps.ts` and of `masksPass` in
//! cpuRenderer.ts. Every mask is evaluated on the colour-stage image and its local adjustment is
//! applied, mask after mask.

use crate::color::{decode, encode, luma, smoothstep, Vec3};
use crate::masks::{CombineMode, ComponentKind, ComponentParams, LocalParams, MaskParams, OVERLAY_COLOR, OVERLAY_STRENGTH};
use crate::params::RenderParams;

/// `Math.hypot` as V8 computes it (scaled, Kahan-compensated sum), so distances round exactly as
/// in the web app; `f64::hypot` can differ in the last bit.
fn js_hypot(values: &[f64]) -> f64 {
    let max = values.iter().fold(0.0f64, |m, v| m.max(v.abs()));
    if max == 0.0 {
        return 0.0;
    }
    let (mut sum, mut compensation) = (0.0f64, 0.0f64);
    for v in values {
        let n = v.abs() / max;
        let summand = n * n - compensation;
        let preliminary = sum + summand;
        compensation = (preliminary - sum) - summand;
        sum = preliminary;
    }
    sum.sqrt() * max
}

/// Normalised colour (chroma relative to brightness) used by colour-range masks.
fn chroma(c: Vec3) -> Vec3 {
    let l = luma(c[0], c[1], c[2]);
    let k = 1.0 / (l + 0.1);
    [(c[0] - l) * k, (c[1] - l) * k, (c[2] - l) * k]
}

/// Weight (0..1) of one component at a pixel. (x, y): position in aspect space (long side = 1);
/// (u, v): position normalised to the source; rgb: encoded colour of the pixel.
pub fn component_weight(c: &ComponentParams, x: f64, y: f64, u: f64, v: f64, rgb: Vec3) -> f64 {
    let p = &c.p0;
    let w = match c.kind {
        ComponentKind::Linear => {
            let (dx, dy) = (p[2] - p[0], p[3] - p[1]);
            let t = ((x - p[0]) * dx + (y - p[1]) * dy) / (dx * dx + dy * dy).max(1e-8);
            1.0 - smoothstep(0.0, 1.0, t)
        }
        ComponentKind::Radial => {
            let (qx, qy) = (x - p[0], y - p[1]);
            let rx = (c.p1[0] * qx + c.p1[1] * qy) / p[2];
            let ry = (-c.p1[1] * qx + c.p1[0] * qy) / p[3];
            1.0 - smoothstep(1.0 - c.p1[2], 1.0, js_hypot(&[rx, ry]))
        }
        ComponentKind::Plane => c.plane.as_ref().map_or(0.0, |plane| plane.sample_uv(u, v)),
        ComponentKind::Color => {
            let (a, s) = (chroma(rgb), chroma([p[0], p[1], p[2]]));
            let d = js_hypot(&[a[0] - s[0], a[1] - s[1], a[2] - s[2]]) + 0.5 * (luma(rgb[0], rgb[1], rgb[2]) - luma(p[0], p[1], p[2])).abs();
            let r = p[3];
            1.0 - smoothstep(r * 0.4, r * 0.4 + 0.05 + r * 0.25, d)
        }
        ComponentKind::Luminance => {
            let l = luma(rgb[0], rgb[1], rgb[2]).clamp(0.0, 1.0);
            smoothstep(p[0] - p[2], p[0], l) * (1.0 - smoothstep(p[1], p[1] + p[2], l))
        }
    };
    if c.invert {
        1.0 - w
    } else {
        w
    }
}

/// Combines the weight so far with the next component's weight.
pub fn combine_weight(previous: f64, weight: f64, mode: CombineMode) -> f64 {
    match mode {
        CombineMode::Replace => weight,
        CombineMode::Add => previous.max(weight),
        CombineMode::Subtract => previous * (1.0 - weight),
        CombineMode::Intersect => previous * weight,
    }
}

/// Applies a mask's local adjustment with weight `w`. Input/output encoded working RGB. `blur`
/// is the blurred luma used by Clarity (0 when no mask uses Clarity).
pub fn local_adjust(input: Vec3, w: f64, a: &LocalParams, blur: f64, overlay: bool) -> Vec3 {
    if w <= 0.0 {
        return input;
    }
    // White balance and exposure in linear light.
    let ev = 2f64.powf(a.exposure * w);
    let mut c: Vec3 = std::array::from_fn(|i| encode((decode(input[i]) * a.wb_gains[i].powf(w) * ev).max(0.0)));
    // Tone: one luminance offset from the tonal sliders, contrast and clarity.
    let l = luma(c[0], c[1], c[2]);
    let mut delta = a.highlights * 0.25 * smoothstep(0.45, 1.0, l)
        + a.shadows * 0.25 * (1.0 - smoothstep(0.0, 0.55, l))
        + a.whites * 0.15 * smoothstep(0.7, 1.0, l)
        + a.blacks * 0.12 * (1.0 - smoothstep(0.0, 0.3, l))
        + (l - 0.5) * a.contrast * 0.5;
    if a.clarity != 0.0 {
        delta += (l - blur) * a.clarity * 1.2 * (0.3 + 2.8 * l * (1.0 - l));
    }
    delta *= w;
    c = c.map(|v| v + delta);
    if a.saturation != 0.0 {
        let l2 = luma(c[0], c[1], c[2]);
        let k = (1.0 + a.saturation * w).max(0.0);
        c = c.map(|v| l2 + (v - l2) * k);
    }
    if overlay {
        let t = OVERLAY_STRENGTH * w;
        c = std::array::from_fn(|i| c[i] + (OVERLAY_COLOR[i] - c[i]) * t);
    }
    c
}

/// Final weight of a mask at a pixel.
fn mask_weight(m: &MaskParams, x: f64, y: f64, u: f64, v: f64, rgb: Vec3) -> f64 {
    let combined = m.components.iter().fold(0.0, |w, c| combine_weight(w, component_weight(c, x, y, u, v, rgb), c.mode));
    (if m.invert { 1.0 - combined } else { combined }) * m.opacity
}

/// The masks stage at output pixel (px, py): every mask in order. Mask positions are in image
/// space, so the pixel is mapped back to the source first (the geometry mapping, green channel).
/// `blur`: the masks' clarity plane at this pixel.
pub fn masks_stage(rgb: Vec3, px: u32, py: u32, blur: f64, p: &RenderParams) -> Vec3 {
    let g = &p.geometry;
    let [sx, sy] = g.map_output_to_source(px as f64, py as f64).green;
    let (u, v) = (sx / g.src_width as f64, sy / g.src_height as f64);
    let (x, y) = (u * p.mask_aspect[0], v * p.mask_aspect[1]);
    p.masks.iter().fold(rgb, |out, m| local_adjust(out, mask_weight(m, x, y, u, v, rgb), &m.adjust, blur, m.overlay))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hypot_matches_v8() {
        assert_eq!(js_hypot(&[3.0, 4.0]), 5.0);
        assert_eq!(js_hypot(&[0.0, -0.0, 0.0]), 0.0);
        assert_eq!(js_hypot(&[-2.0, 3.0, 6.0]), 7.0);
    }

    #[test]
    fn combine_modes() {
        assert_eq!(combine_weight(0.3, 0.6, CombineMode::Replace), 0.6);
        assert_eq!(combine_weight(0.3, 0.6, CombineMode::Add), 0.6);
        assert!((combine_weight(0.5, 0.6, CombineMode::Subtract) - 0.2).abs() < 1e-12);
        assert_eq!(combine_weight(0.5, 0.5, CombineMode::Intersect), 0.25);
    }
}
