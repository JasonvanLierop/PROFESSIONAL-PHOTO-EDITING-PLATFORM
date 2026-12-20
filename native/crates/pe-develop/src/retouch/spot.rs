//! Drawing one spot: port of the per-spot part of pipeline/retouchOps.ts.
//!
//! - Clone copies the source area onto the target area.
//! - Heal copies the source area and adds a smooth correction so that its colour and brightness
//!   match the target's surroundings: the difference between the two areas' borders is spread
//!   over the inside by harmonic (membrane) interpolation, computed with the Poisson kernel of
//!   the disc. Texture comes from the source, tone from the target.
//! - Remove copies texture from around the spot along a fill field (inpaint.rs).
//! - Red eye pulls the red channel of strongly red pixels down to the other channels and darkens
//!   them.
//!
//! Every spot reads the original pixels only, in f64 maths, and blends into the patch it is drawn
//! on, which holds f32 values like the web app's Float32Arrays.

use std::sync::Arc;

use super::inpaint::{fill_sources, InpaintField};
use super::{RetouchSpot, SpotKind};
use crate::color::smoothstep;
use crate::js_math::{js_cos_sin, js_hypot, js_number_string};
use crate::LinearImage;

/// Number of border samples of the heal correction.
const BORDER_SAMPLES: usize = 96;
/// The correction is evaluated no closer to the border than this (the kernel gets spiky there).
const MAX_RHO: f64 = 0.92;
/// Grid spacing (in radii) of the heal correction. It is smooth, so it is interpolated in
/// between: 33 × 33 nodes per spot however large, instead of 96 kernel terms per pixel.
const CORRECTION_STEP: f64 = 1.0 / 16.0;

/// Pixel rectangle; x1 and y1 are exclusive.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Rect {
    pub x0: usize,
    pub y0: usize,
    pub x1: usize,
    pub y1: usize,
}

impl Rect {
    pub fn width(&self) -> usize {
        self.x1.saturating_sub(self.x0)
    }

    pub fn height(&self) -> usize {
        self.y1.saturating_sub(self.y0)
    }

    pub fn is_empty(&self) -> bool {
        self.width() == 0 || self.height() == 0
    }

    pub fn intersect(&self, other: &Rect) -> Option<Rect> {
        let r = Rect { x0: self.x0.max(other.x0), y0: self.y0.max(other.y0), x1: self.x1.min(other.x1), y1: self.y1.min(other.y1) };
        (!r.is_empty()).then_some(r)
    }

    pub fn union(&self, other: &Rect) -> Rect {
        Rect { x0: self.x0.min(other.x0), y0: self.y0.min(other.y0), x1: self.x1.max(other.x1), y1: self.y1.max(other.y1) }
    }
}

/// The spot's radius in pixels of a `width` × `height` image.
pub(super) fn radius_px(spot: &RetouchSpot, width: u32, height: u32) -> f64 {
    (spot.radius * width.max(height) as f64).max(0.5)
}

/// The spot's centre in pixels.
pub(super) fn centre_px(spot: &RetouchSpot, width: u32, height: u32) -> (f64, f64) {
    (spot.x * width as f64, spot.y * height as f64)
}

/// The pixels a spot writes to, clipped to the image.
pub(super) fn spot_rect(spot: &RetouchSpot, width: u32, height: u32) -> Rect {
    let r = radius_px(spot, width, height);
    let (cx, cy) = centre_px(spot, width, height);
    // `as usize` saturates at 0.
    Rect {
        x0: (cx - r).floor() as usize,
        y0: (cy - r).floor() as usize,
        x1: (cx + r).ceil().min(width as f64) as usize,
        y1: (cy + r).ceil().min(height as f64) as usize,
    }
}

/// The pixels of `target` that `spot` draws (none at zero opacity).
pub(super) fn spot_area(spot: &RetouchSpot, width: u32, height: u32, target: &Rect) -> Option<Rect> {
    if spot.opacity <= 0.0 {
        return None;
    }
    spot_rect(spot, width, height).intersect(target)
}

/// Bilinear RGB sample at continuous pixel coordinates (pixel centres at i + 0.5), edge-clamped.
pub(super) fn sample_rgb(img: &LinearImage, px: f64, py: f64) -> [f64; 3] {
    let (w, h) = (img.width as usize, img.height as usize);
    let x = (px - 0.5).max(0.0).min((w - 1) as f64);
    let y = (py - 0.5).max(0.0).min((h - 1) as f64);
    let (x0, y0) = (x.floor() as usize, y.floor() as usize);
    let (x1, y1) = ((x0 + 1).min(w - 1), (y0 + 1).min(h - 1));
    let (fx, fy) = (x - x0 as f64, y - y0 as f64);
    let texel = |xx: usize, yy: usize, c: usize| img.data[(yy * w + xx) * 4 + c] as f64;
    std::array::from_fn(|c| {
        let top = texel(x0, y0, c) + (texel(x1, y0, c) - texel(x0, y0, c)) * fx;
        let bottom = texel(x0, y1, c) + (texel(x1, y1, c) - texel(x0, y1, c)) * fx;
        top + (bottom - top) * fy
    })
}

