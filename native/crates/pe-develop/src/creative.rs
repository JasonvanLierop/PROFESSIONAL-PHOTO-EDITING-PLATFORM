//! Creative Studio looks: glow, halation, soft focus, light leak, flare, duotone and tilt-shift.
//! Port of the parameter part of `src/modules/develop/pipeline/creative.ts` and `params.ts`; the
//! per-pixel maths lives in cpu/creative.rs and shaders/creative.wgsl.
//!
//! Glow, halation and soft focus spread light: each takes the image (or only its bright parts) in
//! linear light, blurs it at reduced resolution (a light buffer) and adds it back. Light leak and
//! flare add light by position; duotone maps brightness to a two-colour gradient. Tilt-shift blends
//! the image towards two blurred copies ([`TILT_NEAR`] of the strongest blur, and the strongest) by
//! distance from a sharp band. All of them work on the image that leaves the masks stage, before
//! sharpening, vignette and grain (see pipeline.rs).

use crate::color::{apply_mat3, conversion_matrix, decode, encode, hsv_to_rgb, luma, ColorSpace, Vec3};
use crate::settings::Creative;

/// Colour of halation (the red layer of film glows first).
pub const HALATION_COLOR: Vec3 = [1.0, 0.35, 0.12];
/// Colour of the flare light (warm white).
pub const FLARE_COLOR: Vec3 = [1.0, 0.92, 0.8];
/// The weaker tilt-shift blur, as a fraction of the strongest.
pub const TILT_NEAR: f64 = 1.0 / 3.0;
/// Distance (fraction of the long side) over which tilt-shift goes from sharp to the strongest
/// blur.
pub const TILT_RAMP: f64 = 0.25;

/// Which part of the image a light buffer spreads. The values are the shader's numbers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum Spread {
    /// Highlights above the glow threshold.
    Glow = 0,
    /// Bright areas (fixed threshold), for halation.
    Halation = 1,
    /// Everything, for soft focus and tilt-shift.
    All = 2,
}

/// A light buffer a render needs: what it spreads and the blur sigma (output pixels).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LightSpec {
    pub spread: Spread,
    pub sigma: f64,
}

/// One value per light buffer, in the order the renderers make them.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LightSet<T> {
    pub glow: T,
    pub halation: T,
    pub soft: T,
    pub tilt_near: T,
    pub tilt_far: T,
}

impl<T> LightSet<T> {
    pub fn as_array(&self) -> [&T; 5] {
        [&self.glow, &self.halation, &self.soft, &self.tilt_near, &self.tilt_far]
    }

    pub fn map<U>(&self, mut f: impl FnMut(&T) -> U) -> LightSet<U> {
        LightSet { glow: f(&self.glow), halation: f(&self.halation), soft: f(&self.soft), tilt_near: f(&self.tilt_near), tilt_far: f(&self.tilt_far) }
    }
}

/// The creative part of the render parameters. Amounts are 0..1, sigmas in output pixels.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CreativeParams {
    pub glow_amount: f64,
    /// Linear luma where highlights start to glow.
    pub glow_threshold: f64,
    pub glow_sigma: f64,
    pub halation_amount: f64,
    pub halation_sigma: f64,
    pub soft_amount: f64,
    pub soft_sigma: f64,
    pub leak_amount: f64,
    /// Linear working-space colour of the leaking light.
    pub leak_color: Vec3,
    /// Unit vector (image axes, y down) pointing to the edge the light comes from.
    pub leak_dir: [f64; 2],
    pub flare_amount: f64,
    /// Flare centre as a fraction of the output frame.
    pub flare_center: [f64; 2],
    pub duo_amount: f64,
    /// Encoded chroma of the shadow and highlight hues.
    pub duo_shadow: Vec3,
    pub duo_highlight: Vec3,
    /// Tilt-shift: the strongest blur (0: off), see `tilt_weight` in cpu/creative.rs.
    pub tilt_sigma: f64,
    /// A point on the sharp band's centre line, as a fraction of the output frame.
    pub tilt_center: [f64; 2],
    /// Unit normal of the band (image axes, y down).
    pub tilt_normal: [f64; 2],
    /// Half the band's thickness, as a fraction of the output's long side.
    pub tilt_half: f64,
}

impl CreativeParams {
    /// `c` must be clamped. `long_side`: long side of the full-resolution original; `scale`:
    /// rendered source pixels per original pixel; `crop_size`: the crop in source pixels.
    pub fn new(c: &Creative, long_side: f64, scale: f64, crop_size: [f64; 2]) -> Self {
        let size = long_side * scale;
        let leak_angle = c.light_leak.angle * std::f64::consts::PI / 180.0;
        let tilt = &c.tilt_shift;
        let (tilt_center, tilt_normal) = tilt_band(tilt.angle, tilt.position, crop_size[0], crop_size[1]);
        CreativeParams {
            glow_amount: c.glow.amount / 100.0,
            glow_threshold: decode(0.35 + (c.glow.threshold / 100.0) * 0.6),
            glow_sigma: (size * (0.004 + (c.glow.size / 100.0) * 0.04)).max(1.0),
            halation_amount: c.halation.amount / 100.0,
            halation_sigma: (size * (0.002 + (c.halation.size / 100.0) * 0.02)).max(1.0),
            soft_amount: c.soft_focus.amount / 100.0,
            soft_sigma: (size * (0.002 + (c.soft_focus.size / 100.0) * 0.025)).max(1.0),
            leak_amount: c.light_leak.amount / 100.0,
            leak_color: hue_color(c.light_leak.hue, 0.85),
            leak_dir: [leak_angle.cos(), -leak_angle.sin()],
            flare_amount: c.flare.amount / 100.0,
            flare_center: [c.flare.x / 100.0, c.flare.y / 100.0],
            duo_amount: c.duotone.amount / 100.0,
            duo_shadow: hue_chroma(c.duotone.shadow_hue),
            duo_highlight: hue_chroma(c.duotone.highlight_hue),
            tilt_sigma: if tilt.amount > 0.0 { (size * (tilt.amount / 100.0) * 0.015).max(1.0) } else { 0.0 },
            tilt_center,
            tilt_normal,
            tilt_half: (tilt.width / 100.0) * 0.3,
        }
    }

