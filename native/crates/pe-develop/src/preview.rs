//! Interactive preview rendering: one source image, developed again for every settings change.
//! Uses the GPU renderer and falls back to the CPU renderer when no GPU can be used. The apps
//! (pe-ffi, the Tauri app) share this so they choose the renderer the same way.

use std::time::Instant;

use crate::color::ColorSpace;
use crate::cpu::render_cpu;
use crate::gpu::{GpuError, GpuRenderer};
use crate::masks::MaskPlane;
use crate::params::{build_render_params, RenderContext};
use crate::settings::DevelopSettings;
use crate::LinearImage;

/// A developed frame: RGBA8, sRGB, row-major, 4 bytes per pixel.
#[derive(Clone, Debug)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    /// Whole call: parameters, rendering and read-back.
    pub total_ms: f64,
    pub compute_ms: f64,
    pub readback_ms: f64,
}

#[derive(Debug)]
pub enum PreviewError {
    NoSource,
    Gpu(GpuError),
}

impl std::fmt::Display for PreviewError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PreviewError::NoSource => write!(f, "no photo is open"),
            PreviewError::Gpu(e) => write!(f, "cannot render: {e}"),
        }
    }
}

impl std::error::Error for PreviewError {}

struct Source {
    image: LinearImage,
    /// Also keeps the measurements of the image for Auto white balance and auto CA, made when
    /// settings first ask for them.
    context: RenderContext,
    /// False until the image is on the GPU, and when it cannot go there (then the CPU renders).
    on_gpu: bool,
}

pub struct PreviewRenderer {
    /// Opened on the first render, so opening a photo does not wait for the GPU.
    gpu: Option<Result<GpuRenderer, String>>,
    /// Why the current source is rendered on the CPU, if it is.
    gpu_problem: Option<String>,
    source: Option<Source>,
    cpu_only: bool,
}

impl Default for PreviewRenderer {
    fn default() -> Self {
        Self::new()
    }
}

impl PreviewRenderer {
    pub fn new() -> Self {
        PreviewRenderer { gpu: None, gpu_problem: None, source: None, cpu_only: false }
    }

    /// A renderer that never uses the GPU (tests, and machines with a broken driver).
    pub fn cpu_only() -> Self {
        PreviewRenderer { cpu_only: true, ..Self::new() }
    }

    /// Replaces the source image. `context` describes it (RAW or not, original size).
    pub fn set_source(&mut self, image: LinearImage, context: RenderContext) {
        self.gpu_problem = None;
        self.source = Some(Source { image, context, on_gpu: false });
    }

    /// Supplies (or replaces) the AI selection plane of `target` (`subject`, `sky`, …) for the
    /// current source, e.g. once a model has computed it. Until then masks that need it are left
    /// out of the render (see `RenderParams::ai_pending`).
    pub fn set_ai_plane(&mut self, target: &str, plane: MaskPlane) -> Result<(), PreviewError> {
        let source = self.source.as_mut().ok_or(PreviewError::NoSource)?;
        source.context.ai_planes.insert(target, std::sync::Arc::new(plane));
        Ok(())
    }

    pub fn source(&self) -> Option<&LinearImage> {
        self.source.as_ref().map(|s| &s.image)
    }

    /// "llvmpipe (Vulkan)", or "CPU" when the current source is not rendered on a GPU.
    pub fn renderer_name(&self) -> String {
        match (&self.gpu, &self.source) {
            (Some(Ok(gpu)), Some(Source { on_gpu: true, .. })) => gpu.adapter_name(),
            _ => "CPU".into(),
        }
    }

    /// Why the GPU is not used for the current source, if it is not.
    pub fn gpu_problem(&self) -> Option<&str> {
        self.gpu_problem.as_deref()
    }

    /// Develops the source with `settings`.
    pub fn render(&mut self, settings: &DevelopSettings) -> Result<Frame, PreviewError> {
        let start = Instant::now();
        self.prepare();
        let source = self.source.as_mut().ok_or(PreviewError::NoSource)?;
        source.context.auto.measure_for(settings, &source.image);
        let source = &*source;
        let params = build_render_params(settings, &source.context);
        if let (true, Some(Ok(gpu))) = (source.on_gpu, self.gpu.as_mut()) {
            let out = gpu.render(&params, ColorSpace::Srgb, false).map_err(PreviewError::Gpu)?;
            return Ok(Frame {
                width: out.width,
                height: out.height,
                rgba: out.rgba8,
                total_ms: start.elapsed().as_secs_f64() * 1e3,
                compute_ms: out.timings.compute_ms,
                readback_ms: out.timings.readback_ms,
            });
        }
        let t = Instant::now();
        let out = render_cpu(&source.image, &params, ColorSpace::Srgb);
        let compute_ms = t.elapsed().as_secs_f64() * 1e3;
        let to8 = |v: f32| (v * 255.0).round() as u8;
        let rgba = out.output.chunks_exact(3).flat_map(|p| [to8(p[0]), to8(p[1]), to8(p[2]), 255]).collect();
        Ok(Frame { width: out.width, height: out.height, rgba, total_ms: start.elapsed().as_secs_f64() * 1e3, compute_ms, readback_ms: 0.0 })
    }

