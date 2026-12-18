//! The Rust photo engine of one window: decodes a photo (RAW through LibRaw, or JPEG/PNG/TIFF)
//! to a linear Rec.2020 preview and develops that preview with the page's develop settings.
//! Independent of Tauri, so it is tested here directly; `commands.rs` exposes it to the page.

use pe_develop::auto::AutoAnalysis;
use pe_develop::params::RenderContext;
use pe_develop::preview::{Frame, PreviewRenderer};
use pe_develop::settings::DevelopSettings;
use pe_develop::LinearImage;
use pe_raw::{decode_image, decode_raw, OpenOptions};
use serde::Serialize;

use crate::export::ExportRequest;

/// Up to this preview size RAW files are decoded at half size (2×2 binning instead of
/// demosaicing): about four times faster and ample for the screen. Same rule as the web app's
/// `decodeForDevelop` (src/modules/import/decode.ts).
const HALF_SIZE_LIMIT: u32 = 3000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PhotoKind {
    Raw,
    /// JPEG, PNG or TIFF (8 or 16 bits, sRGB).
    Image,
}

/// What the page learns about an opened photo.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenedPhoto {
    /// Size of the full-resolution develop image.
    pub width: u32,
    pub height: u32,
    /// Size of the preview kept for rendering.
    pub preview_width: u32,
    pub preview_height: u32,
    pub make: String,
    pub model: String,
    pub decode_ms: f64,
}

/// A photo decoded at the size a caller asked for.
pub struct Decoded {
    pub image: LinearImage,
    /// RAW or not, and the full resolution of which `image` may be a downscaled copy.
    pub context: RenderContext,
    pub opened: OpenedPhoto,
}

/// Decodes `bytes` to at most `max_size` pixels on the long side (`None`: full resolution).
/// Half-size decoding and the downscaled size follow the web app's `decodeForDevelop`, so the
/// page gets the same image size from either decoder. With `auto_for`, what those settings need
/// for Auto white balance and auto CA is measured on the image as decoded, before it is
/// downscaled, as Develop measures its decode (`context.auto`).
pub fn decode(bytes: &[u8], kind: PhotoKind, max_size: Option<u32>, auto_for: Option<&DevelopSettings>) -> Result<Decoded, String> {
    let max_size = max_size.map(|s| s.max(1));
    let half_size = kind == PhotoKind::Raw && max_size.is_some_and(|s| s <= HALF_SIZE_LIMIT);
    let photo = match kind {
        PhotoKind::Raw => decode_raw(bytes, OpenOptions { half_size, ..OpenOptions::default() }),
        PhotoKind::Image => decode_image(bytes, OpenOptions::default()),
    }
    .map_err(|e| e.to_string())?;
    let scale = if half_size { 2 } else { 1 };
    let (width, height) = (photo.image.width * scale, photo.image.height * scale);
    let mut auto = AutoAnalysis::default();
    if let Some(settings) = auto_for {
        auto.measure_for(settings, &photo.image);
    }
    let image = match max_size {
        Some(size) => box_downscale(photo.image, size),
        None => photo.image,
    };
    let opened = OpenedPhoto {
        width,
        height,
        preview_width: image.width,
        preview_height: image.height,
        make: photo.info.make,
        model: photo.info.model,
        decode_ms: photo.decode_ms,
    };
    let context = RenderContext { full_width: width, full_height: height, auto, ..RenderContext::new(photo.is_raw, image.width, image.height) };
    Ok(Decoded { image, context, opened })
}

#[derive(Default)]
pub struct Session {
    renderer: PreviewRenderer,
    /// Settings of this window's next export, from `prepare_export`.
    pub pending_export: Option<ExportRequest>,
}

impl Session {
    /// Decodes `bytes` and keeps a preview of at most `max_size` pixels on the long side
    /// (`None`: full resolution) for rendering. Replaces the previous photo.
    pub fn open(&mut self, bytes: &[u8], kind: PhotoKind, max_size: Option<u32>) -> Result<OpenedPhoto, String> {
        // The renderer measures for Auto white balance and auto CA itself, when settings ask.
        let Decoded { image, context, opened } = decode(bytes, kind, max_size, None)?;
        self.renderer.set_source(image, context);
        Ok(opened)
    }

    /// The preview as linear Rec.2020 RGB, 3 native-endian u16 per pixel: LibRaw's own output
    /// format, and under half the bytes of f32 RGBA (the IPC transfer dominates the time).
    pub fn preview_pixels(&self) -> Result<Vec<u8>, String> {
        let image = self.renderer.source().ok_or("no photo is open")?;
        Ok(image.data.chunks_exact(4).flat_map(|px| px[..3].iter().flat_map(|&v| to_u16(v).to_ne_bytes())).collect())
    }

    /// Develops the preview: RGBA8, sRGB, preview size.
    pub fn render(&mut self, settings: &DevelopSettings) -> Result<Frame, String> {
        self.renderer.render(settings).map_err(|e| e.to_string())
    }

    /// "llvmpipe (Vulkan)" or "CPU", and why the GPU is not used if it is not.
    pub fn renderer(&mut self) -> (String, Option<String>) {
        self.renderer.prepare();
        (self.renderer.renderer_name(), self.renderer.gpu_problem().map(str::to_string))
    }
}

