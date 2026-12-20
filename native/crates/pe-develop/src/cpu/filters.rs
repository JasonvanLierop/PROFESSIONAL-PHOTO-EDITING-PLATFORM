//! Spatial filters. Port of `src/modules/develop/pipeline/filters.ts` and the plane helpers of
//! `image.ts`. The GPU renderer uses the same plans and kernel weights (shaders/filters.wgsl
//! follows the same block boundaries, kernel radius and edge clamping).
//!
//! Planes are stored as f32, like the TypeScript Float32Arrays, so both give the same values.

use super::{par_map, RgbImage};
use crate::color::luma;

/// Largest Gaussian kernel radius used by any pass. Larger blurs run at reduced resolution.
pub const MAX_KERNEL_RADIUS: usize = 24;

/// Single-channel float image (luma, dark channel), row-major.
#[derive(Clone, Debug)]
pub struct Plane {
    pub width: u32,
    pub height: u32,
    pub data: Vec<f32>,
}

impl Plane {
    /// Bilinear sample at continuous pixel coordinates (pixel centres at i + 0.5), edge-clamped.
    pub fn sample(&self, px: f64, py: f64) -> f64 {
        let (w, h) = (self.width as usize, self.height as usize);
        let x = (px - 0.5).clamp(0.0, (w - 1) as f64);
        let y = (py - 0.5).clamp(0.0, (h - 1) as f64);
        let (x0, y0) = (x.floor() as usize, y.floor() as usize);
        let (x1, y1) = ((x0 + 1).min(w - 1), (y0 + 1).min(h - 1));
        let (fx, fy) = (x - x0 as f64, y - y0 as f64);
        let at = |x: usize, y: usize| self.data[y * w + x] as f64;
        let (a, b, c, d) = (at(x0, y0), at(x1, y0), at(x0, y1), at(x1, y1));
        (a + (b - a) * fx) * (1.0 - fy) + (c + (d - c) * fx) * fy
    }
}

/// A plane computed at 1/`factor` of the image resolution.
#[derive(Clone, Debug)]
pub struct ReducedPlane {
    pub plane: Plane,
    pub factor: u32,
}

impl ReducedPlane {
    /// Value at the centre of full-resolution pixel (x, y); x and y may lie one pixel outside.
    pub fn at(&self, x: f64, y: f64) -> f64 {
        let f = self.factor as f64;
        self.plane.sample((x + 0.5) / f, (y + 0.5) / f)
    }

    /// Central-difference gradient magnitude at full-resolution pixel (x, y).
    pub fn edge_strength(&self, x: f64, y: f64) -> f64 {
        let gx = self.at(x + 1.0, y) - self.at(x - 1.0, y);
        let gy = self.at(x, y + 1.0) - self.at(x, y - 1.0);
        gx.hypot(gy)
    }
}

/// How a blur of `sigma` full-resolution pixels is done: downsample factor and remaining sigma.
pub fn blur_plan(sigma: f64) -> (u32, f64) {
    let factor = (sigma / (MAX_KERNEL_RADIUS as f64 / 3.0)).ceil().max(1.0);
    (factor as u32, sigma / factor)
}

pub fn kernel_radius(sigma: f64) -> usize {
    ((sigma * 3.0).ceil().max(1.0) as usize).min(MAX_KERNEL_RADIUS)
}

/// Normalised 1D Gaussian weights for offsets -radius..=radius (f32, as the TS Float32Array).
pub fn gaussian_kernel(sigma: f64) -> Vec<f32> {
    let radius = kernel_radius(sigma) as i64;
    let weights: Vec<f64> = (-radius..=radius).map(|i| (-((i * i) as f64) / (2.0 * sigma * sigma)).exp()).collect();
    // As in TypeScript: the sum is taken before rounding, the division of the stored f32 weight.
    let sum: f64 = weights.iter().sum();
    weights.iter().map(|&w| (w as f32 as f64 / sum) as f32).collect()
}

/// Size of an image downsampled by `factor` (partial blocks at the edges count).
pub fn reduced_size(width: u32, height: u32, factor: u32) -> (u32, u32) {
    (width.div_ceil(factor), height.div_ceil(factor))
}

/// Reduces each `factor` × `factor` block of the image with `block(x0..x1, y0..y1)`.
pub fn reduce_blocks(img: &RgbImage, factor: u32, block: impl Fn(std::ops::Range<u32>, std::ops::Range<u32>) -> f32 + Sync) -> Plane {
    let (w, h) = reduced_size(img.width, img.height, factor);
    let data = par_map(w, h, |bx, by| {
        let xs = bx * factor..((bx + 1) * factor).min(img.width);
        let ys = by * factor..((by + 1) * factor).min(img.height);
        [block(xs, ys)]
    });
    Plane { width: w, height: h, data }
}

