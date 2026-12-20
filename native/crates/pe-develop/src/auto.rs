//! Automatic corrections measured from the image itself: Auto white balance
//! (`whiteBalance.mode == "auto"`) and the automatic lateral CA correction
//! (`optics.chromaticAberration`). Port of `measureAutoWhiteBalance` and `measureLateralCa` in
//! `src/modules/develop/auto.ts`. (Auto tone sets slider values in the interface; rendering does
//! not need it.)
//!
//! The measurements read the unedited linear source and are deterministic, so each is made once
//! per source ([`AutoAnalysis`]) and reaches the renderers through the render context.

use crate::color::{luma, Vec3};
use crate::cpu::dehaze::stats_proxy;
use crate::settings::DevelopSettings;
use crate::js_math::js_hypot;
use crate::LinearImage;

/// The web app measures its Develop decode, at most this many pixels on the long side
/// (DEVELOP_PREVIEW_SIZE in import/decode.ts); a larger source is measured on a block-averaged
/// copy of that size.
pub const ANALYSIS_SIZE: u32 = 2560;

/// White balance samples at most about this many pixels (on a grid).
const WB_MAX_SAMPLES: f64 = 200_000.0;
/// Lateral CA looks for edges on a grid of about this many pixels.
const CA_MAX_SAMPLES: f64 = 60_000.0;
/// Radial scale offsets searched for red and blue: -range..=range in this many steps.
const CA_SEARCH_RANGE: f64 = 0.004;
const CA_SEARCH_STEPS: u32 = 32;
/// With fewer strong edges than this the image carries no usable evidence (no correction).
const CA_MIN_EDGES: usize = 50;
/// Only the strongest edges are compared.
const CA_MAX_EDGES: usize = 4000;

/// Lateral chromatic aberration: radial scale offsets of red and blue relative to green. The
/// geometry stage samples red at radius d·(1 + red), which undoes a measured magnification.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LateralCa {
    pub red: f64,
    pub blue: f64,
}

/// The measurements of one source image that its settings asked for so far.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AutoAnalysis {
    /// Gains for Auto white balance (linear working space, unit luminance).
    pub white_balance: Option<Vec3>,
    pub lateral_ca: Option<LateralCa>,
}

impl AutoAnalysis {
    /// Makes the measurements that `settings` need and this analysis does not have yet.
    /// `source` must be the unedited linear source the analysis belongs to.
    pub fn measure_for(&mut self, settings: &DevelopSettings, source: &LinearImage) {
        let white_balance = settings.white_balance.mode == "auto" && self.white_balance.is_none();
        let lateral_ca = settings.optics.chromatic_aberration > 0.0 && self.lateral_ca.is_none();
        if !(white_balance || lateral_ca) {
            return;
        }
        let image = stats_proxy(source, ANALYSIS_SIZE);
        if white_balance {
            self.white_balance = Some(measure_auto_white_balance(&image));
        }
        if lateral_ca {
            self.lateral_ca = Some(measure_lateral_ca(&image));
        }
    }
}

/// Grid step that samples at most about `max_samples` pixels of the image.
fn sample_step(img: &LinearImage, max_samples: f64) -> usize {
    ((img.width as f64 * img.height as f64 / max_samples).sqrt().floor() as usize).max(1)
}

/// Grey-world white balance over trustworthy pixels: unclipped, not too dark, and weighted
/// towards low saturation (strongly coloured objects are poor evidence of the illuminant).
/// Returns linear RGB gains normalised to unit luminance.
pub fn measure_auto_white_balance(img: &LinearImage) -> Vec3 {
    let step = sample_step(img, WB_MAX_SAMPLES);
    let (mut sr, mut sg, mut sb, mut weight) = (0.0, 0.0, 0.0, 0.0);
    for y in (0..img.height as usize).step_by(step) {
        for x in (0..img.width as usize).step_by(step) {
            let i = (y * img.width as usize + x) * 4;
            let [r, g, b] = [0, 1, 2].map(|c| img.data[i + c] as f64);
            let (max, min) = (r.max(g).max(b), r.min(g).min(b));
            // Written as the condition to keep a pixel, so non-finite values are skipped too.
            if !(max < 0.95 && luma(r, g, b) >= 0.01 && min > 0.0) {
                continue;
            }
            let saturation = (max - min) / max;
            let w = 1.0 / (1.0 + 8.0 * saturation * saturation);
            sr += r * w;
            sg += g * w;
            sb += b * w;
            weight += w;
        }
    }
    if weight == 0.0 || sr <= 0.0 || sb <= 0.0 {
        return [1.0, 1.0, 1.0];
    }
    let gains = [(sg / sr).clamp(0.25, 4.0), 1.0, (sg / sb).clamp(0.25, 4.0)];
    let norm = luma(gains[0], gains[1], gains[2]);
    gains.map(|g| g / norm)
}

