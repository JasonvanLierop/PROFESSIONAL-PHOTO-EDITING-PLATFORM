pub mod auto;
pub mod background;
pub mod color;
pub mod creative;
pub mod cpu;
pub mod gpu;
pub mod curve;
pub mod geometry;
mod js_math;
pub mod masks;
pub mod params;
pub mod pipeline;
pub mod preview;
pub mod profiles;
pub mod retouch;
pub mod settings;
pub mod tone_lut;

/// Rounds to f32 precision, as storing into a TypeScript Float32Array does.
#[inline]
pub(crate) fn f32r(v: f64) -> f64 {
    v as f32 as f64
}

/// Linear working-space (Rec.2020) RGBA image, 4 floats per pixel, row-major.
#[derive(Clone, Debug)]
pub struct LinearImage {
    pub width: u32,
    pub height: u32,
    pub data: Vec<f32>,
}
