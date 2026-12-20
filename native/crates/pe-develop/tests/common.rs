//! Shared by the integration tests: loads the golden data written by
#![allow(dead_code)] // each test binary uses a different part of this module
//! native/golden/develop.golden.ts (the TypeScript CPU reference renderer).

use std::collections::BTreeMap;
use std::sync::Arc;

use pe_develop::auto::LateralCa;
use pe_develop::masks::{AiPlanes, MaskPlane};
use pe_develop::params::RenderContext;
use pe_develop::retouch::RetouchSpot;
use pe_develop::settings::{unsupported_settings, DevelopSettings};
use pe_develop::LinearImage;
use serde::Deserialize;

#[derive(Deserialize)]
pub struct GoldenCase {
    pub name: String,
    /// Input image (`Golden::images`); the test photo when absent.
    #[serde(default)]
    pub image: Option<String>,
    #[serde(rename = "isRaw")]
    pub is_raw: bool,
    /// Size of the original the test photo is a preview of.
    #[serde(rename = "fullWidth")]
    pub full_width: u32,
    #[serde(rename = "fullHeight")]
    pub full_height: u32,
    /// Develop preview: the mask drawn as an overlay.
    #[serde(rename = "overlayMaskId", default)]
    pub overlay_mask_id: Option<String>,
    /// AI selection planes by target.
    #[serde(rename = "aiPlanes", default)]
    pub ai_planes: BTreeMap<String, GoldenAiPlane>,
    /// What `unsupported_settings` must report (AI selections without a plane).
    #[serde(default)]
    pub unsupported: Vec<String>,
    pub settings: serde_json::Value,
    /// Output size (the crop).
    pub width: u32,
    pub height: u32,
    pub encoded: Vec<f32>,
    pub srgb: Vec<f32>,
    /// Straight alpha per pixel where the background is removed; absent when opaque.
    #[serde(default)]
    pub alpha: Option<Vec<f32>>,
}

#[derive(Deserialize)]
pub struct GoldenAiPlane {
    pub width: u32,
    pub height: u32,
    pub data: Vec<f32>,
}

#[derive(Deserialize)]
pub struct Golden {
    pub width: u32,
    pub height: u32,
    pub input: Vec<f32>,
    /// Input images besides the test photo, by name.
    pub images: BTreeMap<String, GoldenImage>,
    pub cases: Vec<GoldenCase>,
    /// Auto white balance and auto CA measured on each input image ("photo" or a name in
    /// `images`).
    pub auto: Vec<GoldenAuto>,
    pub filters: FilterGolden,
    pub retouch: Vec<GoldenRetouch>,
}

/// Retouch spots drawn on a larger image (see `retouchImage` in develop.golden.ts), and the
/// pixels of each spot's rectangle afterwards.
#[derive(Deserialize)]
pub struct GoldenRetouch {
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub spots: Vec<RetouchSpot>,
    pub regions: Vec<GoldenRegion>,
}

/// RGB of the pixels x0..x1 × y0..y1 of an image.
#[derive(Deserialize)]
pub struct GoldenRegion {
    pub x0: u32,
    pub y0: u32,
    pub x1: u32,
    pub y1: u32,
    pub rgb: Vec<f32>,
}

/// Linear RGB, 3 floats per pixel.
#[derive(Deserialize)]
pub struct GoldenImage {
    pub width: u32,
    pub height: u32,
    pub rgb: Vec<f32>,
}

#[derive(Deserialize)]
pub struct GoldenAuto {
    pub image: String,
    #[serde(rename = "whiteBalance")]
    pub white_balance: [f64; 3],
    #[serde(rename = "lateralCa")]
    pub lateral_ca: GoldenLateralCa,
}

#[derive(Deserialize)]
pub struct GoldenLateralCa {
    pub red: f64,
    pub blue: f64,
}

impl From<&GoldenLateralCa> for LateralCa {
    fn from(ca: &GoldenLateralCa) -> Self {
        LateralCa { red: ca.red, blue: ca.blue }
    }
}

/// The blur building blocks on their own, on a larger image (see `filterImage` in
/// develop.golden.ts).
#[derive(Deserialize)]
pub struct FilterGolden {
    pub width: u32,
    pub height: u32,
    #[serde(rename = "blurredLuma")]
    pub blurred_luma: Vec<GoldenBlur>,
    #[serde(rename = "darkChannel")]
    pub dark_channel: GoldenDarkChannel,
    pub atmosphere: GoldenAtmosphere,
    pub proxy: GoldenProxy,
    #[serde(rename = "lightBuffers")]
    pub light_buffers: Vec<GoldenLightBuffer>,
    /// Synthetic subject coverage per pixel of the filter image.
    pub coverage: Vec<f32>,
    #[serde(rename = "backgroundBuffers")]
    pub background_buffers: Vec<GoldenBackgroundBuffer>,
}

/// A background estimate (`backgroundBuffer` in background.ts) and bilinear reads of it at
/// full-resolution pixels: `[x, y, r, g, b, weight]`.
#[derive(Deserialize)]
pub struct GoldenBackgroundBuffer {
    pub sigma: f64,
    pub factor: u32,
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<f32>,
    pub samples: Vec<[f64; 6]>,
}

