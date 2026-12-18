//! Final export stage. Port of `src/modules/export/output.ts` (without transparency and
//! watermark): encoded working space → linear → output colour space → transfer curve →
//! optional luminance sharpening → 8- or 16-bit samples.
//!
//! Intermediate values are stored as f32, as the TypeScript Float32Arrays are, so both give the
//! same samples.

use pe_develop::color::{conversion_matrix, decode, ColorSpace};
use pe_develop::cpu::filters::{gaussian_blur_plane, gaussian_kernel, Plane};

use crate::settings::{OutputSharpening, OutputSpace};
use crate::RgbF32;

/// Gamma of Adobe RGB (1998): 2 + 51/256, exactly representable in an ICC u8Fixed8.
pub const ADOBE_GAMMA: f64 = 563.0 / 256.0;

/// Interleaved RGB output samples.
#[derive(Clone, Debug, PartialEq)]
pub enum Samples {
    U8(Vec<u8>),
    U16(Vec<u16>),
}

impl Samples {
    pub fn bit_depth(&self) -> u8 {
        match self {
            Samples::U8(_) => 8,
            Samples::U16(_) => 16,
        }
    }
}

impl OutputSpace {
    pub(crate) fn color_space(self) -> ColorSpace {
        match self {
            OutputSpace::Srgb => ColorSpace::Srgb,
            OutputSpace::DisplayP3 => ColorSpace::DisplayP3,
            OutputSpace::AdobeRgb => ColorSpace::AdobeRgb,
        }
    }

    /// Linear → encoded value (input clamped to 0..1).
    pub fn encode(self, linear: f64) -> f64 {
        let v = linear.clamp(0.0, 1.0);
        match self {
            OutputSpace::AdobeRgb => v.powf(1.0 / ADOBE_GAMMA),
            OutputSpace::Srgb | OutputSpace::DisplayP3 => {
                if v <= 0.0031308 {
                    v * 12.92
                } else {
                    1.055 * v.powf(1.0 / 2.4) - 0.055
                }
            }
        }
    }
}

/// Unsharp-mask strength and Gaussian sigma per sharpening level (screen output).
fn sharpening_params(s: OutputSharpening) -> Option<(f64, f64)> {
    match s {
        OutputSharpening::Off => None,
        OutputSharpening::Low => Some((0.25, 0.7)),
        OutputSharpening::Standard => Some((0.5, 0.7)),
        OutputSharpening::High => Some((0.85, 0.8)),
    }
}

/// Runs `f` on consecutive chunks of `pixels` × `channels` values of `data`, on all cores.
/// `f` gets the index of the chunk's first pixel.
fn par_pixels<T: Send>(data: &mut [T], channels: usize, f: impl Fn(usize, &mut [T]) + Sync) {
    let pixels = data.len() / channels;
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    let chunk = pixels.div_ceil(threads).max(4096);
    std::thread::scope(|scope| {
        for (k, part) in data.chunks_mut(chunk * channels).enumerate() {
            let f = &f;
            scope.spawn(move || f(k * chunk, part));
        }
    });
}

/// Renderer output (sRGB curve on Rec.2020 values) → linear Rec.2020, in place.
pub fn encoded_to_linear(mut img: RgbF32) -> RgbF32 {
    par_pixels(&mut img.data, 3, |_, part| part.iter_mut().for_each(|v| *v = decode(*v as f64) as f32));
    img
}

/// Linear Rec.2020 image → interleaved RGB samples in the output space.
pub fn to_output_samples(linear: &RgbF32, space: OutputSpace, bit_depth: u8, sharpening: OutputSharpening) -> Samples {
    let m = conversion_matrix(ColorSpace::Rec2020, space.color_space());
    let mut encoded = linear.data.clone();
    par_pixels(&mut encoded, 3, |_, part| {
        for p in part.chunks_exact_mut(3) {
            let [r, g, b] = [p[0] as f64, p[1] as f64, p[2] as f64];
            // Out-of-gamut colours are clipped per channel (relative colorimetric).
            p[0] = space.encode(m[0] * r + m[1] * g + m[2] * b) as f32;
            p[1] = space.encode(m[3] * r + m[4] * g + m[5] * b) as f32;
            p[2] = space.encode(m[6] * r + m[7] * g + m[8] * b) as f32;
        }
    });
    if let Some((amount, sigma)) = sharpening_params(sharpening) {
        sharpen_luma(&mut encoded, linear.width, linear.height, amount, sigma);
    }
    if bit_depth == 16 {
        Samples::U16(quantize(&encoded, 65535.0, |v| v as u16))
    } else {
        Samples::U8(quantize(&encoded, 255.0, |v| v as u8))
    }
}

/// Encoded values → integer samples: round(clamp(v, 0, 1) × max).
fn quantize<T: Copy + Default + Send>(encoded: &[f32], max: f64, cast: impl Fn(f64) -> T + Sync) -> Vec<T> {
    let mut out = vec![T::default(); encoded.len()];
    par_pixels(&mut out, 3, |first, part| {
        for (o, &v) in part.iter_mut().zip(&encoded[first * 3..]) {
            *o = cast(((v as f64).clamp(0.0, 1.0) * max).round());
        }
    });
    out
}

/// Unsharp mask on luminance only, so edges do not gain colour fringes.
fn sharpen_luma(encoded: &mut [f32], width: u32, height: u32, amount: f64, sigma: f64) {
    let luma = |p: &[f32]| 0.2126 * p[0] as f64 + 0.7152 * p[1] as f64 + 0.0722 * p[2] as f64;
    let plane = Plane { width, height, data: encoded.chunks_exact(3).map(|p| luma(p) as f32).collect() };
    let blurred = gaussian_blur_plane(&plane, sigma);
    // The web app divides by the blurred alpha weights; for an opaque image that is the same
    // constant everywhere: the kernel's sum after two f32-rounded passes.
    let kernel = gaussian_kernel(sigma);
    let row_sum = kernel.iter().map(|&k| k as f64).sum::<f64>() as f32;
    let weight = kernel.iter().map(|&k| row_sum as f64 * k as f64).sum::<f64>() as f32;
    par_pixels(encoded, 3, |first, part| {
        for (j, p) in part.chunks_exact_mut(3).enumerate() {
            let around = blurred.data[first + j] as f64 / weight as f64;
            let detail = (plane.data[first + j] as f64 - around) * amount;
            p.iter_mut().for_each(|v| *v = (*v as f64 + detail) as f32);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flat(width: u32, height: u32, rgb: [f32; 3]) -> RgbF32 {
        RgbF32 { width, height, data: rgb.repeat((width * height) as usize) }
    }

    #[test]
    fn working_space_srgb_red_is_pure_red_in_srgb() {
        let red = pe_develop::color::apply_mat3(&conversion_matrix(ColorSpace::Srgb, ColorSpace::Rec2020), [1.0, 0.0, 0.0]);
        let img = flat(2, 2, red.map(|v| v as f32));
        let Samples::U8(s) = to_output_samples(&img, OutputSpace::Srgb, 8, OutputSharpening::Off) else { panic!() };
        assert_eq!(&s[..3], &[255, 0, 0]);
    }

    #[test]
    fn sharpening_leaves_flat_areas_alone() {
        let img = flat(16, 16, [0.2, 0.2, 0.2]);
        let off = to_output_samples(&img, OutputSpace::Srgb, 16, OutputSharpening::Off);
        assert_eq!(to_output_samples(&img, OutputSpace::Srgb, 16, OutputSharpening::High), off);
    }
}
