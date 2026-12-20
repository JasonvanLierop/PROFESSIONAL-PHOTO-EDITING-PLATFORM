//! CPU reference renderer: the specification the GPU renderer must match. Port of
//! `src/modules/develop/pipeline/cpuRenderer.ts` and `pixelOps.ts`: retouching (on the source),
//! geometry resampling (crop, perspective, lens corrections), linear stage (white balance,
//! exposure, calibration), noise reduction, tone (dehaze, tone LUT), colour stage (clarity,
//! texture, colour adjustments), masks (local adjustments), creative looks, final stage
//! (sharpening, vignette, grain), background replacement and the output transform. See
//! pipeline.rs for how the blur passes split the per-pixel stages.
//!
//! Like the TypeScript renderer, every stage stores its result as f32 (the TS pipeline keeps
//! images in Float32Arrays between passes), so both give the same values.

pub mod background;
mod color_stage;
pub mod creative;
pub mod dehaze;
pub mod filters;
mod final_stage;
mod geometry;
pub mod masks;
mod noise;
mod noise_reduction;
mod point_color;

pub use color_stage::color_stage;
pub use final_stage::final_stage;

use crate::background::Replacement;
use crate::color::{conversion_matrix, decode, encode, ColorSpace, Mat3, Vec3};
use crate::params::RenderParams;
use crate::pipeline::{Segment, Stage};
use crate::retouch::apply_retouch;
use crate::tone_lut::{sample_lut, MASTER_DOMAIN};
use crate::{f32r, LinearImage};
use background::{background_stage, BackgroundBuffers};
use creative::{creative_stage, light_buffers, LightBuffers};
use dehaze::{dark_channel, dehaze, estimate_atmosphere, stats_proxy, NO_ATMOSPHERE, STATS_PROXY_SIZE};
use filters::{blurred_luma, ReducedPlane};
use geometry::resampler;
use masks::masks_stage;
use noise_reduction::noise_reduction;

/// Encoded working-space RGB between two passes, 3 floats per pixel, row-major.
#[derive(Clone, Debug)]
pub struct RgbImage {
    pub width: u32,
    pub height: u32,
    pub data: Vec<f32>,
}

impl RgbImage {
    #[inline]
    pub fn pixel(&self, x: u32, y: u32) -> [f64; 3] {
        let i = (y as usize * self.width as usize + x as usize) * 3;
        [self.data[i] as f64, self.data[i + 1] as f64, self.data[i + 2] as f64]
    }
}

/// Computes `f(x, y)` for every pixel of a `width` × `height` image, `C` floats per pixel, on
/// all available cores.
pub(crate) fn par_map<const C: usize>(width: u32, height: u32, f: impl Fn(u32, u32) -> [f32; C] + Sync) -> Vec<f32> {
    par_map2::<C, 0>(width, height, |x, y| (f(x, y), [])).0
}

/// Like [`par_map`], with two outputs: `A` and `B` floats per pixel (`A` > 0).
pub(crate) fn par_map2<const A: usize, const B: usize>(width: u32, height: u32, f: impl Fn(u32, u32) -> ([f32; A], [f32; B]) + Sync) -> (Vec<f32>, Vec<f32>) {
    let w = width as usize;
    let n = w * height as usize;
    let (mut out_a, mut out_b) = (vec![0f32; n * A], vec![0f32; n * B]);
    let threads = std::thread::available_parallelism().map(|t| t.get()).unwrap_or(1);
    let chunk = n.div_ceil(threads).max(1);
    std::thread::scope(|scope| {
        let mut rest_b = out_b.as_mut_slice();
        for (ci, part_a) in out_a.chunks_mut(chunk * A).enumerate() {
            let (part_b, tail) = std::mem::take(&mut rest_b).split_at_mut(part_a.len() / A * B);
            rest_b = tail;
            let f = &f;
            scope.spawn(move || {
                for j in 0..part_a.len() / A {
                    let pixel = ci * chunk + j;
                    let (a, b) = f((pixel % w) as u32, (pixel / w) as u32);
                    part_a[j * A..(j + 1) * A].copy_from_slice(&a);
                    part_b[j * B..(j + 1) * B].copy_from_slice(&b);
                }
            });
        }
    });
    (out_a, out_b)
}

