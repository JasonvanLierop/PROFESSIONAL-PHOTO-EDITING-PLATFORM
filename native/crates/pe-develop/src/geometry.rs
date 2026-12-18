//! Geometry and optics: crop, straighten, perspective (Transform panel), lens distortion, manual
//! lateral CA and lens vignetting correction. Port of `src/modules/develop/pipeline/geometry.ts`
//! and the geometry part of `params.ts`; keep them in step.
//!
//! The renderers map every output (cropped) pixel back to the source and resample it there. The
//! chain, applied backwards from what the user sees:
//!
//! ```text
//! output pixel → crop box (rotated by the straighten angle) → perspective homography⁻¹
//!              → lens distortion → per-channel CA scale → source pixel
//! ```
//!
//! Coordinates in the middle of the chain are normalised by the source's half-diagonal (corners at
//! radius 1), so the same settings frame the same part of the photo in a downscaled preview and in
//! the full-size export.

use crate::auto::LateralCa;
use crate::color::{invert_mat3, mul_mat3, Mat3, IDENTITY3};
use crate::settings::{Crop, DevelopSettings, Geometry};

#[derive(Clone, Debug, PartialEq)]
pub struct GeometryParams {
    /// Size of the source image the parameters were built for.
    pub src_width: u32,
    pub src_height: u32,
    /// Output size: the crop rectangle in whole source pixels.
    pub out_width: u32,
    pub out_height: u32,
    /// Crop rectangle in source pixels (before the straighten rotation).
    pub crop_center: [f64; 2],
    pub crop_size: [f64; 2],
    /// Straighten angle in radians.
    pub crop_angle: f64,
    /// Perspective: transformed → lens-corrected normalised coordinates.
    pub inverse_homography: Mat3,
    /// Radial distortion coefficient (positive distortion slider: barrel correction).
    pub distortion_k: f64,
    /// Radial scale of the red and blue channel relative to green.
    pub ca_scale_red: f64,
    pub ca_scale_blue: f64,
    /// Lens vignetting correction strength, -1..1.
    pub lens_vignette: f64,
    /// Half-diagonal of the source: the unit of the normalised coordinates.
    pub radius: f64,
    /// Sine and cosine of `crop_angle`, computed once rather than per pixel.
    angle_sin_cos: (f64, f64),
}

/// Where one output pixel samples the source: a position per channel (CA shifts red and blue
/// radially) in continuous pixel coordinates (pixel centres at i + 0.5).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SourceSample {
    pub red: [f64; 2],
    pub green: [f64; 2],
    pub blue: [f64; 2],
    /// Squared normalised radius in the source (for the lens vignetting correction).
    pub r2: f64,
}

impl GeometryParams {
    /// `s` must be the effective (clamped) settings; `auto_ca` is the lateral CA measured from
    /// the source (see auto.rs), applied by the amount `optics.chromaticAberration`.
    pub fn new(s: &DevelopSettings, src_width: u32, src_height: u32, auto_ca: LateralCa) -> Self {
        let (crop_center, crop_size) = crop_rect(&s.crop, src_width as f64, src_height as f64);
        let o = &s.optics;
        let crop_angle = s.crop.angle * std::f64::consts::PI / 180.0;
        let ca_amount = o.chromatic_aberration / 100.0;
        GeometryParams {
            src_width,
            src_height,
            out_width: crop_size[0].round().max(1.0) as u32,
            out_height: crop_size[1].round().max(1.0) as u32,
            crop_center,
            crop_size,
            crop_angle,
            inverse_homography: invert_mat3(&homography(&s.geometry)).unwrap_or(IDENTITY3),
            distortion_k: -(o.distortion / 100.0) * 0.25,
            // Auto CA scaled by its amount, plus the manual fringe sliders.
            ca_scale_red: 1.0 + auto_ca.red * ca_amount + (o.ca_red_cyan / 100.0) * 0.002,
            ca_scale_blue: 1.0 + auto_ca.blue * ca_amount + (o.ca_blue_yellow / 100.0) * 0.002,
            lens_vignette: o.vignetting / 100.0,
            radius: 0.5 * (src_width as f64).hypot(src_height as f64),
            angle_sin_cos: crop_angle.sin_cos(),
        }
    }

    /// Whether every output pixel maps onto its own source pixel centre: no crop, straighten,
    /// perspective, distortion or CA (lens vignetting may be on). The GPU then skips the f32
    /// mapping, whose rounding (about 1e-4 px on a 2560 px preview) blurs hard edges a little.
    pub fn is_identity(&self) -> bool {
        let (sw, sh) = (self.src_width as f64, self.src_height as f64);
        self.crop_size == [sw, sh]
            && self.crop_center == [sw / 2.0, sh / 2.0]
            && self.crop_angle == 0.0
            && self.inverse_homography == IDENTITY3
            && self.distortion_k == 0.0
            && !self.has_ca()
    }

    /// Whether red and blue are sampled at other positions than green.
    pub fn has_ca(&self) -> bool {
        self.ca_scale_red != 1.0 || self.ca_scale_blue != 1.0
    }

