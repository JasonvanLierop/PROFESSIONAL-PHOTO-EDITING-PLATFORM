//! The interface the Swift app uses (generated bindings via UniFFI).
//!
//! An [`Editor`] holds one opened photo: its preview stays on the GPU, and every
//! [`Editor::render`] call develops it with new slider values and returns RGBA8 pixels (sRGB) to
//! show. Everything runs locally.

use std::path::Path;
use std::sync::{Arc, Mutex};

use pe_develop::params::RenderContext;
use pe_develop::preview::{PreviewError, PreviewRenderer};
use pe_develop::settings::DevelopSettings;
use pe_raw::{downscale, open_file, OpenOptions};

uniffi::setup_scaffolding!();

/// The sliders of the proof of concept, with the web app's ranges.
#[derive(Clone, Debug, Default, uniffi::Record)]
pub struct Adjustments {
    /// -100 … 100
    pub temperature: f64,
    /// -100 … 100
    pub tint: f64,
    /// -5 … 5 EV
    pub exposure: f64,
    /// -100 … 100 (all below)
    pub contrast: f64,
    pub highlights: f64,
    pub shadows: f64,
    pub whites: f64,
    pub blacks: f64,
    pub vibrance: f64,
    pub saturation: f64,
}

impl Adjustments {
    fn to_settings(&self) -> DevelopSettings {
        let mut s = DevelopSettings::default();
        s.white_balance.temperature = self.temperature;
        s.white_balance.tint = self.tint;
        s.light.exposure = self.exposure;
        s.light.contrast = self.contrast;
        s.light.highlights = self.highlights;
        s.light.shadows = self.shadows;
        s.light.whites = self.whites;
        s.light.blacks = self.blacks;
        s.color.vibrance = self.vibrance;
        s.color.saturation = self.saturation;
        s
    }
}

#[derive(Clone, Debug, uniffi::Record)]
pub struct PhotoSummary {
    pub width: u32,
    pub height: u32,
    pub preview_width: u32,
    pub preview_height: u32,
    pub is_raw: bool,
    /// "Canon EOS M50", empty when unknown.
    pub camera: String,
    pub decode_ms: f64,
    /// "Apple M1 (Metal)", or "CPU" when no GPU could be used.
    pub renderer: String,
}

#[derive(Clone, Debug, uniffi::Record)]
pub struct RenderedFrame {
    pub width: u32,
    pub height: u32,
    /// RGBA8, sRGB, row-major, 4 bytes per pixel.
    pub rgba: Vec<u8>,
    /// Whole call: parameters, GPU work and read-back.
    pub total_ms: f64,
    pub compute_ms: f64,
    pub readback_ms: f64,
}

#[derive(Debug, uniffi::Error)]
pub enum EditorError {
    Open { message: String },
    Render { message: String },
    NoPhoto,
}

impl std::fmt::Display for EditorError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            EditorError::Open { message } => write!(f, "cannot open the photo: {message}"),
            EditorError::Render { message } => write!(f, "cannot render: {message}"),
            EditorError::NoPhoto => write!(f, "no photo is open"),
        }
    }
}

impl std::error::Error for EditorError {}

#[derive(uniffi::Object)]
pub struct Editor {
    renderer: Mutex<PreviewRenderer>,
}

#[uniffi::export]
impl Editor {
    /// Creates an editor. The GPU is opened with the first photo (the CPU renders without one).
    #[uniffi::constructor]
    pub fn new() -> Arc<Self> {
        Arc::new(Editor { renderer: Mutex::new(PreviewRenderer::new()) })
    }

    /// Opens a photo (RAW, JPEG, PNG, TIFF) and prepares a preview of at most `max_size` pixels
    /// on the long side.
    pub fn open(&self, path: String, max_size: u32) -> Result<PhotoSummary, EditorError> {
        let photo = open_file(Path::new(&path), OpenOptions::default()).map_err(|e| EditorError::Open { message: e.to_string() })?;
        let preview = downscale(&photo.image, max_size.max(64));
        let context = RenderContext {
            full_width: photo.image.width,
            full_height: photo.image.height,
            ..RenderContext::new(photo.is_raw, preview.width, preview.height)
        };
        let summary = PhotoSummary {
            width: photo.image.width,
            height: photo.image.height,
            preview_width: preview.width,
            preview_height: preview.height,
            is_raw: photo.is_raw,
            camera: format!("{} {}", photo.info.make, photo.info.model).trim().to_string(),
            decode_ms: photo.decode_ms,
            renderer: String::new(),
        };
        let mut renderer = self.renderer.lock().unwrap();
        renderer.set_source(preview, context);
        renderer.prepare();
        Ok(PhotoSummary { renderer: renderer.renderer_name(), ..summary })
    }

    /// Develops the preview with these slider values.
    pub fn render(&self, adjustments: Adjustments) -> Result<RenderedFrame, EditorError> {
        let frame = self.renderer.lock().unwrap().render(&adjustments.to_settings()).map_err(|e| match e {
            PreviewError::NoSource => EditorError::NoPhoto,
            e => EditorError::Render { message: e.to_string() },
        })?;
        Ok(RenderedFrame {
            width: frame.width,
            height: frame.height,
            rgba: frame.rgba,
            total_ms: frame.total_ms,
            compute_ms: frame.compute_ms,
            readback_ms: frame.readback_ms,
        })
    }

    /// Why the GPU is not used, if it is not.
    pub fn gpu_problem(&self) -> Option<String> {
        self.renderer.lock().unwrap().gpu_problem().map(str::to_string)
    }
}

/// LibRaw's version, e.g. "0.21.3-Release".
#[uniffi::export]
pub fn libraw_version() -> String {
    pe_raw::libraw_version()
}
