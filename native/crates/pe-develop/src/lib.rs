pub mod auto;
pub mod color;
pub mod creative;
pub mod cpu;
pub mod gpu;
pub mod curve;
pub mod geometry;
pub mod masks;
pub mod params;
pub mod pipeline;
pub mod preview;
pub mod profiles;
pub mod settings;
pub mod tone_lut;

/// Rounds to f32 precision, as storing into a TypeScript Float32Array does.
#[inline]
pub(crate) fn f32r(v: f64) -> f64 {
    v as f32 as f64
}

/// `Math.hypot` as V8 computes it (scaled, Kahan-compensated sum), so distances round exactly as
/// in the web app; `f64::hypot` can differ in the last bit.
pub(crate) fn js_hypot(values: &[f64]) -> f64 {
    let max = values.iter().fold(0.0f64, |m, v| m.max(v.abs()));
    if max == 0.0 {
        return 0.0;
    }
    let (mut sum, mut compensation) = (0.0f64, 0.0f64);
    for v in values {
        let n = v.abs() / max;
        let summand = n * n - compensation;
        let preliminary = sum + summand;
        compensation = (preliminary - sum) - summand;
        sum = preliminary;
    }
    sum.sqrt() * max
}

/// Linear working-space (Rec.2020) RGBA image, 4 floats per pixel, row-major.
#[derive(Clone, Debug)]
pub struct LinearImage {
    pub width: u32,
    pub height: u32,
    pub data: Vec<f32>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hypot_matches_v8() {
        assert_eq!(js_hypot(&[3.0, 4.0]), 5.0);
        assert_eq!(js_hypot(&[0.0, -0.0, 0.0]), 0.0);
        assert_eq!(js_hypot(&[-2.0, 3.0, 6.0]), 7.0);
    }
}
