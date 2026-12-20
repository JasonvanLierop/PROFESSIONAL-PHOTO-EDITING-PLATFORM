//! The Rust photo engine of one window: decodes a photo (RAW through LibRaw, or JPEG/PNG/TIFF)
//! to a linear Rec.2020 preview and develops that preview with the page's develop settings.
//! Independent of Tauri, so it is tested here directly; `commands.rs` exposes it to the page.

use std::sync::Arc;

use pe_develop::auto::AutoAnalysis;
use pe_develop::masks::AiPlanes;
use pe_develop::params::RenderContext;
use pe_develop::preview::{Frame, PreviewRenderer};
use pe_develop::settings::{unsupported_settings, DevelopSettings};
use pe_develop::LinearImage;
use pe_raw::{decode_image, decode_raw, OpenOptions};
use serde::Serialize;
use serde_json::Value;

use crate::export::ExportRequest;
use crate::upload::Upload;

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

/// Largest whole factor `render_preview` downscales the preview by (a 2560 px preview to 160 px).
const MAX_DOWNSCALE: u32 = 16;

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
        Some(size) => downscale_to(photo.image, size),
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

/// Reads the page's develop settings for a render in Rust. Fails with the settings Rust cannot do
/// yet, as dotted paths (`unsupported_settings`), or with why the settings cannot be read: the
/// page then renders or exports them itself, so no setting is dropped. AI selections are computed
/// in the page; their planes do not reach the app yet.
pub fn supported_settings(settings: Value) -> Result<DevelopSettings, Vec<String>> {
    let unsupported = unsupported_settings(&settings, &AiPlanes::default());
    if !unsupported.is_empty() {
        return Err(unsupported);
    }
    serde_json::from_value(settings).map_err(|e| vec![format!("settings: {e}")])
}

/// What `Session::open` answers: the photo, and the id `render` knows it by.
#[derive(Debug, Serialize)]
pub struct SessionPhoto {
    /// Unique per window.
    pub id: u64,
    #[serde(flatten)]
    pub photo: OpenedPhoto,
}

/// A decoded photo the session keeps; shared between `opened` and `preview` without a copy.
#[derive(Clone)]
struct Photo {
    id: u64,
    image: Arc<LinearImage>,
    /// RAW or not, full size, and Auto white balance and auto CA as measured on `image`.
    context: RenderContext,
}

/// The photo Develop's preview shows.
struct PreviewPhoto {
    photo: Photo,
    /// Downscale factor of the copy the renderer holds; `None` until it holds one.
    rendered_at: Option<u32>,
}

#[derive(Default)]
pub struct Session {
    /// The photo `open` decoded last, for `preview_pixels`.
    opened: Option<Photo>,
    /// The photo `open` was asked to keep for Develop's preview. Other decodes (the full-
    /// resolution detail, analyses of other photos) do not replace it.
    preview: Option<PreviewPhoto>,
    renderer: PreviewRenderer,
    last_id: u64,
    /// Settings of this window's next export, from `prepare_export`.
    pub pending_export: Option<ExportRequest>,
    /// The photo this window is sending in chunks, where it cannot send a raw body (Android).
    pub upload: Upload,
}

impl Session {
    /// Decodes `bytes` to a preview of at most `max_size` pixels on the long side (`None`: full
    /// resolution) for `preview_pixels`; with `keep_for_preview` also for `render`.
    pub fn open(&mut self, bytes: &[u8], kind: PhotoKind, max_size: Option<u32>, keep_for_preview: bool) -> Result<SessionPhoto, String> {
        // Auto white balance and auto CA are measured when a render first needs them.
        let Decoded { image, context, opened } = decode(bytes, kind, max_size, None)?;
        self.last_id += 1;
        let photo = Photo { id: self.last_id, image: Arc::new(image), context };
        if keep_for_preview {
            self.preview = Some(PreviewPhoto { photo: photo.clone(), rendered_at: None });
        }
        self.opened = Some(photo);
        Ok(SessionPhoto { id: self.last_id, photo: opened })
    }

    /// The last opened photo as linear Rec.2020 RGB, 3 native-endian u16 per pixel: LibRaw's own
    /// output format, and under half the bytes of f32 RGBA (the IPC transfer dominates the time).
    pub fn preview_pixels(&self) -> Result<Vec<u8>, String> {
        let image = &self.opened.as_ref().ok_or("no photo is open")?.image;
        Ok(image.data.chunks_exact(4).flat_map(|px| px[..3].iter().flat_map(|&v| to_u16(v).to_ne_bytes())).collect())
    }

