//! Export settings. Port of `src/modules/export/settings.ts`; the JSON form is the web app's
//! `ExportSettings`, so the app can pass the same object to either implementation.

use serde::Deserialize;

/// File formats written by the Rust export. The web app's "original" (copy the imported file
/// unchanged) needs no encoder and is left to the caller.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ExportFormat {
    #[default]
    Jpeg,
    Webp,
    Png,
    Tiff,
}

impl ExportFormat {
    pub fn extension(self) -> &'static str {
        match self {
            ExportFormat::Jpeg => "jpg",
            ExportFormat::Webp => "webp",
            ExportFormat::Png => "png",
            ExportFormat::Tiff => "tif",
        }
    }

    /// Format for a file extension (case-insensitive), e.g. "JPEG" or "tiff".
    pub fn from_extension(ext: &str) -> Option<ExportFormat> {
        match ext.to_ascii_lowercase().as_str() {
            "jpg" | "jpeg" => Some(ExportFormat::Jpeg),
            "webp" => Some(ExportFormat::Webp),
            "png" => Some(ExportFormat::Png),
            "tif" | "tiff" => Some(ExportFormat::Tiff),
            _ => None,
        }
    }

    /// Bit depths the format can hold; JPEG and WebP are always 8-bit.
    pub fn supports_16_bit(self) -> bool {
        matches!(self, ExportFormat::Png | ExportFormat::Tiff)
    }

    /// Largest width or height the format (or its encoder) can store.
    pub fn max_side(self) -> u32 {
        match self {
            ExportFormat::Jpeg => u16::MAX as u32,
            ExportFormat::Webp => 16_383,
            ExportFormat::Png | ExportFormat::Tiff => crate::MAX_SIDE,
        }
    }
}

/// Output colour spaces; each file gets the matching ICC profile.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum OutputSpace {
    #[default]
    Srgb,
    DisplayP3,
    AdobeRgb,
}

/// How the exported image is sized. Values are in pixels (megapixels for `Megapixels`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ResizeMode {
    #[default]
    None,
    LongEdge,
    ShortEdge,
    Width,
    Height,
    Megapixels,
}

#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ResizeOptions {
    pub mode: ResizeMode,
    pub value: f64,
    /// Never enlarge beyond the rendered size (the usual choice).
    pub dont_enlarge: bool,
}

impl Default for ResizeOptions {
    fn default() -> Self {
        ResizeOptions { mode: ResizeMode::None, value: 2048.0, dont_enlarge: true }
    }
}

/// Output sharpening for screen viewing, applied at the final size.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum OutputSharpening {
    #[default]
    Off,
    Low,
    Standard,
    High,
}

/// Which metadata goes into the file.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MetadataMode {
    #[default]
    All,
    NoLocation,
    Copyright,
    None,
}

/// Only whether a watermark was asked for: rendering one needs a text rasteriser, which the
/// Rust export does not have yet. An enabled watermark is refused, never silently dropped.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct WatermarkSettings {
    pub enabled: bool,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ExportSettings {
    pub format: ExportFormat,
    /// JPEG/WebP quality, 1..=100.
    pub quality: f64,
    /// 8 or 16; PNG/TIFF only (see [`ExportSettings::effective_bit_depth`]).
    pub bit_depth: u8,
    pub color_space: OutputSpace,
    pub resize: ResizeOptions,
    pub sharpening: OutputSharpening,
    pub metadata: MetadataMode,
    pub watermark: WatermarkSettings,
    /// File name template without extension (see [`crate::naming`]).
    pub file_name: String,
}

impl Default for ExportSettings {
    fn default() -> Self {
        ExportSettings {
            format: ExportFormat::Jpeg,
            quality: 90.0,
            bit_depth: 8,
            color_space: OutputSpace::Srgb,
            resize: ResizeOptions::default(),
            sharpening: OutputSharpening::Off,
            metadata: MetadataMode::All,
            watermark: WatermarkSettings::default(),
            file_name: "{name}".into(),
        }
    }
}

impl ExportSettings {
    /// Brings the numbers back into their valid ranges, as `normalizeExportSettings` does.
    pub fn normalized(&self) -> ExportSettings {
        let d = ExportSettings::default();
        let clamp = |v: f64, min: f64, max: f64, fallback: f64| if v.is_finite() { v.clamp(min, max) } else { fallback };
        ExportSettings {
            quality: clamp(self.quality, 1.0, 100.0, d.quality).round(),
            bit_depth: if self.bit_depth == 16 { 16 } else { 8 },
            resize: ResizeOptions { value: clamp(self.resize.value, 0.01, 65_000.0, d.resize.value), ..self.resize },
            file_name: if self.file_name.trim().is_empty() { d.file_name } else { self.file_name.clone() },
            ..self.clone()
        }
    }

    /// Bit depth actually written: 16 only where the format supports it.
    pub fn effective_bit_depth(&self) -> u8 {
        if self.bit_depth == 16 && self.format.supports_16_bit() {
            16
        } else {
            8
        }
    }

    /// Quality as the encoders take it, 1..=100.
    pub fn quality_u8(&self) -> u8 {
        if self.quality.is_finite() {
            self.quality.round().clamp(1.0, 100.0) as u8
        } else {
            90
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_web_apps_json() {
        let json = r#"{"format":"tiff","quality":82,"bitDepth":16,"colorSpace":"displayP3",
            "resize":{"mode":"longEdge","value":2048,"dontEnlarge":true},"sharpening":"standard",
            "metadata":"noLocation","watermark":{"enabled":false,"text":"© ","size":4},"fileName":"{name}-web"}"#;
        let s: ExportSettings = serde_json::from_str(json).unwrap();
        assert_eq!(s.format, ExportFormat::Tiff);
        assert_eq!(s.color_space, OutputSpace::DisplayP3);
        assert_eq!(s.resize, ResizeOptions { mode: ResizeMode::LongEdge, value: 2048.0, dont_enlarge: true });
        assert_eq!(s.sharpening, OutputSharpening::Standard);
        assert_eq!(s.metadata, MetadataMode::NoLocation);
        assert_eq!(s.effective_bit_depth(), 16);
        assert_eq!(s.file_name, "{name}-web");
    }

    #[test]
    fn missing_fields_take_the_defaults_and_numbers_are_clamped() {
        let s: ExportSettings = serde_json::from_str(r#"{"quality":500,"bitDepth":12,"resize":{"value":1e9}}"#).unwrap();
        let n = s.normalized();
        assert_eq!(n.quality, 100.0);
        assert_eq!(n.bit_depth, 8);
        assert_eq!(n.resize.value, 65_000.0);
        assert_eq!(n.format, ExportFormat::Jpeg);
        assert_eq!(ExportSettings { bit_depth: 16, ..ExportSettings::default() }.effective_bit_depth(), 8, "JPEG is always 8-bit");
    }
}
