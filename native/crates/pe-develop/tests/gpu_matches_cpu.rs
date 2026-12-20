//! The GPU renderer (shaders/*.wgsl) must match the CPU reference renderer.
//!
//! Needs a GPU adapter (a software one such as llvmpipe/lavapipe or WARP is fine). Without one the
//! test fails, unless PE_ALLOW_NO_GPU=1 is set: then it prints that it did not run.

mod common;

use std::sync::Arc;
use std::time::Instant;

use pe_develop::background::Replacement;
use pe_develop::color::ColorSpace;
use pe_develop::cpu::{render_cpu, CpuOutput};

use pe_develop::geometry::GeometryParams;
use pe_develop::gpu::GpuRenderer;
use pe_develop::masks::MaskPlane;
use pe_develop::params::{build_render_params, RenderContext};
use pe_develop::retouch::{RetouchPatcher, RetouchSpot, SpotKind};
use pe_develop::settings::{BackgroundMode, DevelopSettings};
use pe_develop::LinearImage;

/// GPU maths is f32 (pow, divisions); the CPU uses f64 and rounds to f32 between stages.
const FLOAT_TOLERANCE: f32 = 1e-5;
/// For dehaze followed by clarity on strongly saturated pixels: dehaze divides by its
/// transmission (down to 0.15) and clarity scales all channels by new luma / luma, so a bright
/// blue with a luma of ~0.05 multiplies f32 rounding by ~100. On the 1200 × 800 test image each
/// pass on its own stays within 1.5e-6; dehaze 50 + clarity 60 reached 3.2e-5 on a few dozen of
/// 2.9 M values, far below one 8-bit step (asserted too).
const AMPLIFIED_TOLERANCE: f32 = 5e-5;
/// Crop, perspective and lens corrections resample the source at positions the GPU computes in
/// f32, a few 1e-6 px off on the 32 × 24 golden photo. Neighbouring pixels there differ by up to
/// ~1 (greys next to saturated colours) and dark values sit on the linear segment of the sRGB
/// curve (slope 12.92), so a value moves by up to ~2.5e-5 (optics_pincushion: 2.3e-5), far below
/// one 8-bit step (asserted too). Without those settings the GPU reads the source pixels as they
/// are and FLOAT_TOLERANCE applies.
const RESAMPLED_TOLERANCE: f32 = AMPLIFIED_TOLERANCE;
/// The same on a 1200 × 800 image: f32 positions are off by up to ~1e-4 px (the rounding of
/// values near the half-diagonal, 720 px), the test image has hard edges (steps of 0.45) and the
/// blur passes amplify further. Measured: at most 6.7e-4 (sRGB; encoded 1.4e-4 without and
/// 3.8e-4 with every blur pass), a sixth of an 8-bit step (asserted too).
const LARGE_RESAMPLED_TOLERANCE: f32 = 1e-3;
/// Where the background is removed, a pixel on a soft edge is its subject part divided by its
/// coverage (down to 1e-3), and the subject part is a difference of nearly equal colours (the
/// pixel and the old background): f32 rounding grows by the inverse coverage. Measured: 2.4e-5
/// on the golden photo (coverage down to 0.02), 6.3e-6 on the 1200 × 800 image.
const REMOVED_TOLERANCE: f32 = AMPLIFIED_TOLERANCE;

fn renderer() -> Option<GpuRenderer> {
    match GpuRenderer::new() {
        Ok(r) => Some(r),
        Err(e) if std::env::var("PE_ALLOW_NO_GPU").as_deref() == Ok("1") => {
            eprintln!("GPU test NOT RUN: {e}");
            None
        }
        Err(e) => panic!("{e} (set PE_ALLOW_NO_GPU=1 to allow running without a GPU)"),
    }
}

