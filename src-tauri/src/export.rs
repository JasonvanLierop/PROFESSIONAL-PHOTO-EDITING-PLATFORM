//! Export through the Rust engine: the photo is decoded, developed at the size the export needs
//! (pe-develop, GPU or CPU) and encoded (pe-export) here, and the page receives only the finished
//! file. Full-resolution pixels never cross the IPC.
//!
//! The page's own export code still handles everything this one cannot do yet: `ExportRequest`
//! names those settings, and the page then exports in the browser, so none is dropped.

use std::time::Instant;

use pe_develop::masks::AiPlanes;
use pe_develop::params::{build_render_params, RenderContext};
use pe_develop::settings::{unsupported_settings, DevelopSettings};
use pe_export::{export_image, export_size, ExportSettings, PhotoMetadata};
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::engine::{decode, PhotoKind};

/// The settings of one export, as the page's JSON: `DevelopSettings`, `ExportSettings` and the
/// photo's catalogue `PhotoMetadata` (for EXIF and XMP).
#[derive(Debug)]
pub struct ExportRequest {
    develop: DevelopSettings,
    export: ExportSettings,
    metadata: PhotoMetadata,
}

impl ExportRequest {
    /// Reads the page's settings. Fails with the settings this export cannot do yet, or cannot
    /// read: develop settings as dotted paths (`unsupported_settings`), `export.watermark`, or a
    /// parse error.
    pub fn parse(develop: Value, export: Value, metadata: Value) -> Result<Self, Vec<String>> {
        // AI selections are computed in the page; their planes do not reach the app yet.
        let mut unsupported = unsupported_settings(&develop, &AiPlanes::default());
        let develop = read::<DevelopSettings>("develop", develop, &mut unsupported);
        let export = read::<ExportSettings>("export", export, &mut unsupported);
        let metadata = read::<PhotoMetadata>("metadata", metadata, &mut unsupported);
        // pe-export refuses a watermark rather than leaving it out (a text renderer is missing).
        if export.as_ref().is_some_and(|e| e.watermark.enabled) {
            unsupported.push("export.watermark".into());
        }
        match (develop, export, metadata) {
            (Some(develop), Some(export), Some(metadata)) if unsupported.is_empty() => Ok(ExportRequest { develop, export, metadata }),
            _ => Err(unsupported),
        }
    }
}

/// Deserialises one part of the request, recording why it cannot be read.
fn read<T: DeserializeOwned>(name: &str, json: Value, problems: &mut Vec<String>) -> Option<T> {
    serde_json::from_value(json).map_err(|e| problems.push(format!("{name}: {e}"))).ok()
}