/// Border difference (target minus source) per border direction, averaged over a thin ring and
/// smoothed along the border so single noisy pixels do not show up as streaks.
struct Border {
    /// (cos, sin) of each direction.
    directions: [(f64, f64); BORDER_SAMPLES],
    diff: [[f64; 3]; BORDER_SAMPLES],
}

fn border_difference(orig: &LinearImage, centre: (f64, f64), source: (f64, f64), r: f64) -> Border {
    let n = BORDER_SAMPLES;
    let directions: [(f64, f64); BORDER_SAMPLES] = std::array::from_fn(|k| js_cos_sin((k as f64 / n as f64) * std::f64::consts::PI * 2.0));
    let ring = (r * 0.05).max(1.0);
    let radii = [r - ring, r, r + ring];
    let mut raw = [[0.0; 3]; BORDER_SAMPLES];
    for (sum, &(cos, sin)) in raw.iter_mut().zip(&directions) {
        for rr in radii {
            let t = sample_rgb(orig, centre.0 + rr * cos, centre.1 + rr * sin);
            let s = sample_rgb(orig, source.0 + rr * cos, source.1 + rr * sin);
            for c in 0..3 {
                sum[c] += (t[c] - s[c]) / radii.len() as f64;
            }
        }
    }
    let diff = std::array::from_fn(|k| {
        let (prev, next) = (&raw[(k + n - 1) % n], &raw[(k + 1) % n]);
        std::array::from_fn(|c| 0.25 * prev[c] + 0.5 * raw[k][c] + 0.25 * next[c])
    });
    Border { directions, diff }
}

/// The heal correction (harmonic interpolation of the border difference) on a coarse grid over
/// the spot's bounding square: node (i, j) lies at (cx − r + i·step, cy − r + j·step).
pub(super) struct CorrectionGrid {
    n: usize,
    step: f64,
    values: Vec<[f64; 3]>,
}

impl CorrectionGrid {
    /// The correction for heal spot `spot` of `orig`.
    pub fn new(orig: &LinearImage, spot: &RetouchSpot) -> Self {
        let (width, height) = (orig.width, orig.height);
        let r = radius_px(spot, width, height);
        let source = (spot.sx * width as f64, spot.sy * height as f64);
        let border = border_difference(orig, centre_px(spot, width, height), source, r);
        let step = (r * CORRECTION_STEP).max(1.0);
        let n = ((2.0 * r) / step).ceil() as usize + 1;
        let mut values = Vec::with_capacity(n * n);
        for j in 0..n {
            for i in 0..n {
                let dx = -r + i as f64 * step;
                let dy = -r + j as f64 * step;
                let d = js_hypot(&[dx, dy]);
                // Nodes outside the evaluated disc take the value at its edge (keeps the kernel smooth).
                let scale = if d / r > MAX_RHO { (MAX_RHO * r) / d } else { 1.0 };
                let ux = (dx * scale) / r;
                let uy = (dy * scale) / r;
                let rho2 = ux * ux + uy * uy;
                let (mut sum, mut value) = (0.0, [0.0; 3]);
                for (&(cos, sin), diff) in border.directions.iter().zip(&border.diff) {
                    let kernel = (1.0 - rho2) / (1.0 - 2.0 * (ux * cos + uy * sin) + rho2);
                    sum += kernel;
                    for c in 0..3 {
                        value[c] += kernel * diff[c];
                    }
                }
                values.push(value.map(|v| v / sum));
            }
        }
        CorrectionGrid { n, step, values }
    }

    /// `copied` (a pixel copied from the source area) corrected at (dx, dy) from the spot's
    /// centre: the grid interpolated bilinearly.
    fn correct(&self, copied: [f64; 3], dx: f64, dy: f64, r: f64) -> [f64; 3] {
        let last = self.n as f64 - 1.000001;
        let gx = ((dx + r) / self.step).max(0.0).min(last);
        let gy = ((dy + r) / self.step).max(0.0).min(last);
        let (i0, j0) = (gx.floor() as usize, gy.floor() as usize);
        let (fx, fy) = (gx - i0 as f64, gy - j0 as f64);
        let v = |i: usize, j: usize| &self.values[j * self.n + i];
        let (v00, v10, v01, v11) = (v(i0, j0), v(i0 + 1, j0), v(i0, j0 + 1), v(i0 + 1, j0 + 1));
        std::array::from_fn(|c| {
            let top = v00[c] + (v10[c] - v00[c]) * fx;
            let bottom = v01[c] + (v11[c] - v01[c]) * fx;
            (copied[c] + top + (bottom - top) * fy).max(0.0)
        })
    }
}

/// What drawing a spot needs besides the original pixels: its heal correction or removal fill.
pub(super) enum SpotWork {
    Heal(CorrectionGrid),
    /// None: nothing around the spot to copy from, so it draws nothing.
    Fill(Option<Arc<InpaintField>>),
    /// Clone and red eye need nothing.
    Nothing,
}

