//! Develops a photo for export: the whole pipeline at the source's resolution, on the GPU when it
//! can take the image and on the CPU otherwise (both give the same result, see pe-develop's
//! tests). The result is the input of [`crate::export_image`]. Shared by pe-cli and the app.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use pe_develop::color::ColorSpace;
use pe_develop::cpu::render_cpu;
use pe_develop::gpu::{GpuError, GpuRenderer};
use pe_develop::params::{build_render_params, RenderContext, RenderParams};
use pe_develop::settings::DevelopSettings;
use pe_develop::LinearImage;

use crate::RgbF32;

/// Sources of at least this many pixels skip the GPU: it refused one that large before. Opening a
/// GPU takes ~0.3 s on a software renderer, which a batch of exports would otherwise pay per photo
/// only to be refused again.
static GPU_REFUSED_PIXELS: AtomicU64 = AtomicU64::new(u64::MAX);

/// A developed image and how it was made.
pub struct Rendered {
    /// Encoded working-space RGB at the crop's size.
    pub encoded: RgbF32,
    /// The GPU that rendered, e.g. "llvmpipe (Vulkan)", or "CPU".
    pub renderer: String,
    /// Why the GPU did not render, when it was allowed to.
    pub gpu_problem: Option<String>,
    pub render_ms: f64,
}

/// Develops `source` (described by `ctx`) with `settings`. With `allow_gpu` the GPU renders
/// when one is available and large enough for the image; otherwise the CPU does.
///
/// Auto white balance and auto CA use the measurements in `ctx.auto`. Callers that downscale the
/// decoded photo for the render measure it before that, as Develop measures its own decode
/// (`ctx.auto.measure_for(settings, &decoded)`); what is still missing is measured on `source`
/// here, so those corrections are never left out.
pub fn render(source: &LinearImage, ctx: &RenderContext, settings: &DevelopSettings, allow_gpu: bool) -> Rendered {
    let start = Instant::now();
    let mut ctx = ctx.clone();
    ctx.auto.measure_for(settings, source);
    let params = build_render_params(settings, &ctx);
    let (width, height) = params.output_size();
    let ms = || start.elapsed().as_secs_f64() * 1e3;
    let mut gpu_problem = None;
    if allow_gpu {
        match render_on_gpu(source, &params) {
            Ok((data, renderer)) => return Rendered { encoded: RgbF32 { width, height, data }, renderer, gpu_problem, render_ms: ms() },
            Err(problem) => gpu_problem = Some(problem),
        }
    }
    let data = render_cpu(source, &params, ColorSpace::Srgb).encoded;
    Rendered { encoded: RgbF32 { width, height, data }, renderer: "CPU".into(), gpu_problem, render_ms: ms() }
}

/// The encoded working-space RGB and the GPU's name, or why the GPU cannot render it. A GPU is
/// opened for this render only: an export's buffers are large, and keeping them between exports
/// would hold that memory.
fn render_on_gpu(source: &LinearImage, params: &RenderParams) -> Result<(Vec<f32>, String), String> {
    let pixels = source.width as u64 * source.height as u64;
    let refused = GPU_REFUSED_PIXELS.load(Ordering::Relaxed);
    if pixels >= refused {
        return Err(format!("the GPU refused an image of {refused} pixels before"));
    }
    let result = GpuRenderer::new().and_then(|mut gpu| {
        gpu.set_source(source)?;
        let out = gpu.render(params, ColorSpace::Srgb, true)?;
        Ok((out.encoded, gpu.adapter_name()))
    });
    if let Err(GpuError::TooLarge { .. }) = result {
        GPU_REFUSED_PIXELS.fetch_min(pixels, Ordering::Relaxed);
    }
    result.map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ramp(width: u32, height: u32) -> LinearImage {
        let data = (0..width * height).flat_map(|i| [(i % width) as f32 / width as f32, 0.2, 0.05, 1.0]).collect();
        LinearImage { width, height, data }
    }

    #[test]
    fn renders_the_crop_on_the_cpu() {
        let mut settings = DevelopSettings::default();
        settings.crop.right = 0.5;
        let out = render(&ramp(8, 4), &RenderContext::new(false, 8, 4), &settings, false);
        assert_eq!((out.encoded.width, out.encoded.height, out.encoded.data.len()), (4, 4, 4 * 4 * 3));
        assert_eq!((out.renderer.as_str(), out.gpu_problem), ("CPU", None));
    }

    #[test]
    fn auto_white_balance_is_never_left_out() {
        let warm = LinearImage { width: 4, height: 2, data: [0.27, 0.18, 0.11, 1.0].repeat(8) };
        let mut auto = DevelopSettings::default();
        auto.white_balance.mode = "auto".into();
        let is_neutral = |ctx: &RenderContext, settings: &DevelopSettings| {
            let [r, g, b] = render(&warm, ctx, settings, false).encoded.data[..3] else { unreachable!() };
            (r - g).abs() < 0.01 && (b - g).abs() < 0.01
        };
        assert!(!is_neutral(&RenderContext::new(false, 4, 2), &DevelopSettings::default()), "the source is warm");
        // Measured by the caller (on the decoded photo), or here when the caller did not.
        let mut measured = RenderContext::new(false, 4, 2);
        measured.auto.measure_for(&auto, &warm);
        assert!(measured.auto.white_balance.is_some());
        assert!(is_neutral(&measured, &auto));
        assert!(is_neutral(&RenderContext::new(false, 4, 2), &auto));
    }

    #[test]
    fn the_gpu_matches_the_cpu_or_reports_why_not() {
        let (source, ctx, settings) = (ramp(16, 8), RenderContext::new(true, 16, 8), DevelopSettings::default());
        let gpu = render(&source, &ctx, &settings, true);
        if let Some(problem) = &gpu.gpu_problem {
            eprintln!("GPU part NOT RUN: {problem}");
            assert_eq!(gpu.renderer, "CPU");
            return;
        }
        let cpu = render(&source, &ctx, &settings, false);
        let max_diff = gpu.encoded.data.iter().zip(&cpu.encoded.data).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
        assert!(max_diff < 1e-4, "GPU and CPU differ by {max_diff}");
    }
}