/// A strong radial edge of green.
struct EdgeSample {
    /// Offset from the image centre, in pixels.
    dx: f64,
    dy: f64,
    /// Radial direction, as long as the probe's half width.
    ux: f64,
    uy: f64,
    /// Green's radial derivative here.
    gradient: f64,
}

/// Lateral CA shows as the red and blue images being slightly larger or smaller than green
/// around the optical centre. For each candidate scale s, red/blue are sampled at radius r·(1+s)
/// across strong green edges and correlated with green's radial gradient; the best-correlating
/// scale is the measured offset.
pub fn measure_lateral_ca(img: &LinearImage) -> LateralCa {
    let edges = radial_edges(img);
    if edges.len() < CA_MIN_EDGES {
        return LateralCa::default();
    }
    LateralCa { red: best_scale(img, &edges, 0), blue: best_scale(img, &edges, 2) }
}

/// Green's strongest radial edges outside the centre (CA grows with the radius; the centre
/// carries almost no information).
fn radial_edges(img: &LinearImage) -> Vec<EdgeSample> {
    let (cx, cy) = (img.width as f64 / 2.0, img.height as f64 / 2.0);
    let radius = js_hypot(&[cx, cy]);
    let step = sample_step(img, CA_MAX_SAMPLES);
    // The gradient is read across ±probe pixels. It must span the sampling step, or an edge
    // between two sample points is never seen (on a regular pattern: none at all).
    let probe = (step as f64 / 2.0).max(1.0);
    let mut edges = Vec::new();
    for y in (2..img.height.saturating_sub(2)).step_by(step) {
        for x in (2..img.width.saturating_sub(2)).step_by(step) {
            let (px, py) = (x as f64 + 0.5, y as f64 + 0.5);
            let (dx, dy) = (px - cx, py - cy);
            let r = js_hypot(&[dx, dy]);
            if r < radius * 0.3 {
                continue;
            }
            let (ux, uy) = ((dx / r) * probe, (dy / r) * probe);
            let gradient = sample_channel(img, 1, px + ux, py + uy) - sample_channel(img, 1, px - ux, py - uy);
            if gradient.abs() > 0.02 {
                edges.push(EdgeSample { dx, dy, ux, uy, gradient });
            }
        }
    }
    // A stable sort, as JavaScript's: equally strong edges keep their order.
    edges.sort_by(|a, b| b.gradient.abs().total_cmp(&a.gradient.abs()));
    edges.truncate(CA_MAX_EDGES);
    edges
}

/// The radial scale of `channel` that best matches green across `edges`.
fn best_scale(img: &LinearImage, edges: &[EdgeSample], channel: usize) -> f64 {
    let (cx, cy) = (img.width as f64 / 2.0, img.height as f64 / 2.0);
    let (mut best, mut best_score) = (0.0, f64::NEG_INFINITY);
    for k in 0..=CA_SEARCH_STEPS {
        let s = -CA_SEARCH_RANGE + (2.0 * CA_SEARCH_RANGE * k as f64) / CA_SEARCH_STEPS as f64;
        let (mut dot, mut norm) = (0.0, 0.0);
        for e in edges {
            let (px, py) = (cx + e.dx * (1.0 + s), cy + e.dy * (1.0 + s));
            let g = sample_channel(img, channel, px + e.ux, py + e.uy) - sample_channel(img, channel, px - e.ux, py - e.uy);
            dot += g * e.gradient;
            norm += g * g;
        }
        let score = if norm > 0.0 { dot / norm.sqrt() } else { f64::NEG_INFINITY };
        if score > best_score + 1e-9 {
            best_score = score;
            best = s;
        }
    }
    best
}