#[test]
fn gpu_matches_cpu_on_every_golden_case() {
    let Some(mut gpu) = renderer() else { return };
    println!("GPU: {}", gpu.adapter_name());
    let golden = common::load();
    for case in &golden.cases {
        let common::Prepared { image, context, settings } = case.prepare(&golden);
        gpu.set_source(&image).unwrap();
        let params = build_render_params(&settings, &context);
        let cpu = render_cpu(&image, &params, ColorSpace::Srgb);
        let out = gpu.render(&params, ColorSpace::Srgb, true).unwrap();
        assert_eq!((out.width, out.height), (cpu.width, cpu.height), "{}: output size", case.name);
        let removed = params.background.as_ref().is_some_and(|bg| bg.replacement == Replacement::Remove);
        let tolerance = match (removed, params.geometry.is_identity()) {
            (true, _) => REMOVED_TOLERANCE,
            (false, true) => FLOAT_TOLERANCE,
            (false, false) => RESAMPLED_TOLERANCE,
        };
        let (de, ie) = common::max_diff(&out.encoded, &cpu.encoded);
        let (ds, _) = common::max_diff(&out.output, &cpu.output);
        println!("{:<28} encoded max diff {de:.2e}  sRGB max diff {ds:.2e}", case.name);
        assert!(de <= tolerance, "{}: encoded value {ie} differs by {de} (gpu {} vs cpu {})", case.name, out.encoded[ie], cpu.encoded[ie]);
        assert!(ds <= tolerance, "{}: sRGB differs by {ds}", case.name);
        let da = assert_alpha_matches(&case.name, out.alpha.as_deref(), cpu.alpha.as_deref(), tolerance);
        if cpu.alpha.is_some() {
            println!("{:<28} alpha max diff {da:.2e}", "");
        }
        assert_bytes_match(&case.name, &out.rgba8, &cpu);
    }
}

/// The 8-bit display output is the CPU float output rounded (±1 for values on a rounding edge),
/// alpha included.
fn assert_bytes_match(name: &str, rgba8: &[u8], cpu: &CpuOutput) {
    for (i, &byte) in rgba8.iter().enumerate() {
        let (px, c) = (i / 4, i % 4);
        let value = if c == 3 { cpu.alpha.as_ref().map_or(1.0, |a| a[px]) } else { cpu.output[px * 3 + c] };
        let expected = (value * 255.0).round();
        assert!((byte as f32 - expected).abs() <= 1.0, "{name}: byte {i} is {byte}, expected {expected}");
    }
}

/// Float alpha: on the GPU exactly where the CPU has it, and within `tolerance`.
fn assert_alpha_matches(name: &str, gpu: Option<&[f32]>, cpu: Option<&[f32]>, tolerance: f32) -> f32 {
    match (gpu, cpu) {
        (Some(g), Some(c)) => {
            let (d, i) = common::max_diff(g, c);
            assert!(d <= tolerance, "{name}: alpha {i} differs by {d} (gpu {} vs cpu {})", g[i], c[i]);
            d
        }
        (None, None) => 0.0,
        _ => panic!("{name}: alpha on the GPU {}, on the CPU {}", gpu.is_some(), cpu.is_some()),
    }
}

/// A photo-like test image: smooth gradients, hard edges and pixel noise (deterministic).
fn detailed_image(w: u32, h: u32) -> LinearImage {
    let mut data = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            let noise = ((x.wrapping_mul(73_856_093) ^ y.wrapping_mul(19_349_663)) % 1000) as f32 / 1000.0 - 0.5;
            let edge = if (x / 37 + y / 53) % 2 == 0 { 0.6 } else { 0.15 };
            let (u, v) = (x as f32 / w as f32, y as f32 / h as f32);
            data.extend_from_slice(&[edge * (0.5 + u) + 0.05 * noise, edge * (0.4 + v) + 0.04 * noise, edge * 0.7 + 0.06 * noise, 1.0]);
        }
    }
    LinearImage { width: w, height: h, data }
}

/// Every blur-based setting at once.
fn blur_settings() -> DevelopSettings {
    let mut s = DevelopSettings::default();
    s.effects.clarity = 60.0;
    s.effects.texture = -40.0;
    s.effects.dehaze = 50.0;
    s.detail.sharpening.amount = 90.0;
    s.detail.sharpening.radius = 2.0;
    s.detail.sharpening.masking = 25.0;
    s.detail.noise_reduction.luminance = 40.0;
    s.detail.noise_reduction.color = 60.0;
    s
}

#[test]
fn gpu_matches_cpu_with_downsampled_planes() {
    let Some(mut gpu) = renderer() else { return };
    // Large enough that clarity blurs at half resolution, the dark channel at 1/13 and the
    // atmosphere is measured on a downscaled proxy, which the small golden photo never reaches.
    let (w, h) = (1200, 800);
    let image = detailed_image(w, h);
    gpu.set_source(&image).unwrap();
    let mut haze = DevelopSettings::default();
    haze.effects.dehaze = -60.0;
    for (name, settings) in [("every blur pass", blur_settings()), ("negative dehaze", haze)] {
        let params = build_render_params(&settings, &RenderContext::new(true, w, h));
        let cpu = render_cpu(&image, &params, ColorSpace::Srgb);
        let out = gpu.render(&params, ColorSpace::Srgb, true).unwrap();
        let (de, ie) = common::max_diff(&out.encoded, &cpu.encoded);
        let (ds, _) = common::max_diff(&out.output, &cpu.output);
        println!("{name}: encoded max diff {de:.2e}  sRGB max diff {ds:.2e}");
        assert!(de <= AMPLIFIED_TOLERANCE, "{name}: encoded value {ie} differs by {de} (gpu {} vs cpu {})", out.encoded[ie], cpu.encoded[ie]);
        assert!(ds <= AMPLIFIED_TOLERANCE, "{name}: sRGB differs by {ds}");
        assert_bytes_match(name, &out.rgba8, &cpu);
    }
}