    /// Source positions for output pixel (ox, oy) (`mapOutputToSource`).
    pub fn map_output_to_source(&self, ox: f64, oy: f64) -> SourceSample {
        let r = self.radius;
        let (cx, cy) = (self.src_width as f64 / 2.0, self.src_height as f64 / 2.0);
        let (ow, oh) = (self.out_width as f64, self.out_height as f64);

        // Output pixel centre relative to the crop centre, in source pixels.
        let lx = (ox + 0.5 - ow / 2.0) * (self.crop_size[0] / ow);
        let ly = (oy + 0.5 - oh / 2.0) * (self.crop_size[1] / oh);
        let (sin, cos) = self.angle_sin_cos;
        let tx = (self.crop_center[0] + cos * lx - sin * ly - cx) / r;
        let ty = (self.crop_center[1] + sin * lx + cos * ly - cy) / r;

        let h = &self.inverse_homography;
        let hw = h[6] * tx + h[7] * ty + h[8];
        let ux = (h[0] * tx + h[1] * ty + h[2]) / hw;
        let uy = (h[3] * tx + h[4] * ty + h[5]) / hw;

        let dist = 1.0 + self.distortion_k * (ux * ux + uy * uy);
        let (dx, dy) = (ux * dist, uy * dist);
        let at = |scale: f64| [dx * scale * r + cx, dy * scale * r + cy];
        SourceSample { red: at(self.ca_scale_red), green: [dx * r + cx, dy * r + cy], blue: at(self.ca_scale_blue), r2: dx * dx + dy * dy }
    }

    /// Lens vignetting correction gain at squared normalised radius `r2`.
    pub fn lens_vignette_gain(&self, r2: f64) -> f64 {
        (1.0 + self.lens_vignette * r2 * 0.8).max(0.0)
    }
}

/// Crop rectangle (centre and size) in source pixels (`cropGeometry` in params.ts). The crop tool
/// already applies the aspect lock, so this only converts units and keeps a minimum size.
fn crop_rect(c: &Crop, src_width: f64, src_height: f64) -> ([f64; 2], [f64; 2]) {
    let left = c.left.min(c.right - 0.01);
    let top = c.top.min(c.bottom - 0.01);
    let w = (c.right - left).max(0.01);
    let h = (c.bottom - top).max(0.01);
    ([(left + w / 2.0) * src_width, (top + h / 2.0) * src_height], [w * src_width, h * src_height])
}

/// Perspective homography (keystone, rotate, scale, aspect, offset) in normalised coordinates
/// (`geometryHomography` in params.ts).
pub fn homography(g: &Geometry) -> Mat3 {
    let perspective: Mat3 = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, (g.horizontal / 100.0) * 0.35, (g.vertical / 100.0) * 0.35, 1.0];
    let a = g.rotate * std::f64::consts::PI / 180.0;
    let rotation: Mat3 = [a.cos(), -a.sin(), 0.0, a.sin(), a.cos(), 0.0, 0.0, 0.0, 1.0];
    let s = g.scale / 100.0;
    let aspect = 1.0 + (g.aspect / 100.0) * 0.5;
    let scale: Mat3 = [s * aspect.sqrt(), 0.0, 0.0, 0.0, s / aspect.sqrt(), 0.0, 0.0, 0.0, 1.0];
    let offset: Mat3 = [1.0, 0.0, (g.offset_x / 100.0) * 0.5, 0.0, 1.0, (g.offset_y / 100.0) * 0.5, 0.0, 0.0, 1.0];
    mul_mat3(&offset, &mul_mat3(&scale, &mul_mat3(&rotation, &perspective)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params(edit: impl FnOnce(&mut DevelopSettings)) -> GeometryParams {
        let mut s = DevelopSettings::default();
        edit(&mut s);
        GeometryParams::new(&s.clamped(), 400, 300, LateralCa::default())
    }

    #[test]
    fn without_settings_every_pixel_maps_to_itself() {
        let g = params(|_| {});
        assert_eq!((g.out_width, g.out_height), (400, 300));
        for (x, y) in [(0.0, 0.0), (199.0, 150.0), (399.0, 299.0)] {
            let s = g.map_output_to_source(x, y);
            assert!((s.green[0] - (x + 0.5)).abs() < 1e-9 && (s.green[1] - (y + 0.5)).abs() < 1e-9);
            assert_eq!((s.red, s.blue), (s.green, s.green));
        }
    }

    #[test]
    fn only_settings_that_move_pixels_leave_the_identity() {
        assert!(params(|_| {}).is_identity());
        assert!(params(|s| s.optics.vignetting = 50.0).is_identity());
        assert!(!params(|s| s.crop.right = 0.9).is_identity());
        assert!(!params(|s| s.crop.angle = 1.0).is_identity());
        assert!(!params(|s| s.geometry.offset_x = 1.0).is_identity());
        assert!(!params(|s| s.optics.distortion = 1.0).is_identity());
        assert!(!params(|s| s.optics.ca_blue_yellow = 1.0).is_identity());
    }

    #[test]
    fn a_crop_sets_the_output_size_and_offset() {
        let g = params(|s| s.crop = Crop { left: 0.25, top: 0.1, right: 0.75, bottom: 0.6, ..Crop::default() });
        assert_eq!((g.out_width, g.out_height), (200, 150));
        let s = g.map_output_to_source(0.0, 0.0);
        assert!((s.green[0] - 100.5).abs() < 1e-9 && (s.green[1] - 30.5).abs() < 1e-9);
    }

    #[test]
    fn an_inverted_crop_keeps_a_minimum_size() {
        let g = params(|s| s.crop = Crop { left: 0.8, right: 0.2, ..Crop::default() });
        assert_eq!(g.out_width, 4); // 1 % of 400 px
    }

    #[test]
    fn a_singular_perspective_falls_back_to_the_identity() {
        // A non-finite scale is clamped to 0, as in the web app: the homography cannot be inverted.
        let g = params(|s| s.geometry.scale = f64::NAN);
        assert_eq!(g.inverse_homography, IDENTITY3);
    }

    #[test]
    fn barrel_correction_pulls_the_corners_inward() {
        let g = params(|s| s.optics.distortion = 100.0);
        let corner = g.map_output_to_source(0.0, 0.0);
        assert!(corner.green[0] > 0.5 && corner.green[1] > 0.5);
    }
}