    /// True when any look is on (`creativeActive`). Otherwise the creative stage is skipped.
    pub fn is_active(&self) -> bool {
        self.light_specs().as_array().iter().any(|s| s.is_some()) || self.leak_amount > 0.0 || self.flare_amount > 0.0 || self.duo_amount > 0.0
    }

    /// The light buffers the looks need (`lightBuffers`); None where a look is off.
    pub fn light_specs(&self) -> LightSet<Option<LightSpec>> {
        let spec = |on: bool, spread: Spread, sigma: f64| on.then_some(LightSpec { spread, sigma });
        let tilt = self.tilt_sigma > 0.0;
        LightSet {
            glow: spec(self.glow_amount > 0.0, Spread::Glow, self.glow_sigma),
            halation: spec(self.halation_amount > 0.0, Spread::Halation, self.halation_sigma),
            soft: spec(self.soft_amount > 0.0, Spread::All, self.soft_sigma),
            // The weaker blur is at least one pixel.
            tilt_near: spec(tilt, Spread::All, (self.tilt_sigma * TILT_NEAR).max(1.0)),
            tilt_far: spec(tilt, Spread::All, self.tilt_sigma),
        }
    }

    /// Whether the creative stage needs the whole image before it (to make light buffers).
    pub fn needs_light_buffers(&self) -> bool {
        self.light_specs().as_array().iter().any(|s| s.is_some())
    }
}

/// Linear working-space colour of hue `hue`° at HSV saturation `sat` and full value, chosen in
/// sRGB.
pub fn hue_color(hue: f64, sat: f64) -> Vec3 {
    apply_mat3(&conversion_matrix(ColorSpace::Srgb, ColorSpace::Rec2020), hsv_to_rgb(hue, sat, 1.0).map(decode))
}

/// Chroma (colour minus its grey) of a hue in encoded working values, for duotone.
pub fn hue_chroma(hue: f64) -> Vec3 {
    let encoded = hue_color(hue, 1.0).map(|v| encode(v.max(0.0)));
    let grey = luma(encoded[0], encoded[1], encoded[2]);
    encoded.map(|e| e - grey)
}

/// The tilt-shift band's centre point and unit normal (fractions of a `width` × `height` frame).
/// The band turns about the frame's centre; `position` (0..100) moves it across itself over the
/// frame's whole extent in that direction (at 0°: the height, top to bottom; at 90°: the width,
/// left to right), so the slider moves the band at every angle.
pub fn tilt_band(angle: f64, position: f64, width: f64, height: f64) -> ([f64; 2], [f64; 2]) {
    let a = angle * std::f64::consts::PI / 180.0;
    let n = [a.sin(), a.cos()];
    let extent = n[0].abs() * width + n[1].abs() * height;
    let t = ((position - 50.0) / 100.0) * extent;
    ([0.5 + (t * n[0]) / width, 0.5 + (t * n[1]) / height], n)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_looks_that_spread_light_need_buffers() {
        let mut c = Creative::default();
        let params = |c: &Creative| CreativeParams::new(c, 3000.0, 0.5, [1500.0, 1000.0]);
        assert!(!params(&c).is_active());
        c.flare.amount = 30.0;
        c.duotone.amount = 10.0;
        assert!(params(&c).is_active() && !params(&c).needs_light_buffers());
        c.tilt_shift.amount = 60.0;
        let p = params(&c);
        let (near, far) = (p.light_specs().tilt_near.unwrap(), p.light_specs().tilt_far.unwrap());
        // 1500 rendered pixels on the long side: 1500 × 0.6 × 0.015 = 13.5.
        assert!((far.sigma - 13.5).abs() < 1e-12 && (near.sigma - 4.5).abs() < 1e-12);
        assert_eq!((near.spread, p.light_specs().glow), (Spread::All, None));
    }

    #[test]
    fn tilt_band_moves_across_the_frame() {
        let (center, normal) = tilt_band(0.0, 50.0, 300.0, 200.0);
        assert_eq!((center, normal), ([0.5, 0.5], [0.0, 1.0]));
        // Horizontal band at position 100: the bottom edge.
        assert_eq!(tilt_band(0.0, 100.0, 300.0, 200.0).0, [0.5, 1.0]);
        // Vertical band (90°) at position 0: the left edge.
        let (center, _) = tilt_band(90.0, 0.0, 300.0, 200.0);
        assert!(center[0].abs() < 1e-12 && (center[1] - 0.5).abs() < 1e-12);
    }

    #[test]
    fn duotone_chroma_has_no_luma() {
        for hue in [0.0, 40.0, 220.0, 360.0] {
            let c = hue_chroma(hue);
            assert!(luma(c[0], c[1], c[2]).abs() < 1e-12, "{hue}");
        }
        assert_eq!(hue_chroma(0.0), hue_chroma(360.0));
    }
}
