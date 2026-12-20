//! Background stage: port of `backgroundBuffers` and `backgroundStage` in
//! `pipeline/background.ts` (see background.rs for the method). Input and output encoded; the
//! estimate works in linear light.

use super::filters::{BlurredChannels, Plane};
use super::{par_map, RgbImage};
use crate::background::{BackgroundParams, Replacement, BACKGROUND_WEIGHT_POWER, MIN_COVERAGE, OWN_WEIGHT};
use crate::color::{decode, encode, Vec3};
use crate::geometry::GeometryParams;

/// Subject coverage at every output pixel, read at the source position of green like the masks
/// (`subjectCoverage`).
pub fn subject_coverage(g: &GeometryParams, bg: &BackgroundParams) -> Plane {
    let (w, h) = (g.out_width, g.out_height);
    let (sw, sh) = (g.src_width as f64, g.src_height as f64);
    let data = par_map(w, h, |x, y| {
        let [sx, sy] = g.map_output_to_source(x as f64, y as f64).green;
        [bg.subject.sample_uv(sx / sw, sy / sh) as f32]
    });
    Plane { width: w, height: h, data }
}

/// Weight of a pixel in the background estimate (`backgroundWeight`). V8's `**` and `powf` can
/// differ in the last bit of this f64; the f32 averages it feeds round that away, except with
/// odds of about 2⁻²⁹ per value.
pub fn background_weight(coverage: f64) -> f64 {
    (1.0 - coverage).powf(BACKGROUND_WEIGHT_POWER)
}

/// Blurred background of the encoded image (`backgroundBuffer`): RGB = linear colour × weight,
/// A = weight, averaged over blocks and blurred. RGB / A is the background colour near a pixel.
pub fn background_buffer(img: &RgbImage, coverage: &Plane, sigma: f64) -> BlurredChannels<4> {
    BlurredChannels::new(img.width, img.height, sigma, |x, y| {
        let back = background_weight(coverage.data[y as usize * img.width as usize + x as usize] as f64);
        let [r, g, b] = img.pixel(x, y).map(decode);
        [r * back, g * back, b * back, back]
    })
}

/// What the stage reads, made from the image that leaves the final stage.
pub struct BackgroundBuffers {
    /// Subject coverage per output pixel.
    pub coverage: Plane,
    /// Old background just around each pixel (taken out of soft edges).
    pub edge: BlurredChannels<4>,
    /// Old background blurred by the user's amount (`Blur` only).
    pub blur: Option<BlurredChannels<4>>,
}

impl BackgroundBuffers {
    pub fn new(img: &RgbImage, g: &GeometryParams, bg: &BackgroundParams) -> Self {
        let coverage = subject_coverage(g, bg);
        let edge = background_buffer(img, &coverage, bg.edge_sigma);
        let blur = (bg.replacement == Replacement::Blur).then(|| background_buffer(img, &coverage, bg.blur_sigma));
        BackgroundBuffers { coverage, edge, blur }
    }

    fn coverage_at(&self, x: u32, y: u32) -> f64 {
        self.coverage.data[y as usize * self.coverage.width as usize + x as usize] as f64
    }

    /// Straight alpha of the removed background, per output pixel: what the stage returns as
    /// alpha in `Remove` mode, which is the coverage clamped to 0..1.
    pub fn alpha(&self) -> Vec<f32> {
        self.coverage.data.iter().map(|a| a.clamp(0.0, 1.0)).collect()
    }
}

/// Linear colour of a background buffer at an output pixel whose own colour is `own`.
fn background_color(buffer: &BlurredChannels<4>, x: u32, y: u32, own: Vec3) -> Vec3 {
    let v = buffer.at(x, y);
    let k = v[3] + OWN_WEIGHT;
    std::array::from_fn(|c| (v[c] + OWN_WEIGHT * own[c]) / k)
}

/// The stage for one pixel (`backgroundStage`), RGB only: its alpha is
/// [`BackgroundBuffers::alpha`].
pub fn background_stage(input: Vec3, x: u32, y: u32, b: &BackgroundBuffers, bg: &BackgroundParams) -> Vec3 {
    let a = b.coverage_at(x, y);
    if a >= 1.0 {
        return input;
    }
    let lin = input.map(decode);
    let old = background_color(&b.edge, x, y, lin);
    let subject: Vec3 = std::array::from_fn(|c| a.min((lin[c] - (1.0 - a) * old[c]).max(0.0)));
    let back = match (bg.replacement, &b.blur) {
        (Replacement::Remove, _) => {
            return if a < MIN_COVERAGE { [0.0; 3] } else { subject.map(|v| encode(v / a)) };
        }
        (Replacement::Blur, Some(blur)) => background_color(blur, x, y, lin),
        _ => bg.color,
    };
    std::array::from_fn(|c| encode((subject[c] + (1.0 - a) * back[c]).clamp(0.0, 1.0)))
}