/// Asserts that no output pixel lies on the black border a rotation can leave: there, f32
/// rounding could decide differently whether a pixel shows the photo.
fn assert_inside_the_photo(geometry: &GeometryParams) {
    let (w, h) = (geometry.out_width, geometry.out_height);
    let border = (0..w).flat_map(|x| [(x, 0), (x, h - 1)]).chain((0..h).flat_map(|y| [(0, y), (w - 1, y)]));
    for (x, y) in border {
        let [gx, gy] = geometry.map_output_to_source(x as f64, y as f64).green;
        assert!(gx > 0.5 && gy > 0.5 && gx < geometry.src_width as f64 - 0.5 && gy < geometry.src_height as f64 - 0.5, "pixel {x}, {y} is near the border");
    }
}

#[test]
fn gpu_matches_cpu_with_geometry_on_a_larger_image() {
    let Some(mut gpu) = renderer() else { return };
    let (w, h) = (1200, 800);
    let image = detailed_image(w, h);
    gpu.set_source(&image).unwrap();
    let mut s = DevelopSettings::default();
    s.crop.left = 0.103;
    s.crop.top = 0.051;
    s.crop.right = 0.912;
    s.crop.bottom = 0.887;
    s.crop.angle = 3.7;
    s.geometry.vertical = -25.0;
    s.optics.distortion = 30.0;
    s.optics.vignetting = 40.0;
    s.optics.ca_red_cyan = 60.0;
    let mut with_blur = blur_settings();
    with_blur.crop = s.crop.clone();
    with_blur.geometry = s.geometry.clone();
    with_blur.optics = s.optics.clone();
    for (name, settings) in [("geometry", s), ("geometry + every blur pass", with_blur)] {
        let params = build_render_params(&settings, &RenderContext::new(true, w, h));
        assert_inside_the_photo(&params.geometry);
        let cpu = render_cpu(&image, &params, ColorSpace::Srgb);
        let out = gpu.render(&params, ColorSpace::Srgb, true).unwrap();
        assert_eq!((out.width, out.height), (cpu.width, cpu.height), "{name}: output size");
        let (de, ie) = common::max_diff(&out.encoded, &cpu.encoded);
        let (ds, _) = common::max_diff(&out.output, &cpu.output);
        println!("{name} ({} × {}): encoded max diff {de:.2e}  sRGB max diff {ds:.2e}", out.width, out.height);
        assert!(de <= LARGE_RESAMPLED_TOLERANCE, "{name}: encoded value {ie} differs by {de} (gpu {} vs cpu {})", out.encoded[ie], cpu.encoded[ie]);
        assert!(ds <= LARGE_RESAMPLED_TOLERANCE, "{name}: sRGB differs by {ds}");
        assert_bytes_match(name, &out.rgba8, &cpu);
    }
}

/// Three masks as an editor would make them: a graduated sky (linear), a vignette-like radial
/// with Clarity, and a painted brush mask intersected with a colour range.
fn three_masks(clarity: f64) -> serde_json::Value {
    serde_json::json!([
        { "id": "sky", "components": [{ "type": "linear", "x0": 0.5, "y0": 0.0, "x1": 0.5, "y1": 0.45 }],
          "adjust": { "exposure": -0.8, "temperature": -30, "saturation": 20 } },
        { "id": "spot", "components": [{ "type": "radial", "cx": 0.45, "cy": 0.55, "rx": 0.3, "ry": 0.2, "angle": 15, "feather": 60 }],
          "adjust": { "exposure": 0.6, "clarity": clarity, "shadows": 30 } },
        { "id": "paint", "components": [
            { "type": "brush", "strokes": [
                { "size": 0.05, "feather": 0.6, "flow": 0.8, "density": 1, "erase": false, "points": [0.1, 0.7, 0.3, 0.8, 0.5, 0.75, 0.7, 0.9] },
                { "size": 0.02, "feather": 0.2, "flow": 1, "density": 1, "erase": true, "points": [0.3, 0.7, 0.3, 0.9] }
            ] },
            { "type": "color", "mode": "intersect", "sample": [0.5, 0.45, 0.4], "range": 70 }
          ],
          "adjust": { "contrast": 40, "tint": 20 } }
    ])
}