/// Box-downscales by the smallest whole factor that brings the long side to at most `max_side`:
/// the web app's `downscaleImage` (src/modules/develop/pipeline/convert.ts), whose preview sizes
/// the rest of the interface expects.
fn box_downscale(image: LinearImage, max_side: u32) -> LinearImage {
    let factor = image.width.max(image.height).div_ceil(max_side).max(1);
    if factor == 1 {
        return image;
    }
    let (w, h) = (image.width.div_ceil(factor), image.height.div_ceil(factor));
    let mut data = Vec::with_capacity((w * h * 4) as usize);
    for by in 0..h {
        for bx in 0..w {
            let mut sum = [0f64; 3];
            let mut n = 0.0;
            for y in by * factor..((by + 1) * factor).min(image.height) {
                for x in bx * factor..((bx + 1) * factor).min(image.width) {
                    let i = ((y * image.width + x) * 4) as usize;
                    for (total, &v) in sum.iter_mut().zip(&image.data[i..i + 3]) {
                        *total += v as f64;
                    }
                    n += 1.0;
                }
            }
            data.extend_from_slice(&[(sum[0] / n) as f32, (sum[1] / n) as f32, (sum[2] / n) as f32, 1.0]);
        }
    }
    LinearImage { width: w, height: h, data }
}

fn to_u16(v: f32) -> u16 {
    (v.clamp(0.0, 1.0) * 65535.0).round() as u16
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    /// A 4 × 2 PNG: left half black, right half white.
    fn png() -> Vec<u8> {
        let pixels: Vec<u8> = (0..8).flat_map(|i| if i % 4 < 2 { [0, 0, 0] } else { [255, 255, 255] }).collect();
        let mut out = std::io::Cursor::new(Vec::new());
        image::write_buffer_with_format(&mut out, &pixels, 4, 2, image::ColorType::Rgb8, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    #[test]
    fn opens_an_image_and_renders_it() {
        let mut session = Session::default();
        let opened = session.open(&png(), PhotoKind::Image, None).unwrap();
        assert_eq!((opened.width, opened.height, opened.preview_width, opened.preview_height), (4, 2, 4, 2));

        let pixels = session.preview_pixels().unwrap();
        let samples: Vec<u16> = pixels.chunks_exact(2).map(|b| u16::from_ne_bytes([b[0], b[1]])).collect();
        assert_eq!(samples.len(), 4 * 2 * 3);
        assert_eq!(&samples[0..3], &[0, 0, 0]);
        assert_eq!(&samples[6..9], &[65535, 65535, 65535], "white stays white in linear Rec.2020");

        let frame = session.render(&DevelopSettings::default()).unwrap();
        assert_eq!((frame.width, frame.height, frame.rgba.len()), (4, 2, 32));
        assert!(frame.rgba[0] < 10 && frame.rgba[8] > 245, "{:?}", &frame.rgba[..12]);
    }

    #[test]
    fn downscales_by_whole_factors_like_the_web_app() {
        let image = |w: u32, h: u32| LinearImage { width: w, height: h, data: (0..w * h).flat_map(|i| [i as f32, 0.0, 0.0, 1.0]).collect() };
        let same = box_downscale(image(5, 3), 5);
        assert_eq!((same.width, same.height), (5, 3));
        // 2817 × 1876 at most 2560: factor 2, not an exact 2560 (downscaleImage in convert.ts).
        let half = box_downscale(image(2817, 1876), 2560);
        assert_eq!((half.width, half.height), (1409, 938));
        // Edge blocks average only the pixels that exist: 5 × 1 by 2 → [0, 1], [2, 3], [4].
        let small = box_downscale(image(5, 1), 3);
        let reds: Vec<f32> = small.data.chunks(4).map(|p| p[0]).collect();
        assert_eq!(reds, [0.5, 2.5, 4.0]);
    }

    #[test]
    fn measures_for_auto_corrections_only_when_settings_need_it() {
        let mut auto = DevelopSettings::default();
        auto.white_balance.mode = "auto".into();
        let measured = |settings: Option<&DevelopSettings>| decode(&png(), PhotoKind::Image, Some(2), settings).unwrap().context.auto;
        assert!(measured(Some(&auto)).white_balance.is_some());
        assert_eq!(measured(Some(&DevelopSettings::default())), AutoAnalysis::default());
        assert_eq!(measured(None), AutoAnalysis::default());
    }

    #[test]
    fn errors_are_reported_not_panics() {
        let mut session = Session::default();
        assert!(session.preview_pixels().is_err());
        assert!(session.render(&DevelopSettings::default()).is_err());
        assert!(session.open(b"not a photo", PhotoKind::Image, Some(512)).is_err());
        let error = session.open(b"not a photo", PhotoKind::Raw, Some(512)).unwrap_err();
        assert!(error.contains("LibRaw"), "{error}");
    }

    #[test]
    fn decodes_a_raw_file_at_half_size_for_previews() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../tests/fixtures/raw/canon-5d-mark-ii.cr2");
        let Ok(bytes) = std::fs::read(&path) else {
            // The RAW samples are downloaded by `npm run fixtures`; CI for the app may not have them.
            eprintln!("RAW test NOT RUN: {} missing (npm run fixtures)", path.display());
            return;
        };
        let mut session = Session::default();
        let opened = session.open(&bytes, PhotoKind::Raw, Some(1024)).unwrap();
        assert_eq!(opened.make, "Canon");
        // Half size 2817 × 1876, then a factor of 3 (as the web app would).
        assert_eq!((opened.preview_width, opened.preview_height), (939, 626));
        assert_eq!((opened.width, opened.height), (5634, 3752), "full size is reported, not the half-size decode");
        let frame = session.render(&DevelopSettings::default()).unwrap();
        assert_eq!(frame.rgba.len() as u32, opened.preview_width * opened.preview_height * 4);
    }
}