/// A light buffer of the creative looks (`lightBuffer` in creative.ts) and bilinear reads of it
/// at full-resolution pixels: `[x, y, r, g, b]`.
#[derive(Deserialize)]
pub struct GoldenLightBuffer {
    pub spread: u32,
    pub sigma: f64,
    pub threshold: f64,
    pub factor: u32,
    pub width: u32,
    pub height: u32,
    pub rgb: Vec<f32>,
    pub samples: Vec<[f64; 5]>,
}

#[derive(Deserialize)]
pub struct GoldenBlur {
    pub sigma: f64,
    #[serde(flatten)]
    pub result: GoldenPlane,
}

#[derive(Deserialize)]
pub struct GoldenDarkChannel {
    pub atmosphere: [f64; 3],
    #[serde(flatten)]
    pub result: GoldenPlane,
}

/// A plane at 1/`factor` of the image resolution.
#[derive(Deserialize)]
pub struct GoldenPlane {
    pub factor: u32,
    pub width: u32,
    pub height: u32,
    pub plane: Vec<f32>,
}

#[derive(Deserialize)]
pub struct GoldenAtmosphere {
    pub matrix: [f64; 9],
    pub result: [f64; 3],
}

#[derive(Deserialize)]
pub struct GoldenProxy {
    #[serde(rename = "maxSize")]
    pub max_size: u32,
    pub width: u32,
    pub height: u32,
    pub rgb: Vec<f32>,
}

pub fn load() -> Golden {
    serde_json::from_str(include_str!("golden/develop.json")).expect("golden data parses")
}

impl Golden {
    /// Shuffled pixels of the test photo (`shuffledImage` in develop.golden.ts), as linear RGBA.
    pub fn shuffled_image(&self, width: u32, height: u32) -> LinearImage {
        let mut data = Vec::with_capacity(width as usize * height as usize * 4);
        for y in 0..height {
            for x in 0..width {
                let (sx, sy) = ((x * 5 + y) % self.width, (y * 7) % self.height);
                let i = ((sy * self.width + sx) * 3) as usize;
                data.extend_from_slice(&[self.input[i], self.input[i + 1], self.input[i + 2], 1.0]);
            }
        }
        LinearImage { width, height, data }
    }

    /// The filter test image (`filterImage` in develop.golden.ts).
    pub fn filter_image(&self) -> LinearImage {
        self.shuffled_image(self.filters.width, self.filters.height)
    }

    /// The image of a retouch case: shuffled pixels with a brightness ramp across
    /// (`retouchImage` in develop.golden.ts).
    pub fn retouch_image(&self, width: u32, height: u32) -> LinearImage {
        let mut img = self.shuffled_image(width, height);
        for (i, px) in img.data.chunks_exact_mut(4).enumerate() {
            let gain = 0.6 + (0.4 * (i % width as usize) as f64) / width as f64;
            for v in &mut px[..3] {
                *v = (*v as f64 * gain) as f32;
            }
        }
        img
    }

    /// The test photo as linear RGBA.
    pub fn image(&self) -> LinearImage {
        rgba(self.width, self.height, &self.input)
    }

    /// An input image by name: "photo" (the test photo) or a name in `images`.
    pub fn named_image(&self, name: &str) -> LinearImage {
        match name {
            "photo" => self.image(),
            _ => {
                let img = &self.images[name];
                rgba(img.width, img.height, &img.rgb)
            }
        }
    }
}

fn rgba(width: u32, height: u32, rgb: &[f32]) -> LinearImage {
    let data = rgb.chunks_exact(3).flat_map(|px| [px[0], px[1], px[2], 1.0]).collect();
    LinearImage { width, height, data }
}

/// What a golden case renders: the input image, its context (with the measurements the settings
/// ask for, made as Develop makes them) and the settings.
pub struct Prepared {
    pub image: LinearImage,
    pub context: RenderContext,
    pub settings: DevelopSettings,
}

impl GoldenCase {
    /// Also checks that the port reports exactly what it cannot render.
    pub fn prepare(&self, golden: &Golden) -> Prepared {
        let image = golden.named_image(self.image.as_deref().unwrap_or("photo"));
        let mut ai_planes = AiPlanes::default();
        for (target, p) in &self.ai_planes {
            ai_planes.insert(target.clone(), Arc::new(MaskPlane::new(p.width, p.height, p.data.clone()).expect("valid AI plane")));
        }
        assert_eq!(unsupported_settings(&self.settings, &ai_planes), self.unsupported, "{}: unsupported settings", self.name);
        let settings: DevelopSettings = serde_json::from_value(self.settings.clone()).expect("settings deserialise");
        let mut context = RenderContext {
            full_width: self.full_width,
            full_height: self.full_height,
            ai_planes,
            overlay_mask_id: self.overlay_mask_id.clone(),
            ..RenderContext::new(self.is_raw, image.width, image.height)
        };
        context.auto.measure_for(&settings, &image);
        Prepared { image, context, settings }
    }
}

/// Largest absolute difference between two float lists of the same length.
pub fn max_diff(a: &[f32], b: &[f32]) -> (f32, usize) {
    assert_eq!(a.len(), b.len());
    a.iter().zip(b).enumerate().fold((0.0, 0), |(m, mi), (i, (x, y))| {
        let d = (x - y).abs();
        if d > m { (d, i) } else { (m, mi) }
    })
}