fn with_masks(mut settings: DevelopSettings, masks: serde_json::Value) -> DevelopSettings {
    settings.masks = serde_json::from_value(masks).unwrap();
    settings
}

#[test]
fn gpu_matches_cpu_with_masks_on_a_larger_image() {
    let Some(mut gpu) = renderer() else { return };
    let (w, h) = (1200, 800);
    let image = detailed_image(w, h);
    gpu.set_source(&image).unwrap();
    let mut ctx = RenderContext::new(true, w, h);
    // An AI selection at its own resolution (the web app computes them at 1024 px).
    let subject: Vec<f32> = (0..300 * 200).map(|i| (((i % 300) as f32 / 300.0) * ((i / 300) as f32 / 200.0) * 3.0).min(1.0)).collect();
    ctx.ai_planes.insert("subject", Arc::new(MaskPlane::new(300, 200, subject).unwrap()));
    let mut masks = three_masks(60.0);
    masks.as_array_mut().unwrap().push(serde_json::json!({ "id": "ai", "components": [{ "type": "ai", "target": "subject" }], "adjust": { "highlights": -50 } }));
    let mut geometry = with_masks(DevelopSettings::default(), masks.clone());
    geometry.crop.left = 0.08;
    geometry.crop.right = 0.93;
    geometry.crop.top = 0.04;
    geometry.crop.bottom = 0.9;
    geometry.crop.angle = -2.5;
    geometry.optics.distortion = 20.0;
    // Masks without and with the other planes in the buffer, then the same masks again: the mask
    // planes must be uploaded again after a render that used their place for blurred planes.
    let runs = [
        ("masks", with_masks(DevelopSettings::default(), masks.clone()), FLOAT_TOLERANCE),
        ("every blur pass, no masks", blur_settings(), AMPLIFIED_TOLERANCE),
        ("masks + every blur pass", with_masks(blur_settings(), masks.clone()), AMPLIFIED_TOLERANCE),
        ("masks again", with_masks(DevelopSettings::default(), masks), FLOAT_TOLERANCE),
        ("masks + geometry", geometry, LARGE_RESAMPLED_TOLERANCE),
    ];
    for (name, settings, tolerance) in runs {
        let params = build_render_params(&settings, &ctx);
        assert!(params.ai_pending.is_empty());
        let cpu = render_cpu(&image, &params, ColorSpace::Srgb);
        let out = gpu.render(&params, ColorSpace::Srgb, true).unwrap();
        let (de, ie) = common::max_diff(&out.encoded, &cpu.encoded);
        let (ds, _) = common::max_diff(&out.output, &cpu.output);
        println!("{name}: encoded max diff {de:.2e}  sRGB max diff {ds:.2e}");
        assert!(de <= tolerance, "{name}: encoded value {ie} differs by {de} (gpu {} vs cpu {})", out.encoded[ie], cpu.encoded[ie]);
        assert!(ds <= tolerance, "{name}: sRGB differs by {ds}");
        assert_bytes_match(name, &out.rgba8, &cpu);
    }
}

/// A retouch spot (validated with the render parameters, like the web app's).
fn spot(kind: SpotKind, x: f64, y: f64, radius: f64, sx: f64, sy: f64) -> RetouchSpot {
    RetouchSpot { id: format!("{kind:?} at {x}, {y}"), kind, x, y, radius, sx, sy, ..RetouchSpot::default() }
}

/// Spots of every kind as an editor places them, overlapping and at the edges.
fn spots() -> Vec<RetouchSpot> {
    use SpotKind::*;
    vec![
        spot(Heal, 0.3, 0.4, 0.03, 0.5, 0.62),
        spot(Clone, 0.62, 0.3, 0.025, 0.2, 0.8),
        spot(Remove, 0.45, 0.55, 0.02, 0.45, 0.55),
        spot(Heal, 0.47, 0.56, 0.015, 0.7, 0.5),
        spot(RedEye, 0.8, 0.7, 0.04, 0.8, 0.7),
        spot(Heal, 0.0, 1.0, 0.05, 0.9, 0.1),
        spot(Remove, 1.0, 0.2, 0.02, 1.0, 0.2),
    ]
}

/// The subject's AI selection: a soft disc, at a resolution of its own.
fn subject_plane() -> Arc<MaskPlane> {
    let (w, h) = (300, 200);
    let data = (0..w * h).map(|i| (1.8 - 4.0 * ((i % w) as f32 / w as f32 - 0.5).hypot((i / w) as f32 / h as f32 - 0.55)).clamp(0.0, 1.0)).collect();
    Arc::new(MaskPlane::new(w as u32, h as u32, data).unwrap())
}

