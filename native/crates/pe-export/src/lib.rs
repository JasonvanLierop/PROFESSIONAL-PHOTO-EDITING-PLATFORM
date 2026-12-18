//! Export of developed photos: the Rust port of `src/modules/export` (web app).
//!
//! Input is the renderer's encoded working-space RGB (pe-develop's `encoded` output, made by
//! [`render::render`] on the GPU or CPU). The export undoes the sRGB curve, resizes in linear
//! light (Lanczos-3), converts to the output colour space, sharpens for the screen if asked,
//! quantises to 8 or 16 bits and encodes JPEG, WebP, PNG or TIFF with the ICC profile, EXIF and
//! XMP embedded.
//!
//! Not ported yet: watermarks (refused when enabled) and transparency (the Rust renderer has no
//! background removal, so images are opaque).

mod encode;
pub mod icc;
pub mod metadata;
pub mod naming;
pub mod output;
pub mod render;
pub mod resize;
pub mod save;
pub mod settings;

pub use metadata::PhotoMetadata;
pub use settings::{ExportFormat, ExportSettings, MetadataMode, OutputSharpening, OutputSpace, ResizeMode, ResizeOptions};

/// Largest width or height of an export (the web app's resize limit).
pub const MAX_SIDE: u32 = 65_000;
/// Largest export in pixels: keeps the float buffers of one export within a few GB.
pub const MAX_PIXELS: u64 = 250_000_000;

/// RGB float image, 3 values per pixel, row-major.
#[derive(Clone, Debug, PartialEq)]
pub struct RgbF32 {
    pub width: u32,
    pub height: u32,
    pub data: Vec<f32>,
}

impl RgbF32 {
    /// Checks that the size is usable and matches the data.
    fn validate(&self) -> Result<(), ExportError> {
        if self.width == 0 || self.height == 0 {
            return Err(ExportError::InvalidInput(format!("empty image ({} × {})", self.width, self.height)));
        }
        let expected = self.width as u64 * self.height as u64 * 3;
        if self.data.len() as u64 != expected {
            return Err(ExportError::InvalidInput(format!("{} values for a {} × {} RGB image (expected {expected})", self.data.len(), self.width, self.height)));
        }
        Ok(())
    }
}

#[derive(Debug)]
pub enum ExportError {
    InvalidInput(String),
    TooLarge { width: u32, height: u32, reason: String },
    Unsupported(String),
    Resize(String),
    Encode(String),
    Io(std::io::Error),
    /// The output file exists and overwriting was not asked for.
    Exists(std::path::PathBuf),
}

impl std::fmt::Display for ExportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ExportError::InvalidInput(e) => write!(f, "invalid export input: {e}"),
            ExportError::TooLarge { width, height, reason } => write!(f, "export of {width} × {height} pixels is too large: {reason}"),
            ExportError::Unsupported(e) => write!(f, "not supported by the export yet: {e}"),
            ExportError::Resize(e) => write!(f, "resize failed: {e}"),
            ExportError::Encode(e) => write!(f, "encoding failed: {e}"),
            ExportError::Io(e) => write!(f, "cannot write the file: {e}"),
            ExportError::Exists(p) => write!(f, "{} exists (overwriting was not asked for)", p.display()),
        }
    }
}

impl std::error::Error for ExportError {}

/// An encoded file.
#[derive(Clone, Debug)]
pub struct ExportedImage {
    pub bytes: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

/// Size of the export of a `width` × `height` render (the full-size output of the photo), or
/// why it cannot be written.
pub fn export_size(width: u32, height: u32, s: &ExportSettings) -> Result<(u32, u32), ExportError> {
    let (w, h) = resize::target_size(width, height, &s.normalized().resize);
    check_size(w, h, s.format)?;
    Ok((w, h))
}

fn check_size(width: u32, height: u32, format: ExportFormat) -> Result<(), ExportError> {
    let too_large = |reason: String| Err(ExportError::TooLarge { width, height, reason });
    let max_side = format.max_side().min(MAX_SIDE);
    if width == 0 || height == 0 {
        return Err(ExportError::InvalidInput(format!("empty export size ({width} × {height})")));
    }
    if width.max(height) > max_side {
        return too_large(format!("{format:?} allows at most {max_side} pixels per side"));
    }
    if width as u64 * height as u64 > MAX_PIXELS {
        return too_large(format!("at most {} megapixels", MAX_PIXELS / 1_000_000));
    }
    Ok(())
}

/// Exports a rendered image at `size` (from [`export_size`] of the photo's full-size output;
/// the render itself may be smaller, as the web app renders downsized exports at twice the
/// target size). `encoded` is the renderer's encoded working-space RGB.
pub fn export_image(encoded: RgbF32, size: (u32, u32), settings: &ExportSettings, metadata: &PhotoMetadata) -> Result<ExportedImage, ExportError> {
    let s = settings.normalized();
    if s.watermark.enabled {
        return Err(ExportError::Unsupported("watermarks".into()));
    }
    encoded.validate()?;
    let (width, height) = size;
    check_size(width, height, s.format)?;

    let linear = output::encoded_to_linear(encoded);
    let linear = if size == (linear.width, linear.height) { linear } else { resize::resample(&linear, width, height)? };
    let samples = output::to_output_samples(&linear, s.color_space, s.effective_bit_depth(), s.sharpening);
    drop(linear);

    let ctx = metadata::ExifContext { width, height, is_srgb: s.color_space == OutputSpace::Srgb };
    let embedded = encode::Embedded {
        icc: icc::icc_profile(s.color_space)?,
        exif: metadata::exif_tags(metadata, &ctx, s.metadata),
        xmp: metadata::xmp_packet(metadata, s.metadata),
    };
    let bytes = encode::encode(&samples, width, height, s.format, s.quality_u8(), &embedded)?;
    Ok(ExportedImage { bytes, width, height })
}
