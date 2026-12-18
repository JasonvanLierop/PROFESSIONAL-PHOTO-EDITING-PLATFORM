//! Creative stage: port of the light buffers (`lightBuffers`) and of `creativeStage` in
//! `pipeline/creative.ts`. Input/output encoded; the looks themselves work in linear light.

use super::filters::{blur_plan, gaussian_blur_plane, reduced_size, Plane, ReducedPlane};
use super::{par_map, RgbImage};
use crate::color::{decode, encode, luma, smoothstep, Vec3};
use crate::creative::{CreativeParams, LightSet, LightSpec, Spread, FLARE_COLOR, HALATION_COLOR, TILT_RAMP};
use crate::params::RenderParams;

/// Linear light blurred at reduced resolution: one plane per colour channel. Like the TypeScript
/// Float32Arrays the planes hold f32 values.
pub struct LightBuffer {
    pub channels: [ReducedPlane; 3],
}

impl LightBuffer {
    /// Bilinear RGB read at full-resolution pixel (x, y) (`sampleLight`).
    pub fn at(&self, x: u32, y: u32) -> Vec3 {
        self.channels.each_ref().map(|c| c.at(x as f64, y as f64))
    }
}

/// The light buffers of a render; None where a look is off.
pub type LightBuffers = LightSet<Option<LightBuffer>>;

/// The part of a linear pixel that a buffer of this kind spreads (`spreadSource`).
fn spread_source(lin: Vec3, spread: Spread, glow_threshold: f64) -> Vec3 {
    if spread == Spread::All {
        return lin;
    }
    let l = luma(lin[0], lin[1], lin[2]);
    let k = if spread == Spread::Glow { smoothstep(glow_threshold * 0.8, glow_threshold * 1.25 + 0.01, l) } else { smoothstep(0.45, 0.9, l) };
    lin.map(|c| c * k)
}

/// Builds a light buffer from the encoded image (`lightBuffer`): the spread part of each pixel in
/// linear light, averaged over factor × factor blocks, then blurred (separable Gaussian,
/// edge-clamped, the same blur as the luma planes).
pub fn light_buffer(img: &RgbImage, spec: LightSpec, glow_threshold: f64) -> LightBuffer {
    let (factor, sigma) = blur_plan(spec.sigma);
    let (w, h) = reduced_size(img.width, img.height, factor);
    let blocks = par_map::<3>(w, h, |bx, by| {
        let (mut sum, mut n) = ([0.0; 3], 0.0);
        for y in by * factor..((by + 1) * factor).min(img.height) {
            for x in bx * factor..((bx + 1) * factor).min(img.width) {
                let s = spread_source(img.pixel(x, y).map(decode), spec.spread, glow_threshold);
                for c in 0..3 {
                    sum[c] += s[c];
                }
                n += 1.0;
            }
        }
        sum.map(|s| (s / n) as f32)
    });
    let channels = std::array::from_fn(|c| {
        let plane = Plane { width: w, height: h, data: blocks.iter().skip(c).step_by(3).copied().collect() };
        ReducedPlane { plane: gaussian_blur_plane(&plane, sigma), factor }
    });
    LightBuffer { channels }
}

/// The light buffers the looks of `p` need, made from the image that leaves the masks stage.
pub fn light_buffers(img: &RgbImage, p: &CreativeParams) -> LightBuffers {
    p.light_specs().map(|spec| spec.map(|spec| light_buffer(img, spec, p.glow_threshold)))
}

/// How blurred tilt-shift makes output pixel (x, y) (`tiltWeight`): 0 inside the sharp band,
/// rising smoothly to 1 at TILT_RAMP beyond its edge (distances in fractions of the long side).
fn tilt_weight(x: f64, y: f64, c: &CreativeParams, width: f64, height: f64) -> f64 {
    let long = width.max(height);
    let dx = (x + 0.5 - c.tilt_center[0] * width) / long;
    let dy = (y + 0.5 - c.tilt_center[1] * height) / long;
    let d = (dx * c.tilt_normal[0] + dy * c.tilt_normal[1]).abs();
    smoothstep(c.tilt_half, c.tilt_half + TILT_RAMP, d)
}

fn mix3(a: Vec3, b: Vec3, t: f64) -> Vec3 {
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t)
}

/// The creative stage for output pixel (x, y) (`creativeStage`); only run when a look is on.
pub fn creative_stage(input: Vec3, x: u32, y: u32, buffers: &LightBuffers, p: &RenderParams) -> Vec3 {
    let c = &p.creative;
    let (width, height) = (p.geometry.out_width as f64, p.geometry.out_height as f64);
    let (px, py) = (x as f64, y as f64);
    let mut lin = input.map(decode);
    if let (Some(near), Some(far)) = (&buffers.tilt_near, &buffers.tilt_far) {
        // Sharp → weaker blur over the first half of the ramp, weaker → strongest over the second.
        let w = tilt_weight(px, py, c, width, height);
        let (near, far) = (near.at(x, y), far.at(x, y));
        lin = if w < 0.5 { mix3(lin, near, 2.0 * w) } else { mix3(near, far, 2.0 * w - 1.0) };
    }
    if let Some(glow) = &buffers.glow {
        let g = glow.at(x, y);
        for i in 0..3 {
            lin[i] += 2.0 * c.glow_amount * g[i];
        }
    }
    if let Some(halation) = &buffers.halation {
        let h = halation.at(x, y);
        let l = luma(h[0], h[1], h[2]);
        for i in 0..3 {
            lin[i] += 2.0 * c.halation_amount * l * HALATION_COLOR[i];
        }
    }
    if let Some(soft) = &buffers.soft {
        let s = soft.at(x, y);
        for i in 0..3 {
            lin[i] += 0.8 * c.soft_amount * (lin[i].max(s[i]) - lin[i]);
        }
    }
    let u = (px + 0.5) / width - 0.5;
    let v = (py + 0.5) / height - 0.5;
    if c.leak_amount > 0.0 {
        // 0 at the far side, rising towards the edge the light comes from; screen blending.
        let e = u * c.leak_dir[0] + v * c.leak_dir[1] + 0.5;
        let w = c.leak_amount * smoothstep(0.35, 1.15, e);
        for (l, leak) in lin.iter_mut().zip(c.leak_color) {
            if *l < 1.0 {
                *l = 1.0 - (1.0 - *l) * (1.0 - w * leak);
            }
        }
    }
    if c.flare_amount > 0.0 {
        // A bright core, a wide halo and a thin ring.
        let long = width.max(height);
        let dx = (px + 0.5 - c.flare_center[0] * width) / long;
        let dy = (py + 0.5 - c.flare_center[1] * height) / long;
        let r2 = dx * dx + dy * dy;
        let ring = (r2.sqrt() - 0.22) / 0.012;
        let f = 1.6 * (-r2 / (2.0 * 0.015 * 0.015)).exp() + 0.35 * (-r2 / (2.0 * 0.12 * 0.12)).exp() + 0.12 * (-ring * ring).exp();
        for i in 0..3 {
            lin[i] += c.flare_amount * f * FLARE_COLOR[i];
        }
    }
    let mut out = lin.map(encode);
    if c.duo_amount > 0.0 {
        let t = luma(out[0], out[1], out[2]).clamp(0.0, 1.0);
        let k = 3.6 * t * (1.0 - t);
        for ((o, shadow), highlight) in out.iter_mut().zip(c.duo_shadow).zip(c.duo_highlight) {
            let duo = t + k * (shadow + (highlight - shadow) * t);
            *o += (duo - *o) * c.duo_amount;
        }
    }
    out
}