fn with_background(mut settings: DevelopSettings, mode: BackgroundMode) -> DevelopSettings {
    settings.background.mode = mode;
    settings.background.color = "#2a6fdb".into();
    settings.background.blur = 80.0;
    settings
}

/// Retouching and background replacement on a larger image, rendered one after another as while
/// editing: the GPU renderer keeps the retouched source and uploads only what changed.
#[test]
fn gpu_matches_cpu_with_retouch_and_background() {
    let Some(mut gpu) = renderer() else { return };
    let (w, h) = (1200, 800);
    let image = detailed_image(w, h);
    gpu.set_source(&image).unwrap();
    let mut ctx = RenderContext::new(true, w, h);
    ctx.ai_planes.insert("subject", subject_plane());
    let retouched = DevelopSettings { retouch: spots(), ..DevelopSettings::default() };
    let mut moved = retouched.clone();
    moved.retouch[0].x = 0.33;
    moved.retouch[2].y = 0.58;
    moved.retouch[1].feather = 80.0;
    moved.light.exposure = 0.4;
    // Without dehaze, whose amplification (see AMPLIFIED_TOLERANCE) on the retouched content
    // reaches 1.2e-3 here with or without the background stage.
    let mut everything = with_background(blur_settings(), BackgroundMode::Blur);
    everything.effects.dehaze = 0.0;
    everything.retouch = moved.retouch.clone();
    everything.crop.left = 0.06;
    everything.crop.right = 0.95;
    everything.crop.top = 0.05;
    everything.crop.bottom = 0.92;
    everything.crop.angle = 2.0;
    let runs = [
        ("retouch", retouched.clone(), FLOAT_TOLERANCE),
        ("spots moved", moved.clone(), FLOAT_TOLERANCE),
        ("background removed", with_background(moved.clone(), BackgroundMode::Remove), REMOVED_TOLERANCE),
        ("background colour", with_background(moved.clone(), BackgroundMode::Color), FLOAT_TOLERANCE),
        ("background blurred", with_background(moved, BackgroundMode::Blur), FLOAT_TOLERANCE),
        ("background blurred + the other blur passes + crop", everything, LARGE_RESAMPLED_TOLERANCE),
        ("spots removed", DevelopSettings::default(), FLOAT_TOLERANCE),
    ];
    for (name, settings, tolerance) in runs {
        let params = build_render_params(&settings, &ctx);
        assert!(params.ai_pending.is_empty());
        let cpu = render_cpu(&image, &params, ColorSpace::Srgb);
        let out = gpu.render(&params, ColorSpace::Srgb, true).unwrap();
        let (de, ie) = common::max_diff(&out.encoded, &cpu.encoded);
        let (ds, _) = common::max_diff(&out.output, &cpu.output);
        let da = assert_alpha_matches(name, out.alpha.as_deref(), cpu.alpha.as_deref(), FLOAT_TOLERANCE);
        println!("{name}: encoded max diff {de:.2e}  sRGB max diff {ds:.2e}  alpha max diff {da:.2e}");
        assert!(de <= tolerance, "{name}: encoded value {ie} differs by {de} (gpu {} vs cpu {})", out.encoded[ie], cpu.encoded[ie]);
        assert!(ds <= tolerance, "{name}: sRGB differs by {ds}");
        assert_bytes_match(name, &out.rgba8, &cpu);
    }
    // Without spots the source on the GPU is the original again.
    let plain = build_render_params(&DevelopSettings::default(), &ctx);
    let mut fresh = renderer().expect("a GPU was found before");
    fresh.set_source(&image).unwrap();
    assert_eq!(gpu.render(&plain, ColorSpace::Srgb, true).unwrap().encoded, fresh.render(&plain, ColorSpace::Srgb, true).unwrap().encoded);
}

/// Every creative look at once, strong enough that each light buffer is blurred at reduced
/// resolution on a large image.
fn creative_settings() -> DevelopSettings {
    let mut s = DevelopSettings::default();
    let c = &mut s.creative;
    c.glow.amount = 70.0;
    c.glow.threshold = 40.0;
    c.glow.size = 80.0;
    c.halation.amount = 60.0;
    c.halation.size = 70.0;
    c.soft_focus.amount = 50.0;
    c.soft_focus.size = 60.0;
    c.light_leak.amount = 60.0;
    c.light_leak.hue = 30.0;
    c.light_leak.angle = 210.0;
    c.flare.amount = 50.0;
    c.flare.x = 30.0;
    c.flare.y = 35.0;
    c.duotone.amount = 40.0;
    c.tilt_shift.amount = 100.0;
    c.tilt_shift.angle = 15.0;
    c.tilt_shift.width = 10.0;
    s
}