/// Stage A: linear working RGB → white balance, exposure, calibration → encoded.
#[inline]
pub fn linear_stage(rgb: [f64; 3], m: &Mat3) -> [f64; 3] {
    let r = m[0] * rgb[0] + m[1] * rgb[1] + m[2] * rgb[2];
    let g = m[3] * rgb[0] + m[4] * rgb[1] + m[5] * rgb[2];
    let b = m[6] * rgb[0] + m[7] * rgb[1] + m[8] * rgb[2];
    [encode(r.max(0.0)), encode(g.max(0.0)), encode(b.max(0.0))]
}

/// Stage Tone: dehaze (in linear light) then the global tone LUT. Input/output encoded. `dark` is
/// the dark channel at this pixel (only read for positive dehaze).
#[inline]
pub fn tone_stage(input: [f64; 3], dark: f64, atmosphere: Vec3, p: &RenderParams) -> [f64; 3] {
    let c = if p.dehaze != 0.0 { dehaze(input, p.dehaze, dark, atmosphere) } else { input };
    let lut = &p.tone_lut;
    let t = [sample_lut(lut, 0, c[0], MASTER_DOMAIN), sample_lut(lut, 0, c[1], MASTER_DOMAIN), sample_lut(lut, 0, c[2], MASTER_DOMAIN)];
    [sample_lut(lut, 1, t[0], 1.0), sample_lut(lut, 2, t[1], 1.0), sample_lut(lut, 3, t[2], 1.0)]
}

/// Encoded working value → encoded output space value (clamped 0..1).
#[inline]
pub fn output_stage(e: [f64; 3], to_output: &Mat3) -> [f64; 3] {
    let l = [decode(e[0]), decode(e[1]), decode(e[2])];
    let m = to_output;
    [
        encode(m[0] * l[0] + m[1] * l[1] + m[2] * l[2]).clamp(0.0, 1.0),
        encode(m[3] * l[0] + m[4] * l[1] + m[5] * l[2]).clamp(0.0, 1.0),
        encode(m[6] * l[0] + m[7] * l[1] + m[8] * l[2]).clamp(0.0, 1.0),
    ]
}

/// What the per-pixel stages read from the blur passes of a render.
struct BlurPlanes {
    atmosphere: Vec3,
    dark: Option<ReducedPlane>,
    clarity: Option<ReducedPlane>,
    texture: Option<ReducedPlane>,
    sharpen: Option<ReducedPlane>,
    /// Blurred luma of the colour-stage image, for masks with Clarity.
    mask_clarity: Option<ReducedPlane>,
    /// Light buffers of the creative looks, made from the image that leaves the masks stage.
    light: LightBuffers,
    /// Subject coverage and background estimates, made from the image that leaves the final
    /// stage.
    background: Option<BackgroundBuffers>,
}

/// Value of an optional plane at pixel (x, y); 0 when the pass is off (the stage ignores it).
fn plane_at(plane: &Option<ReducedPlane>, x: u32, y: u32) -> f64 {
    plane.as_ref().map_or(0.0, |pl| pl.at(x as f64, y as f64))
}

/// Runs the stages of `segment` on one pixel. Every stage rounds its result to f32.
#[inline]
fn render_segment_pixel(input: [f64; 3], segment: Segment, x: u32, y: u32, p: &RenderParams, planes: &BlurPlanes) -> [f32; 3] {
    let mut c = input;
    if segment.contains(Stage::Linear) {
        c = linear_stage(c, &p.linear_matrix).map(f32r);
    }
    if segment.contains(Stage::Tone) {
        c = tone_stage(c, plane_at(&planes.dark, x, y), planes.atmosphere, p).map(f32r);
    }
    if segment.contains(Stage::Color) {
        c = color_stage(c, plane_at(&planes.clarity, x, y), plane_at(&planes.texture, x, y), p).map(f32r);
    }
    if segment.contains(Stage::Masks) && !p.masks.is_empty() {
        c = masks_stage(c, x, y, plane_at(&planes.mask_clarity, x, y), p).map(f32r);
    }
    if segment.contains(Stage::Creative) && p.creative.is_active() {
        c = creative_stage(c, x, y, &planes.light, p).map(f32r);
    }
    if segment.contains(Stage::Final) {
        let edge = match &planes.sharpen {
            Some(sharp) if p.sharpen_masking > 0.0 => sharp.edge_strength(x as f64, y as f64),
            _ => 0.0,
        };
        c = final_stage(c, plane_at(&planes.sharpen, x, y), edge, x, y, p).map(f32r);
    }
    if let (true, Some(bg), Some(buffers)) = (segment.contains(Stage::Background), &p.background, &planes.background) {
        c = background_stage(c, x, y, buffers, bg).map(f32r);
    }
    c.map(|v| v as f32)
}

