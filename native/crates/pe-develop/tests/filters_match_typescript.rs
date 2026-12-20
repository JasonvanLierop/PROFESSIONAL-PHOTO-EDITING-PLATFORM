//! The blur building blocks (blurred luma, dark channel, atmosphere, stats proxy, the light
//! buffers of the creative looks, the background estimates) must match the TypeScript filters,
//! including the reduced-resolution paths that the small golden renders do not reach.

mod common;

use pe_develop::cpu::background::background_buffer;
use pe_develop::cpu::creative::light_buffer;
use pe_develop::cpu::dehaze::{dark_channel, estimate_atmosphere, stats_proxy};
use pe_develop::cpu::filters::{blurred_luma, Plane, ReducedPlane};
use pe_develop::cpu::RgbImage;
use pe_develop::creative::{LightSpec, Spread};

/// Same rounding argument as for the full renders: f32 storage, f64 maths on both sides.
const TOLERANCE: f32 = 1e-6;

fn rgb(image: &pe_develop::LinearImage) -> RgbImage {
    let data = image.data.chunks_exact(4).flat_map(|px| [px[0], px[1], px[2]]).collect();
    RgbImage { width: image.width, height: image.height, data }
}

fn assert_plane(name: &str, got: &ReducedPlane, want: &common::GoldenPlane) {
    assert_eq!((got.factor, got.plane.width, got.plane.height), (want.factor, want.width, want.height), "{name}: plane size");
    let (d, i) = common::max_diff(&got.plane.data, &want.plane);
    println!("{name:<24} factor {} max diff {d:.2e}", got.factor);
    assert!(d <= TOLERANCE, "{name}: value {i} differs by {d}");
}

#[test]
fn blurred_luma_matches() {
    let golden = common::load();
    let img = rgb(&golden.filter_image());
    assert!(golden.filters.blurred_luma.iter().any(|b| b.result.factor > 2), "covers a downsampled blur");
    for b in &golden.filters.blurred_luma {
        assert_plane(&format!("blurred luma σ {}", b.sigma), &blurred_luma(&img, b.sigma), &b.result);
    }
}

#[test]
fn dark_channel_matches() {
    let golden = common::load();
    let dark = &golden.filters.dark_channel;
    assert!(dark.result.factor > 1, "covers a downsampled dark channel");
    assert_plane("dark channel", &dark_channel(&rgb(&golden.filter_image()), dark.atmosphere), &dark.result);
}

#[test]
fn atmosphere_matches() {
    let golden = common::load();
    let a = &golden.filters.atmosphere;
    let got = estimate_atmosphere(&golden.filter_image(), &a.matrix);
    for (g, w) in got.iter().zip(a.result) {
        assert!((g - w).abs() < 1e-12, "atmosphere {got:?} vs {:?}", a.result);
    }
}

#[test]
fn stats_proxy_matches() {
    let golden = common::load();
    let want = &golden.filters.proxy;
    let image = golden.filter_image();
    let proxy = stats_proxy(&image, want.max_size);
    assert_eq!((proxy.width, proxy.height), (want.width, want.height));
    let (d, i) = common::max_diff(&rgb(&proxy).data, &want.rgb);
    assert!(d <= TOLERANCE, "proxy value {i} differs by {d}");
}

#[test]
fn light_buffers_match() {
    let golden = common::load();
    let img = rgb(&golden.filter_image());
    assert!(golden.filters.light_buffers.iter().all(|b| b.factor > 1), "covers downsampled light buffers");
    for want in &golden.filters.light_buffers {
        let spread = [Spread::Glow, Spread::Halation, Spread::All][want.spread as usize];
        let got = light_buffer(&img, LightSpec { spread, sigma: want.sigma }, want.threshold);
        for (c, channel) in got.channels.iter().enumerate() {
            let plane = common::GoldenPlane { factor: want.factor, width: want.width, height: want.height, plane: want.rgb.iter().skip(c).step_by(3).copied().collect() };
            assert_plane(&format!("light {spread:?} σ {} channel {c}", want.sigma), channel, &plane);
        }
        for &[x, y, r, g, b] in &want.samples {
            let read = got.at(x as u32, y as u32);
            for (got, want) in read.iter().zip([r, g, b]) {
                assert!((got - want).abs() < 1e-12, "light {spread:?} at ({x}, {y}): {read:?} vs {:?}", [r, g, b]);
            }
        }
    }
}

#[test]
fn background_buffers_match() {
    let golden = common::load();
    let f = &golden.filters;
    let img = rgb(&golden.filter_image());
    let coverage = Plane { width: f.width, height: f.height, data: f.coverage.clone() };
    assert!(f.background_buffers.iter().all(|b| b.factor > 1), "covers downsampled background buffers");
    for want in &f.background_buffers {
        let got = background_buffer(&img, &coverage, want.sigma);
        for (c, channel) in got.channels.iter().enumerate() {
            let plane = common::GoldenPlane { factor: want.factor, width: want.width, height: want.height, plane: want.rgba.iter().skip(c).step_by(4).copied().collect() };
            assert_plane(&format!("background σ {} channel {c}", want.sigma), channel, &plane);
        }
        for &[x, y, r, g, b, k] in &want.samples {
            let read = got.at(x as u32, y as u32);
            for (got, want) in read.iter().zip([r, g, b, k]) {
                assert!((got - want).abs() < 1e-12, "background at ({x}, {y}): {read:?} vs {:?}", [r, g, b, k]);
            }
        }
    }
}