/// Bilinear sample of channel `c` at continuous pixel coordinates (centres at i + 0.5),
/// edge-clamped. The interpolation is written as in auto.ts, which rounds differently from the
/// renderers' bilinear sampling.
fn sample_channel(img: &LinearImage, c: usize, px: f64, py: f64) -> f64 {
    let (w, h) = (img.width as usize, img.height as usize);
    let x = (px - 0.5).clamp(0.0, (w - 1) as f64);
    let y = (py - 0.5).clamp(0.0, (h - 1) as f64);
    let (x0, y0) = (x.floor() as usize, y.floor() as usize);
    let (x1, y1) = ((x0 + 1).min(w - 1), (y0 + 1).min(h - 1));
    let (fx, fy) = (x - x0 as f64, y - y0 as f64);
    let at = |x: usize, y: usize| img.data[(y * w + x) * 4 + c] as f64;
    (at(x0, y0) * (1.0 - fx) + at(x1, y0) * fx) * (1.0 - fy) + (at(x0, y1) * (1.0 - fx) + at(x1, y1) * fx) * fy
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(width: u32, height: u32, f: impl Fn(f64, f64) -> [f64; 3]) -> LinearImage {
        let data = (0..width * height)
            .flat_map(|i| {
                let [r, g, b] = f((i % width) as f64 + 0.5, (i / width) as f64 + 0.5);
                [r as f32, g as f32, b as f32, 1.0]
            })
            .collect();
        LinearImage { width, height, data }
    }

    /// Concentric rings around the centre; red magnified by `red`, blue by `blue` (lateral CA).
    fn ring_chart(width: u32, height: u32, red: f64, blue: f64) -> LinearImage {
        let (cx, cy) = (width as f64 / 2.0, height as f64 / 2.0);
        let ring = |r: f64| 0.3 + 0.25 * (r * std::f64::consts::TAU / 9.0).sin();
        image(width, height, |x, y| {
            let r = (x - cx).hypot(y - cy);
            [ring(r / (1.0 + red)), ring(r), ring(r / (1.0 + blue))]
        })
    }

    #[test]
    fn white_balance_undoes_a_colour_cast() {
        let cast = [1.25, 1.0, 0.7];
        // Grey patches of several brightnesses under the cast, plus clipped and black pixels.
        let img = image(40, 30, |x, y| {
            let level = match (x as u32 / 10, y as u32 / 10) {
                (0, _) => 0.97,
                (1, 0) => 0.0,
                (k, j) => 0.05 + 0.1 * (k + j) as f64,
            };
            cast.map(|c| (c * level).min(1.5))
        });
        let gains = measure_auto_white_balance(&img);
        // Neutral up to the f32 rounding of the pixels.
        let balanced = [0, 1, 2].map(|c| cast[c] * gains[c]);
        assert!((balanced[0] - balanced[1]).abs() < 1e-6 && (balanced[2] - balanced[1]).abs() < 1e-6, "{gains:?}");
        assert!((luma(gains[0], gains[1], gains[2]) - 1.0).abs() < 1e-12);
    }

    #[test]
    fn white_balance_without_evidence_changes_nothing() {
        assert_eq!(measure_auto_white_balance(&image(8, 8, |_, _| [2.0, 2.0, 2.0])), [1.0, 1.0, 1.0]);
        assert_eq!(measure_auto_white_balance(&image(8, 8, |_, _| [f64::NAN, 0.5, 0.5])), [1.0, 1.0, 1.0]);
    }

    #[test]
    fn lateral_ca_measures_the_magnification() {
        let ca = measure_lateral_ca(&ring_chart(320, 240, 0.002, -0.0015));
        let step = 2.0 * CA_SEARCH_RANGE / CA_SEARCH_STEPS as f64;
        assert!((ca.red - 0.002).abs() <= step && (ca.blue + 0.0015).abs() <= step, "{ca:?}");
        assert_eq!(measure_lateral_ca(&ring_chart(320, 240, 0.0, 0.0)), LateralCa::default());
    }

    #[test]
    fn lateral_ca_needs_edges() {
        assert_eq!(measure_lateral_ca(&image(64, 48, |_, _| [0.3, 0.3, 0.3])), LateralCa::default());
        assert_eq!(measure_lateral_ca(&image(3, 2, |x, _| [x / 3.0; 3])), LateralCa::default());
    }

    #[test]
    fn measures_only_what_the_settings_use_and_only_once() {
        let chart = ring_chart(96, 64, 0.003, 0.0);
        let mut analysis = AutoAnalysis::default();
        let mut s = DevelopSettings::default();
        analysis.measure_for(&s, &chart);
        assert_eq!(analysis, AutoAnalysis::default());
        s.white_balance.mode = "auto".into();
        analysis.measure_for(&s, &chart);
        assert!(analysis.white_balance.is_some() && analysis.lateral_ca.is_none());
        s.optics.chromatic_aberration = 50.0;
        analysis.measure_for(&s, &chart);
        assert!(analysis.lateral_ca.is_some_and(|ca| ca.red > 0.0));
        // Kept: another image does not replace a measurement already made.
        let before = analysis;
        analysis.measure_for(&s, &ring_chart(96, 64, 0.0, 0.0));
        assert_eq!(analysis, before);
    }
}