/// Seed of a removal's fill: the same spot always gets the same fill. FNV-1a over the spot's
/// position and size as JavaScript prints them.
pub(super) fn spot_seed(spot: &RetouchSpot) -> u32 {
    let key = format!("{}|{}|{}", js_number_string(spot.x), js_number_string(spot.y), js_number_string(spot.radius));
    key.bytes().fold(2_166_136_261u32, |h, b| (h ^ b as u32).wrapping_mul(16_777_619))
}

/// A rectangle of pixels (RGBA f32) of an image.
#[derive(Clone, Debug, PartialEq)]
pub struct Patch {
    pub rect: Rect,
    /// Row-major over `rect`, 4 floats per pixel.
    pub data: Vec<f32>,
}

impl Patch {
    /// `rect` of `img`, copied.
    pub(super) fn copy_of(img: &LinearImage, rect: Rect) -> Patch {
        let w = img.width as usize;
        let mut data = Vec::with_capacity(rect.width() * rect.height() * 4);
        for y in rect.y0..rect.y1 {
            data.extend_from_slice(&img.data[(y * w + rect.x0) * 4..(y * w + rect.x1) * 4]);
        }
        Patch { rect, data }
    }

    /// The patch's rows: image row number and RGBA values.
    pub fn rows(&self) -> impl Iterator<Item = (usize, &[f32])> {
        // (An empty patch has no rows.)
        (self.rect.y0..).zip(self.data.chunks_exact(self.rect.width().max(1) * 4))
    }

    /// Writes the patch over its place in `image` (the image it was made for).
    pub fn write_into(&self, image: &mut LinearImage) {
        let (w, x0) = (image.width as usize, self.rect.x0);
        for (y, row) in self.rows() {
            image.data[(y * w + x0) * 4..(y * w + x0) * 4 + row.len()].copy_from_slice(row);
        }
    }

    /// Draws `spot` (prepared as `work`) on the pixels `area` of the patch, from `orig`.
    pub(super) fn draw(&mut self, orig: &LinearImage, spot: &RetouchSpot, area: Rect, work: &SpotWork) {
        let (fill, grid) = match work {
            SpotWork::Fill(None) => return,
            SpotWork::Fill(Some(fill)) => (Some(&**fill), None),
            SpotWork::Heal(grid) => (None, Some(grid)),
            SpotWork::Nothing => (None, None),
        };
        let (width, height) = (orig.width, orig.height);
        let r = radius_px(spot, width, height);
        let (cx, cy) = centre_px(spot, width, height);
        let (sx, sy) = (spot.sx * width as f64, spot.sy * height as f64);
        let inner = r * (1.0 - spot.feather / 100.0);
        let opacity = spot.opacity / 100.0;
        let darken = 1.0 - 0.85 * (spot.darken / 100.0);
        let src = &orig.data;
        for y in area.y0..area.y1 {
            for x in area.x0..area.x1 {
                let dx = x as f64 + 0.5 - cx;
                let dy = y as f64 + 0.5 - cy;
                let d = js_hypot(&[dx, dy]);
                if d >= r {
                    continue;
                }
                let w = (if d <= inner { 1.0 } else { 1.0 - smoothstep(inner, r, d) }) * opacity;
                if w <= 0.0 {
                    continue;
                }
                let i = (y * width as usize + x) * 4;
                let value = match spot.kind {
                    SpotKind::RedEye => {
                        let [red, green, blue] = [src[i], src[i + 1], src[i + 2]].map(f64::from);
                        let redness = if red > 1e-6 { (red - green.max(blue)) / red } else { 0.0 };
                        let k = smoothstep(0.3, 0.6, redness);
                        [red + ((green + blue) * 0.5 * darken - red) * k, green * (1.0 + (darken - 1.0) * k), blue * (1.0 + (darken - 1.0) * k)]
                    }
                    SpotKind::Remove => {
                        let Some(fill) = fill else { return };
                        let sources = fill_sources(fill, x as f64 + 0.5, y as f64 + 0.5);
                        if sources.is_empty() {
                            continue;
                        }
                        let mut sum = [0.0; 3];
                        for &[px, py, weight] in &sources {
                            let rgb = sample_rgb(orig, px, py);
                            for c in 0..3 {
                                sum[c] += rgb[c] * weight;
                            }
                        }
                        sum
                    }
                    SpotKind::Heal | SpotKind::Clone => {
                        let copied = sample_rgb(orig, sx + dx, sy + dy);
                        grid.map_or(copied, |grid| grid.correct(copied, dx, dy, r))
                    }
                    SpotKind::Unknown => return,
                };
                let o = ((y - self.rect.y0) * self.rect.width() + (x - self.rect.x0)) * 4;
                for (c, v) in value.into_iter().enumerate() {
                    let old = self.data[o + c] as f64;
                    self.data[o + c] = (old + (v - old) * w) as f32;
                }
            }
        }
    }
}