/// Result of a CPU render: encoded working-space RGB and encoded output-space RGB (3 floats
/// per pixel each).
pub struct CpuOutput {
    pub width: u32,
    pub height: u32,
    pub encoded: Vec<f32>,
    pub output: Vec<f32>,
    /// Straight alpha per pixel where the background is removed; None when the image is opaque.
    pub alpha: Option<Vec<f32>>,
}

/// Renders the supported pipeline on the CPU, on all available cores. `p` must have been built
/// for the size of `src`; the output has the crop's size (`p.output_size()`).
pub fn render_cpu(src: &LinearImage, p: &RenderParams, output_space: ColorSpace) -> CpuOutput {
    render_retouched(src, &apply_retouch(src, &p.retouch), p, output_space)
}

/// Like [`render_cpu`], for a source whose retouch spots are already drawn (`retouched`, which a
/// [`RetouchPatcher`](crate::retouch::RetouchPatcher) keeps up to date). Image statistics (the
/// Dehaze atmosphere) come from the `original`, as in the web app.
pub fn render_retouched(original: &LinearImage, retouched: &LinearImage, p: &RenderParams, output_space: ColorSpace) -> CpuOutput {
    let src = retouched;
    p.assert_source_size(src.width, src.height);
    let (w, h) = p.output_size();
    let mut planes = BlurPlanes {
        atmosphere: if p.dehaze != 0.0 { estimate_atmosphere(&stats_proxy(original, STATS_PROXY_SIZE), &p.linear_matrix) } else { NO_ATMOSPHERE },
        dark: None,
        clarity: None,
        texture: None,
        sharpen: None,
        mask_clarity: None,
        light: LightBuffers::default(),
        background: None,
    };
    let to_output = conversion_matrix(ColorSpace::Rec2020, output_space);
    let segments = p.segments();
    let resample = resampler(src, &p.geometry);
    // The output of the previous segment; None before the first one (which resamples the source).
    let mut image: Option<RgbImage> = None;
    for (k, &segment) in segments.iter().enumerate() {
        if let Some(img) = image.as_mut() {
            // The blur passes between the previous segment and this one.
            match segment.first {
                Stage::Linear => unreachable!("the linear stage starts the first segment"),
                Stage::Tone => {
                    if p.noise_reduction_active() {
                        *img = noise_reduction(img, p);
                    }
                    if p.dark_channel_needed() {
                        planes.dark = Some(dark_channel(img, planes.atmosphere));
                    }
                }
                Stage::Color => {
                    planes.clarity = (p.clarity != 0.0).then(|| blurred_luma(img, p.clarity_sigma));
                    planes.texture = (p.texture != 0.0).then(|| blurred_luma(img, p.texture_sigma));
                }
                Stage::Masks => planes.mask_clarity = Some(blurred_luma(img, p.clarity_sigma)),
                Stage::Creative => planes.light = light_buffers(img, &p.creative),
                Stage::Final => planes.sharpen = Some(blurred_luma(img, p.sharpen_sigma)),
                Stage::Background => planes.background = p.background.as_ref().map(|bg| BackgroundBuffers::new(img, &p.geometry, bg)),
            }
        }
        let input = |x: u32, y: u32| match &image {
            Some(img) => img.pixel(x, y),
            None => resample(x, y),
        };
        if k + 1 < segments.len() {
            let data = par_map(w, h, |x, y| render_segment_pixel(input(x, y), segment, x, y, p, &planes));
            image = Some(RgbImage { width: w, height: h, data });
        } else {
            // The last segment also converts to the output space.
            let (encoded, output) = par_map2(w, h, |x, y| {
                let e = render_segment_pixel(input(x, y), segment, x, y, p, &planes);
                (e, output_stage(e.map(|v| v as f64), &to_output).map(|v| v as f32))
            });
            let removed = p.background.as_ref().is_some_and(|bg| bg.replacement == Replacement::Remove);
            let alpha = planes.background.as_ref().filter(|_| removed).map(BackgroundBuffers::alpha);
            return CpuOutput { width: w, height: h, encoded, output, alpha };
        }
    }
    unreachable!("a render has at least one segment")
}