#[test]
fn gpu_matches_cpu_with_creative_looks_on_a_larger_image() {
    let Some(mut gpu) = renderer() else { return };
    let (w, h) = (1200, 800);
    let image = detailed_image(w, h);
    gpu.set_source(&image).unwrap();
    let mut per_pixel = creative_settings();
    per_pixel.creative.glow.amount = 0.0;
    per_pixel.creative.halation.amount = 0.0;
    per_pixel.creative.soft_focus.amount = 0.0;
    per_pixel.creative.tilt_shift.amount = 0.0;
    let mut everything = with_masks(blur_settings(), three_masks(60.0));
    everything.creative = creative_settings().creative;
    everything.crop.left = 0.06;
    everything.crop.right = 0.95;
    everything.crop.top = 0.05;
    everything.crop.bottom = 0.92;
    everything.crop.angle = 2.0;
    let runs = [
        ("light leak, flare, duotone", per_pixel, FLOAT_TOLERANCE),
        ("every look", creative_settings(), FLOAT_TOLERANCE),
        ("every look + masks + every blur pass + crop", everything, LARGE_RESAMPLED_TOLERANCE),
    ];
    for (name, settings, tolerance) in runs {
        let params = build_render_params(&settings, &RenderContext::new(true, w, h));
        let cpu = render_cpu(&image, &params, ColorSpace::Srgb);
        let out = gpu.render(&params, ColorSpace::Srgb, true).unwrap();
        let (de, ie) = common::max_diff(&out.encoded, &cpu.encoded);
        let (ds, _) = common::max_diff(&out.output, &cpu.output);
        println!("{name}: encoded max diff {de:.2e}  sRGB max diff {ds:.2e}");
        assert!(de <= tolerance, "{name}: encoded value {ie} differs by {de} (gpu {} vs cpu {})", out.encoded[ie], cpu.encoded[ie]);
        assert!(ds <= tolerance, "{name}: sRGB differs by {ds}");
        assert_bytes_match(name, &out.rgba8, &cpu);
    }
}

/// A render in tiles gives exactly the result of a render in one piece, whatever the tiles' size
/// and however the whole-image planes are made. The tiles are far smaller than the blurs, cut the
/// planes' blocks anywhere and the source into bands, with every whole-image pass on: noise
/// reduction, dehaze, clarity, texture, sharpening, masks with local clarity, the light buffers
/// of the creative looks, the background estimates, on a rotated, distorted crop of a retouched
/// source (whose patches cross the bands).
#[test]
fn gpu_renders_in_tiles_like_in_one_piece() {
    let Some(mut gpu) = renderer() else { return };
    let (w, h) = (1200, 800);
    let image = detailed_image(w, h);
    let mut ctx = RenderContext::new(true, w, h);
    let subject: Vec<f32> = (0..300 * 200).map(|i| (((i % 300) as f32 / 300.0) * ((i / 300) as f32 / 200.0) * 3.0).min(1.0)).collect();
    ctx.ai_planes.insert("subject", Arc::new(MaskPlane::new(300, 200, subject).unwrap()));
    let mut masks = three_masks(60.0);
    masks.as_array_mut().unwrap().push(serde_json::json!({ "id": "ai", "components": [{ "type": "ai", "target": "subject" }], "adjust": { "highlights": -50 } }));
    let mut settings = with_masks(blur_settings(), masks);
    settings.creative = creative_settings().creative;
    settings.crop.left = 0.06;
    settings.crop.right = 0.95;
    settings.crop.top = 0.05;
    settings.crop.bottom = 0.92;
    settings.crop.angle = 3.0;
    settings.optics.distortion = 20.0;
    settings.optics.ca_red_cyan = 40.0;
    settings.retouch = spots();
    let settings = with_background(settings, BackgroundMode::Blur);
    let params = build_render_params(&settings, &ctx);
    assert_inside_the_photo(&params.geometry);
    let cpu = render_cpu(&image, &params, ColorSpace::Srgb);
    gpu.set_source(&image).unwrap();
    let whole = gpu.render(&params, ColorSpace::Srgb, true).unwrap();
    assert_eq!(whole.tiles, 1);

    // Tile edge and the downsample factor from which planes are shared: 4 is the default (here
    // the dark channel and glow are shared, the others made per tile), 1 shares every plane,
    // u32::MAX none.
    for (name, edge, shared_factor) in [("default", 192, 4), ("every plane shared", 96, 1), ("no plane shared", 300, u32::MAX)] {
        let mut tiled = renderer().expect("a GPU was found before");
        tiled.force_tiles(edge, shared_factor);
        tiled.set_source(&image).unwrap();
        let out = tiled.render(&params, ColorSpace::Srgb, true).unwrap();
        let (dw, iw) = common::max_diff(&out.encoded, &whole.encoded);
        let (dws, _) = common::max_diff(&out.output, &whole.output);
        let (dc, ic) = common::max_diff(&out.encoded, &cpu.encoded);
        let (dcs, _) = common::max_diff(&out.output, &cpu.output);
        println!("{name}: {} tiles of {edge} px, {:.0} ms; vs one piece: encoded {dw:.2e}, sRGB {dws:.2e}; vs CPU: encoded {dc:.2e}, sRGB {dcs:.2e}", out.tiles, out.timings.compute_ms);
        assert!(out.tiles > 1, "{name}: rendered in one piece");
        assert!(dw == 0.0 && dws == 0.0, "{name}: encoded value {iw} differs from one piece by {dw} ({} vs {})", out.encoded[iw], whole.encoded[iw]);
        assert_eq!(out.rgba8, whole.rgba8, "{name}: 8-bit output");
        assert!(dc <= LARGE_RESAMPLED_TOLERANCE, "{name}: encoded value {ic} differs from the CPU by {dc}");
        assert!(dcs <= LARGE_RESAMPLED_TOLERANCE, "{name}: sRGB differs from the CPU by {dcs}");
    }

    // The alpha of a removed background, too.
    let removed = build_render_params(&with_background(settings, BackgroundMode::Remove), &ctx);
    let whole = gpu.render(&removed, ColorSpace::Srgb, true).unwrap();
    let mut tiled = renderer().expect("a GPU was found before");
    tiled.force_tiles(192, 4);
    tiled.set_source(&image).unwrap();
    let out = tiled.render(&removed, ColorSpace::Srgb, true).unwrap();
    assert!(out.tiles > 1 && whole.alpha.is_some());
    assert!(out.encoded == whole.encoded && out.alpha == whole.alpha && out.rgba8 == whole.rgba8, "background removed: tiles differ from one piece");
}