/// Average luma of each block (`downsampleLuma`).
pub fn downsample_luma(img: &RgbImage, factor: u32) -> Plane {
    reduce_blocks(img, factor, |xs, ys| {
        let mut sum = 0.0;
        let mut n = 0.0;
        for y in ys {
            for x in xs.clone() {
                let [r, g, b] = img.pixel(x, y);
                sum += luma(r, g, b);
                n += 1.0;
            }
        }
        (sum / n) as f32
    })
}

/// Separable Gaussian blur of a plane, edge-clamped (`gaussianBlurPlane`).
pub fn gaussian_blur_plane(plane: &Plane, sigma: f64) -> Plane {
    let k = gaussian_kernel(sigma);
    let r = (k.len() / 2) as i64;
    let (w, h) = (plane.width as i64, plane.height as i64);
    let pass = |src: &[f32], horizontal: bool| {
        par_map(plane.width, plane.height, |x, y| {
            let (x, y) = (x as i64, y as i64);
            let mut s = 0.0;
            for (i, &weight) in (-r..=r).zip(&k) {
                let j = if horizontal { y * w + (x + i).clamp(0, w - 1) } else { (y + i).clamp(0, h - 1) * w + x };
                s += src[j as usize] as f64 * weight as f64;
            }
            [s as f32]
        })
    };
    let tmp = pass(&plane.data, true);
    Plane { width: plane.width, height: plane.height, data: pass(&tmp, false) }
}

/// Blurred luma at a full-resolution sigma, computed at reduced resolution when large.
pub fn blurred_luma(img: &RgbImage, sigma: f64) -> ReducedPlane {
    let (factor, sigma) = blur_plan(sigma);
    ReducedPlane { plane: gaussian_blur_plane(&downsample_luma(img, factor), sigma), factor }
}

/// `C` values per pixel blurred at reduced resolution, one plane per channel: the light buffers
/// of the creative looks and the background estimates (`blurBuffer`, which blurs the channels
/// of a buffer one by one like this).
pub struct BlurredChannels<const C: usize> {
    pub channels: [ReducedPlane; C],
}

impl<const C: usize> BlurredChannels<C> {
    /// Averages `value(x, y)` (f64 sums, stored as f32) over the factor × factor blocks of a
    /// `width` × `height` image, then blurs every channel like the luma planes: the plan of a
    /// blur of `sigma` full-resolution pixels.
    pub fn new(width: u32, height: u32, sigma: f64, value: impl Fn(u32, u32) -> [f64; C] + Sync) -> Self {
        let (factor, sigma) = blur_plan(sigma);
        let (w, h) = reduced_size(width, height, factor);
        let blocks = par_map::<C>(w, h, |bx, by| {
            let (mut sum, mut n) = ([0.0; C], 0.0);
            for y in by * factor..((by + 1) * factor).min(height) {
                for x in bx * factor..((bx + 1) * factor).min(width) {
                    let v = value(x, y);
                    for c in 0..C {
                        sum[c] += v[c];
                    }
                    n += 1.0;
                }
            }
            sum.map(|s| (s / n) as f32)
        });
        let channels = std::array::from_fn(|c| {
            let plane = Plane { width: w, height: h, data: blocks.iter().skip(c).step_by(C).copied().collect() };
            ReducedPlane { plane: gaussian_blur_plane(&plane, sigma), factor }
        });
        BlurredChannels { channels }
    }

    /// Bilinear read at full-resolution pixel (x, y) (`sampleLight`, `sampleBuffer`).
    pub fn at(&self, x: u32, y: u32) -> [f64; C] {
        self.channels.each_ref().map(|c| c.at(x as f64, y as f64))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kernel_is_normalised_and_capped() {
        let k = gaussian_kernel(1.5);
        assert_eq!(k.len(), 2 * 5 + 1);
        assert!((k.iter().map(|&w| w as f64).sum::<f64>() - 1.0).abs() < 1e-6);
        assert_eq!(gaussian_kernel(20.0).len(), 2 * MAX_KERNEL_RADIUS + 1);
        assert_eq!(blur_plan(30.0), (4, 7.5));
        assert_eq!(blur_plan(0.3), (1, 0.3));
    }
}