    /// Opens the GPU (once) and uploads a new source to it, which [`Self::render`] otherwise does
    /// first; records why when either fails, and the CPU renders instead.
    pub fn prepare(&mut self) {
        let Some(source) = self.source.as_mut() else { return };
        if self.cpu_only || source.on_gpu || self.gpu_problem.is_some() {
            return;
        }
        let gpu = self.gpu.get_or_insert_with(|| GpuRenderer::new().map_err(|e| e.to_string()));
        let result = match gpu {
            Ok(gpu) => gpu.set_source(&source.image).map_err(|e| e.to_string()),
            Err(e) => Err(e.clone()),
        };
        match result {
            Ok(()) => source.on_gpu = true,
            Err(e) => self.gpu_problem = Some(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grey(width: u32, height: u32, value: f32) -> LinearImage {
        LinearImage { width, height, data: [value, value, value, 1.0].repeat((width * height) as usize) }
    }

    #[test]
    fn renders_on_the_cpu_and_follows_the_settings() {
        let mut r = PreviewRenderer::cpu_only();
        assert!(matches!(r.render(&DevelopSettings::default()), Err(PreviewError::NoSource)));
        r.set_source(grey(3, 2, 0.18), RenderContext::new(false, 3, 2));
        let normal = r.render(&DevelopSettings::default()).unwrap();
        assert_eq!((normal.width, normal.height, normal.rgba.len()), (3, 2, 24));
        assert_eq!(normal.rgba[3], 255);
        let mut brighter = DevelopSettings::default();
        brighter.light.exposure = 1.0;
        assert!(r.render(&brighter).unwrap().rgba[0] > normal.rgba[0]);
        assert_eq!(r.renderer_name(), "CPU");
    }

    #[test]
    fn auto_white_balance_is_measured_from_the_source() {
        let mut r = PreviewRenderer::cpu_only();
        let warm = LinearImage { width: 4, height: 2, data: [0.27, 0.18, 0.11, 1.0].repeat(8) };
        r.set_source(warm, RenderContext::new(false, 4, 2));
        let as_shot = r.render(&DevelopSettings::default()).unwrap();
        assert!(as_shot.rgba[0] > as_shot.rgba[2] + 40, "{:?}", &as_shot.rgba[..4]);
        let mut auto = DevelopSettings::default();
        auto.white_balance.mode = "auto".into();
        let neutral = r.render(&auto).unwrap();
        let [red, green, blue] = [0, 1, 2].map(|c| neutral.rgba[c] as i32);
        assert!((red - green).abs() <= 1 && (blue - green).abs() <= 1, "{:?}", &neutral.rgba[..4]);
    }

    #[test]
    fn an_ai_mask_renders_once_its_plane_is_supplied() {
        let mut r = PreviewRenderer::cpu_only();
        let plane = || MaskPlane::new(1, 1, vec![1.0]).unwrap();
        assert!(matches!(r.set_ai_plane("sky", plane()), Err(PreviewError::NoSource)));
        r.set_source(grey(4, 2, 0.18), RenderContext::new(false, 4, 2));
        let masks = serde_json::json!([{ "components": [{ "type": "ai", "target": "sky" }], "adjust": { "exposure": 1 } }]);
        let s = DevelopSettings { masks: serde_json::from_value(masks).unwrap(), ..DevelopSettings::default() };
        let without = r.render(&s).unwrap();
        assert_eq!(without.rgba, r.render(&DevelopSettings::default()).unwrap().rgba);
        r.set_ai_plane("sky", plane()).unwrap();
        assert!(r.render(&s).unwrap().rgba[0] > without.rgba[0]);
    }

    #[test]
    fn gpu_and_cpu_agree_when_a_gpu_is_available() {
        let mut gpu = PreviewRenderer::new();
        gpu.set_source(grey(8, 4, 0.3), RenderContext::new(false, 8, 4));
        let frame = gpu.render(&DevelopSettings::default()).unwrap();
        if let Some(problem) = gpu.gpu_problem() {
            eprintln!("GPU part NOT RUN: {problem}");
            assert_eq!(gpu.renderer_name(), "CPU");
            return;
        }
        let mut cpu = PreviewRenderer::cpu_only();
        cpu.set_source(grey(8, 4, 0.3), RenderContext::new(false, 8, 4));
        let reference = cpu.render(&DevelopSettings::default()).unwrap();
        let max_diff = frame.rgba.iter().zip(&reference.rgba).map(|(a, b)| a.abs_diff(*b)).max().unwrap();
        assert!(max_diff <= 1, "GPU and CPU differ by {max_diff} code values");
    }
}