/// Median GPU time (compute incl. wait, read-back) of a few renders, after one warm-up render.
fn median_ms(gpu: &mut GpuRenderer, settings: &DevelopSettings, w: u32, h: u32) -> f64 {
    let params = build_render_params(settings, &RenderContext::new(false, w, h));
    gpu.render(&params, ColorSpace::Srgb, false).unwrap();
    let mut times: Vec<f64> = (0..3).map(|_| gpu.render(&params, ColorSpace::Srgb, false).unwrap().timings.compute_ms).collect();
    times.sort_by(f64::total_cmp);
    times[1]
}

#[test]
fn renders_a_preview_sized_image() {
    let Some(mut gpu) = renderer() else { return };
    // 2560 × 1707: the size of the web app's develop preview.
    let (w, h) = (2560u32, 1707u32);
    gpu.set_source(&detailed_image(w, h)).unwrap();
    let params = build_render_params(&Default::default(), &RenderContext::new(false, w, h));
    let out = gpu.render(&params, ColorSpace::Srgb, false).unwrap();
    assert_eq!(out.rgba8.len(), (w * h * 4) as usize);
    println!("{} × {}: compute {:.1} ms, read-back {:.1} ms", w, h, out.timings.compute_ms, out.timings.readback_ms);

    // What each blur pass adds to a render (median of three, compared with no blur pass).
    let base = median_ms(&mut gpu, &DevelopSettings::default(), w, h);
    println!("  no blur pass: {base:.1} ms");
    type Edit = fn(&mut DevelopSettings);
    let passes: [(&str, Edit); 11] = [
        ("noise reduction (luminance 50)", |s| s.detail.noise_reduction.luminance = 50.0),
        ("noise reduction (colour 25, RAW default)", |s| s.detail.noise_reduction.color = 25.0),
        ("dehaze +50", |s| s.effects.dehaze = 50.0),
        ("clarity +50", |s| s.effects.clarity = 50.0),
        ("texture +50", |s| s.effects.texture = 50.0),
        ("sharpening 40, masking 20", |s| {
            s.detail.sharpening.amount = 40.0;
            s.detail.sharpening.masking = 20.0;
        }),
        ("all of them", |s| *s = blur_settings()),
        ("3 masks (linear, radial, brush × colour range)", |s| *s = with_masks(DevelopSettings::default(), three_masks(0.0))),
        ("3 masks, one with local clarity", |s| *s = with_masks(DevelopSettings::default(), three_masks(60.0))),
        ("glow 70, size 80", |s| s.creative.glow = creative_settings().creative.glow),
        ("every creative look", |s| *s = creative_settings()),
    ];
    for (name, edit) in passes {
        let mut settings = DevelopSettings::default();
        edit(&mut settings);
        let ms = median_ms(&mut gpu, &settings, w, h);
        println!("  {name}: {ms:.1} ms (+{:.1} ms)", ms - base);
    }
}