/// Exports a photo from its file's bytes. `max_size` is the long side to decode at (`None`: full
/// resolution); the page chooses it as for its own export, twice the target when downsizing.
/// The export's size follows from the full-resolution output (after the crop), as in the web app.
pub fn export_photo(bytes: &[u8], kind: PhotoKind, max_size: Option<u32>, request: &ExportRequest) -> Result<Vec<u8>, String> {
    let ms = |since: Instant| since.elapsed().as_secs_f64() * 1e3;
    let start = Instant::now();
    let decoded = decode(bytes, kind, max_size, Some(&request.develop))?;
    let decode_ms = ms(start);
    let ctx = &decoded.context;
    let (out_width, out_height) = build_render_params(&request.develop, &RenderContext::new(ctx.is_raw, ctx.full_width, ctx.full_height)).output_size();
    let size = export_size(out_width, out_height, &request.export).map_err(|e| e.to_string())?;
    let rendered = pe_export::render::render(&decoded.image, ctx, &request.develop, true);
    let source = (decoded.image.width, decoded.image.height);
    drop(decoded);

    let encode_start = Instant::now();
    let file = export_image(rendered.encoded, size, &request.export, &request.metadata).map_err(|e| e.to_string())?;
    // One line per export for diagnostics (the smoke test prints it): where the time went.
    let gpu = rendered.gpu_problem.map(|p| format!(" (GPU: {p})")).unwrap_or_default();
    eprintln!(
        "export {} × {} {:?}: decode {decode_ms:.0} ms at {} × {}, render {:.0} ms on {}{gpu}, encode {:.0} ms, {:.1} MB",
        file.width,
        file.height,
        request.export.format,
        source.0,
        source.1,
        rendered.render_ms,
        rendered.renderer,
        ms(encode_start),
        file.bytes.len() as f64 / 1e6,
    );
    Ok(file.bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::path::Path;

    /// A `width` × `height` PNG with a horizontal grey ramp.
    fn png(width: u32, height: u32) -> Vec<u8> {
        let pixels: Vec<u8> = (0..width * height).flat_map(|i| [(i % width * 255 / width) as u8; 3]).collect();
        let mut out = std::io::Cursor::new(Vec::new());
        image::write_buffer_with_format(&mut out, &pixels, width, height, image::ColorType::Rgb8, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    fn request(develop: Value, export: Value) -> ExportRequest {
        ExportRequest::parse(develop, export, json!({ "make": "Canon", "model": "EOS 5D Mark II", "keywords": ["harbour"] })).unwrap()
    }

    fn contains(haystack: &[u8], needle: &[u8]) -> bool {
        haystack.windows(needle.len()).any(|w| w == needle)
    }

    #[test]
    fn accepts_settings_the_rust_engine_renders_completely() {
        let mask = json!([{ "components": [{ "type": "linear", "x0": 0.5, "y0": 0, "x1": 0.5, "y1": 1 }], "adjust": { "exposure": 1 } }]);
        let develop = json!({ "light": { "exposure": 0.5 }, "detail": { "sharpening": { "amount": 40 } }, "masks": mask });
        let export = json!({ "format": "tiff", "bitDepth": 16, "colorSpace": "adobeRgb", "resize": { "mode": "longEdge", "value": 2048 }, "watermark": { "enabled": false, "text": "©" } });
        let metadata = json!({ "make": "Canon", "captureDate": 1_709_214_307_000_i64, "gps": { "latitude": 52.4, "longitude": 4.9 }, "orientation": 1 });
        assert!(ExportRequest::parse(develop, export, metadata).is_ok());
    }

    #[test]
    fn names_every_setting_it_cannot_do() {
        let ai_mask = json!([{ "components": [{ "type": "ai", "target": "sky" }], "adjust": { "exposure": 1 } }]);
        let develop = json!({ "masks": ai_mask, "retouch": [{ "kind": "heal" }] });
        let export = json!({ "watermark": { "enabled": true, "text": "© me" } });
        let unsupported = ExportRequest::parse(develop, export, json!({})).unwrap_err();
        assert_eq!(unsupported, ["retouch", "masks.0.components.0", "export.watermark"]);

        // The browser's "original" format is a copy, not an export; unreadable metadata is not dropped either.
        let unsupported = ExportRequest::parse(json!({}), json!({ "format": "original" }), json!({ "iso": "high" })).unwrap_err();
        assert!(unsupported[0].starts_with("export: unknown variant `original`"), "{unsupported:?}");
        assert!(unsupported[1].starts_with("metadata: invalid type"), "{unsupported:?}");
    }

    #[test]
    fn auto_corrections_and_creative_looks_are_done_in_rust() {
        let develop = json!({
            "whiteBalance": { "mode": "auto" },
            "optics": { "chromaticAberration": 100 },
            "creative": { "glow": { "amount": 40 }, "tiltShift": { "amount": 50, "angle": 90 } },
        });
        assert!(ExportRequest::parse(develop.clone(), json!({}), json!({})).is_ok());
        let unsupported = ExportRequest::parse(develop, json!({ "watermark": { "enabled": true } }), json!({})).unwrap_err();
        assert_eq!(unsupported, ["export.watermark"]);
    }

    #[test]
    fn auto_white_balance_is_measured_from_the_photo() {
        // A warm grey, exported downsized (decoded at 32 px, measured before that).
        let warm: Vec<u8> = [200, 150, 100].repeat(64 * 32);
        let mut bytes = std::io::Cursor::new(Vec::new());
        image::write_buffer_with_format(&mut bytes, &warm, 64, 32, image::ColorType::Rgb8, image::ImageFormat::Png).unwrap();
        let pixel = |develop: Value| {
            let req = request(develop, json!({ "format": "png", "resize": { "mode": "longEdge", "value": 16 } }));
            let file = export_photo(bytes.get_ref(), PhotoKind::Image, Some(32), &req).unwrap();
            image::load_from_memory(&file).unwrap().to_rgb8().get_pixel(8, 4).0.map(i32::from)
        };
        let as_shot = pixel(json!({}));
        assert!(as_shot[0] > as_shot[2] + 40, "{as_shot:?}");
        let [red, green, blue] = pixel(json!({ "whiteBalance": { "mode": "auto" } }));
        assert!((red - green).abs() <= 1 && (blue - green).abs() <= 1, "{:?}", [red, green, blue]);
    }

    #[test]
    fn exports_a_jpeg_with_its_crop_icc_profile_and_metadata() {
        let req = request(json!({ "crop": { "right": 0.5 } }), json!({ "format": "jpeg", "quality": 90 }));
        let file = export_photo(&png(64, 32), PhotoKind::Image, None, &req).unwrap();
        assert!(file.starts_with(&[0xff, 0xd8, 0xff]), "JPEG magic");
        let decoded = image::load_from_memory(&file).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (32, 32), "the crop's size");
        assert!(contains(&file, b"ICC_PROFILE\0"), "ICC profile embedded");
        assert!(contains(&file, b"EOS 5D Mark II"), "EXIF from the page's metadata");
        assert!(contains(&file, b"harbour"), "XMP keywords");
    }

    #[test]
    fn a_downsized_export_takes_its_size_from_the_full_resolution() {
        let req = request(json!({}), json!({ "format": "png", "resize": { "mode": "longEdge", "value": 40 } }));
        // Decoded at half size (as the page asks when downsizing), still sized from 64 × 32.
        let file = export_photo(&png(64, 32), PhotoKind::Image, Some(32), &req).unwrap();
        let decoded = image::load_from_memory(&file).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (40, 20));
    }

    #[test]
    fn errors_are_returned_not_panics() {
        let req = request(json!({}), json!({}));
        assert!(export_photo(b"not a photo", PhotoKind::Image, None, &req).is_err());
        let error = export_photo(b"not a photo", PhotoKind::Raw, None, &req).unwrap_err();
        assert!(error.contains("LibRaw"), "{error}");
        let too_wide = request(json!({}), json!({ "format": "webp", "resize": { "mode": "width", "value": 20000, "dontEnlarge": false } }));
        let error = export_photo(&png(8, 4), PhotoKind::Image, None, &too_wide).unwrap_err();
        assert!(error.contains("too large"), "{error}");
    }

    #[test]
    fn exports_a_raw_file() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../tests/fixtures/raw/canon-5d-mark-ii.cr2");
        let Ok(bytes) = std::fs::read(&path) else {
            eprintln!("RAW test NOT RUN: {} missing (npm run fixtures)", path.display());
            return;
        };
        let req = request(json!({ "light": { "exposure": 0.3 } }), json!({ "resize": { "mode": "longEdge", "value": 1024 } }));
        // The page decodes at twice the target for a downsized export: here half size, 2817 × 1876.
        let file = export_photo(&bytes, PhotoKind::Raw, Some(2048), &req).unwrap();
        let decoded = image::load_from_memory(&file).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (1024, 682));
    }
}
