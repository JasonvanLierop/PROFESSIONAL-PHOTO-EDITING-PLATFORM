//! The export stage against the web app: golden data from native/golden/export.golden.ts.

use pe_export::output::{encoded_to_linear, to_output_samples, Samples};
use pe_export::resize::{resample, target_size};
use pe_export::settings::{OutputSharpening, OutputSpace, ResizeOptions};
use pe_export::RgbF32;
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Golden {
    width: u32,
    height: u32,
    encoded: Vec<f32>,
    target_sizes: Vec<TargetSizeCase>,
    resample: Vec<ResampleCase>,
    output: Vec<OutputCase>,
}

#[derive(Deserialize)]
struct TargetSizeCase {
    width: u32,
    height: u32,
    #[serde(flatten)]
    options: ResizeOptions,
    result: (u32, u32),
}

#[derive(Deserialize)]
struct ResampleCase {
    width: u32,
    height: u32,
    linear: Vec<f32>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OutputCase {
    width: u32,
    height: u32,
    space: OutputSpace,
    bit_depth: u8,
    sharpening: OutputSharpening,
    samples: Vec<u16>,
}

fn golden() -> Golden {
    serde_json::from_str(include_str!("golden/export.json")).expect("golden data parses")
}

fn linear_input(g: &Golden) -> RgbF32 {
    encoded_to_linear(RgbF32 { width: g.width, height: g.height, data: g.encoded.clone() })
}

#[test]
fn target_sizes_match() {
    for c in golden().target_sizes {
        assert_eq!(target_size(c.width, c.height, &c.options), c.result, "{} × {} {:?}", c.width, c.height, c.options);
    }
}

/// fast_image_resize computes the Lanczos weights in f64 where the web app stores them as f32,
/// so values agree to float rounding, not bit for bit.
#[test]
fn resample_matches() {
    let g = golden();
    let linear = linear_input(&g);
    let mut worst = 0f32;
    for c in &g.resample {
        let out = resample(&linear, c.width, c.height).unwrap();
        assert_eq!((out.width, out.height), (c.width, c.height));
        assert_eq!(out.data.len(), c.linear.len());
        for (i, (a, b)) in out.data.iter().zip(&c.linear).enumerate() {
            let diff = (a - b).abs() / b.abs().max(1.0);
            worst = worst.max(diff);
            assert!(diff < 2e-6, "{} × {}: value {i}: {a} vs {b}", c.width, c.height);
        }
    }
    println!("resample: largest difference {worst:e} (relative above 1)");
}

/// 16-bit samples may differ by one code value where the resample's float rounding lands on
/// the other side of a rounding boundary; 8-bit samples must be identical.
#[test]
fn output_samples_match() {
    let g = golden();
    let linear = linear_input(&g);
    for c in &g.output {
        let image = resample(&linear, c.width, c.height).unwrap();
        let samples = to_output_samples(&image, c.space, c.bit_depth, c.sharpening);
        let ours: Vec<u16> = match samples {
            Samples::U8(s) => s.into_iter().map(u16::from).collect(),
            Samples::U16(s) => s,
        };
        assert_eq!(ours.len(), c.samples.len());
        let tolerance = if c.bit_depth == 16 { 1 } else { 0 };
        let off = ours.iter().zip(&c.samples).filter(|(a, b)| a != b).count();
        let worst = ours.iter().zip(&c.samples).map(|(a, b)| a.abs_diff(*b)).max().unwrap();
        println!("{:?} {}-bit {:?} {} × {}: {off} of {} samples differ, by at most {worst}", c.space, c.bit_depth, c.sharpening, c.width, c.height, ours.len());
        assert!(worst <= tolerance, "{:?} {}-bit {:?}: off by {worst}", c.space, c.bit_depth, c.sharpening);
    }
}