    /// Develops the preview photo `photo` (a `SessionPhoto::id`) downscaled by the whole factor
    /// `downscale` (1 to 16; the page asks for no more pixels than it shows): RGBA8, sRGB.
    pub fn render(&mut self, photo: u64, settings: &DevelopSettings, downscale: u32) -> Result<Frame, String> {
        let preview = self.preview.as_mut().filter(|p| p.photo.id == photo).ok_or("this photo is not open for the preview")?;
        let downscale = downscale.clamp(1, MAX_DOWNSCALE);
        // Measured on the whole preview, as the page and the export measure, whatever the factor.
        let Photo { image, context, .. } = &mut preview.photo;
        let measured = context.auto;
        context.auto.measure_for(settings, image);
        if preview.rendered_at != Some(downscale) || context.auto != measured {
            let source = if downscale == 1 { LinearImage::clone(image) } else { box_downscale(image, downscale) };
            let context = RenderContext { src_width: source.width, src_height: source.height, ..context.clone() };
            self.renderer.set_source(source, context);
            preview.rendered_at = Some(downscale);
        }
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
fn downscale_to(image: LinearImage, max_side: u32) -> LinearImage {
    let factor = image.width.max(image.height).div_ceil(max_side).max(1);
    if factor == 1 { image } else { box_downscale(&image, factor) }
}

/// Averages blocks of `factor` × `factor` pixels; edge blocks average the pixels that exist.
fn box_downscale(image: &LinearImage, factor: u32) -> LinearImage {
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

    /// A PNG of `width` × `height` sRGB pixels.
    fn png_of(width: u32, height: u32, pixels: &[[u8; 3]]) -> Vec<u8> {
        let mut out = std::io::Cursor::new(Vec::new());
        image::write_buffer_with_format(&mut out, pixels.as_flattened(), width, height, image::ColorType::Rgb8, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    /// A 4 × 2 PNG: left half black, right half white.
    fn png() -> Vec<u8> {
        let pixels: Vec<[u8; 3]> = (0..8).map(|i| if i % 4 < 2 { [0; 3] } else { [255; 3] }).collect();
        png_of(4, 2, &pixels)
    }

    #[test]
    fn opens_an_image_and_renders_it() {
        let mut session = Session::default();
        let opened = session.open(&png(), PhotoKind::Image, None, true).unwrap();
        let photo = &opened.photo;
        assert_eq!((photo.width, photo.height, photo.preview_width, photo.preview_height), (4, 2, 4, 2));

        let pixels = session.preview_pixels().unwrap();
        let samples: Vec<u16> = pixels.chunks_exact(2).map(|b| u16::from_ne_bytes([b[0], b[1]])).collect();
        assert_eq!(samples.len(), 4 * 2 * 3);
        assert_eq!(&samples[0..3], &[0, 0, 0]);
        assert_eq!(&samples[6..9], &[65535, 65535, 65535], "white stays white in linear Rec.2020");

        let frame = session.render(opened.id, &DevelopSettings::default(), 1).unwrap();
        assert_eq!((frame.width, frame.height, frame.rgba.len()), (4, 2, 32));
        assert!(frame.rgba[0] < 10 && frame.rgba[8] > 245, "{:?}", &frame.rgba[..12]);
    }

    #[test]
    fn renders_the_preview_downscaled_by_whole_factors() {
        let mut session = Session::default();
        let id = session.open(&png_of(8, 4, &[[128; 3]; 32]), PhotoKind::Image, None, true).unwrap().id;
        let size = |session: &mut Session, downscale| {
            let frame = session.render(id, &DevelopSettings::default(), downscale).unwrap();
            (frame.width, frame.height)
        };
        assert_eq!(size(&mut session, 2), (4, 2));
        assert_eq!(size(&mut session, 1), (8, 4));
        assert_eq!(size(&mut session, 3), (3, 2), "edge blocks hold the pixels that are left");
        assert_eq!(size(&mut session, 0), (8, 4), "at least 1");
        assert_eq!(size(&mut session, 99), (1, 1), "at most 16");
    }

    #[test]
    fn the_preview_photo_stays_while_other_photos_are_decoded() {
        let mut session = Session::default();
        let preview = session.open(&png(), PhotoKind::Image, None, true).unwrap().id;
        // The full-resolution detail, or an analysis of another photo, decodes meanwhile.
        let other = session.open(&png_of(2, 2, &[[255, 0, 0]; 4]), PhotoKind::Image, None, false).unwrap().id;
        assert_ne!(preview, other);
        assert_eq!(session.preview_pixels().unwrap().len(), 2 * 2 * 6, "pixels of the last decode");
        assert_eq!(session.render(preview, &DevelopSettings::default(), 1).unwrap().width, 4);
        assert_eq!(session.render(other, &DevelopSettings::default(), 1).unwrap_err(), "this photo is not open for the preview");
    }

    #[test]
    fn auto_white_balance_is_measured_on_the_whole_preview_at_any_size() {
        // A warm pixel next to a clipped white one: Auto white balance skips clipped pixels, so
        // measured on the whole image it neutralises the warm pixel; on the 2× downscaled copy
        // (their average) it would measure a weaker cast.
        let bytes = png_of(2, 1, &[[200, 150, 100], [255, 255, 255]]);
        let mut auto = DevelopSettings::default();
        auto.white_balance.mode = "auto".into();
        let mut session = Session::default();
        let id = session.open(&bytes, PhotoKind::Image, None, true).unwrap().id;
        let frame = session.render(id, &auto, 2).unwrap();

        let decoded = decode(&bytes, PhotoKind::Image, None, Some(&auto)).unwrap();
        let small = box_downscale(&decoded.image, 2);
        let render = |context: RenderContext| {
            let mut cpu = PreviewRenderer::cpu_only();
            cpu.set_source(small.clone(), RenderContext { src_width: 1, src_height: 1, ..context });
            cpu.render(&auto).unwrap().rgba
        };
        let expected = render(decoded.context.clone());
        let measured_small = render(RenderContext { auto: AutoAnalysis::default(), ..decoded.context });
        let diff = |a: &[u8], b: &[u8]| a.iter().zip(b).map(|(x, y)| x.abs_diff(*y)).max().unwrap();
        assert!(diff(&frame.rgba, &expected) <= 1, "{:?} vs {expected:?}", frame.rgba);
        assert!(diff(&expected, &measured_small) > 5, "the test needs a measurable difference: {expected:?} vs {measured_small:?}");
    }

    #[test]
    fn reads_only_settings_it_renders_completely() {
        let settings = serde_json::json!({ "light": { "exposure": 0.5 }, "detail": { "sharpening": { "amount": 40 } } });
        assert_eq!(supported_settings(settings).unwrap().light.exposure, 0.5);
        // Retouching is rendered; a background replacement needs the subject's AI plane.
        let retouched = serde_json::json!({ "retouch": [{ "kind": "heal" }], "background": { "mode": "blur" } });
        assert_eq!(supported_settings(retouched).unwrap_err(), ["background.mode"]);
        let ai = serde_json::json!({ "masks": [{ "components": [{ "type": "ai", "target": "sky" }], "adjust": { "exposure": 1 } }] });
        assert_eq!(supported_settings(ai).unwrap_err(), ["masks.0.components.0"]);
        let unreadable = supported_settings(serde_json::json!({ "light": { "exposure": "bright" } })).unwrap_err();
        assert!(unreadable[0].starts_with("settings: invalid type"), "{unreadable:?}");
    }

    #[test]
    fn downscales_by_whole_factors_like_the_web_app() {
        let image = |w: u32, h: u32| LinearImage { width: w, height: h, data: (0..w * h).flat_map(|i| [i as f32, 0.0, 0.0, 1.0]).collect() };
        let same = downscale_to(image(5, 3), 5);
        assert_eq!((same.width, same.height), (5, 3));
        // 2817 × 1876 at most 2560: factor 2, not an exact 2560 (downscaleImage in convert.ts).
        let half = downscale_to(image(2817, 1876), 2560);
        assert_eq!((half.width, half.height), (1409, 938));
        // Edge blocks average only the pixels that exist: 5 × 1 by 2 → [0, 1], [2, 3], [4].
        let small = downscale_to(image(5, 1), 3);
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
        assert!(session.render(1, &DevelopSettings::default(), 1).is_err());
        assert!(session.open(b"not a photo", PhotoKind::Image, Some(512), true).is_err());
        let error = session.open(b"not a photo", PhotoKind::Raw, Some(512), true).unwrap_err();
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
        let SessionPhoto { id, photo: opened } = session.open(&bytes, PhotoKind::Raw, Some(1024), true).unwrap();
        assert_eq!(opened.make, "Canon");
        // Half size 2817 × 1876, then a factor of 3 (as the web app would).
        assert_eq!((opened.preview_width, opened.preview_height), (939, 626));
        assert_eq!((opened.width, opened.height), (5634, 3752), "full size is reported, not the half-size decode");
        let frame = session.render(id, &DevelopSettings::default(), 1).unwrap();
        assert_eq!(frame.rgba.len() as u32, opened.preview_width * opened.preview_height * 4);
    }
}