/// Retouching while editing a 2560 px preview (the web app's preview size): 10 heal and 2 remove
/// spots. A slider step must not draw the spots again, and a moved spot only its own patches.
/// Prints wall-clock times of whole renders (GPU) and of the retouch update alone (CPU).
#[test]
fn retouch_follows_slider_steps_at_preview_size() {
    let (w, h) = (2560u32, 1707u32);
    let image = detailed_image(w, h);
    let mut spots: Vec<RetouchSpot> = (0..10).map(|i| spot(SpotKind::Heal, 0.08 + 0.085 * i as f64, 0.3 + 0.04 * (i % 3) as f64, 0.012, 0.1 + 0.08 * i as f64, 0.75)).collect();
    spots.push(spot(SpotKind::Remove, 0.3, 0.55, 0.015, 0.3, 0.55));
    spots.push(spot(SpotKind::Remove, 0.7, 0.6, 0.02, 0.7, 0.6));
    // Moves spot `i` a little: each update below changes one spot.
    let nudge = |spots: &mut Vec<RetouchSpot>, i: usize| {
        spots[i].x += 0.002;
        spots.clone()
    };
    let median = |mut times: Vec<f64>| {
        times.sort_by(f64::total_cmp);
        times[times.len() / 2]
    };

    // The retouch update alone, as the CPU preview and the GPU renderer run it.
    let mut patcher = RetouchPatcher::default();
    let timed = |patcher: &mut RetouchPatcher, spots: &[RetouchSpot]| {
        let t = Instant::now();
        let patches = patcher.update(&image, spots);
        (t.elapsed().as_secs_f64() * 1e3, patches.len(), patcher.last_work())
    };
    let (first, n, work) = timed(&mut patcher, &spots);
    println!("retouch update, {w} × {h}, 10 heal + 2 remove spots:");
    println!("  first: {first:.1} ms ({n} patches, {} heal corrections, {} fills)", work.heal_corrections, work.fills);
    let (step, n, _) = timed(&mut patcher, &spots);
    println!("  slider step (same spots): {step:.3} ms ({n} patches)");
    assert_eq!(n, 0);
    let (mut heal_ms, mut remove_ms) = (Vec::new(), Vec::new());
    let mut current = spots.clone();
    for _ in 0..3 {
        let (ms, _, work) = timed(&mut patcher, &nudge(&mut current, 4));
        assert_eq!((work.heal_corrections, work.fills), (1, 0), "a moved heal spot redraws itself only");
        heal_ms.push(ms);
        let (ms, _, work) = timed(&mut patcher, &nudge(&mut current, 10));
        assert_eq!((work.heal_corrections, work.fills), (0, 1), "a moved remove spot computes its fill again");
        remove_ms.push(ms);
    }
    let (back, _, work) = timed(&mut patcher, &spots);
    println!("  heal spot moved: {:.1} ms (median of 3)", median(heal_ms));
    println!("  remove spot moved: {:.1} ms (median of 3)", median(remove_ms));
    println!("  back to the first positions: {back:.1} ms ({} fills: remembered)", work.fills);

    let Some(mut gpu) = renderer() else { return };
    gpu.set_source(&image).unwrap();
    let ctx = RenderContext::new(false, w, h);
    let mut render = |retouch: &[RetouchSpot], exposure: f64| {
        let mut s = DevelopSettings { retouch: retouch.to_vec(), ..DevelopSettings::default() };
        s.light.exposure = exposure;
        let params = build_render_params(&s, &ctx);
        let t = Instant::now();
        gpu.render(&params, ColorSpace::Srgb, false).unwrap();
        t.elapsed().as_secs_f64() * 1e3
    };
    render(&[], 0.0);
    let plain = median((0..3).map(|k| render(&[], 0.1 * k as f64)).collect());
    let first = render(&spots, 0.0);
    let steps = median((1..=3).map(|k| render(&spots, 0.1 * k as f64)).collect());
    let mut current = spots.clone();
    let heal = median((0..3).map(|_| render(&nudge(&mut current, 4), 0.3)).collect());
    let remove = median((0..3).map(|_| render(&nudge(&mut current, 10), 0.3)).collect());
    println!("GPU renders ({}), wall clock:", gpu.adapter_name());
    println!("  no spots: {plain:.1} ms; first render with the spots: {first:.1} ms (reads the source back once)");
    println!("  slider step: {steps:.1} ms; heal spot moved: {heal:.1} ms; remove spot moved: {remove:.1} ms (medians of 3)");
}
