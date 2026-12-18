//! WebP through libwebp, the encoder the browsers use for the web app's WebP export.

use std::ffi::c_int;

use libwebp_sys as libwebp;

use super::{encode_error, Embedded};
use crate::metadata::exif_block;
use crate::ExportError;

/// Encodes as Chromium and WebKit (Skia's `SkWebpEncoder`) do for `canvas.convertToBlob`, so the
/// same quality gives the same file: libwebp's default preset at that quality with method 3, or
/// at quality 100 lossless (effort 75, method 0). The ICC profile, EXIF and XMP go into an
/// extended (VP8X) container.
pub(super) fn encode(samples: &[u8], width: u32, height: u32, quality: u8, meta: &Embedded) -> Result<Vec<u8>, ExportError> {
    let simple = libwebp_encode(samples, width, height, quality)?;
    with_metadata(&simple, width, height, meta)
}

fn libwebp_encode(samples: &[u8], width: u32, height: u32, quality: u8) -> Result<Vec<u8>, ExportError> {
    let err = |e: &str| encode_error("WebP", e);
    if width.max(height) > libwebp::WEBP_MAX_DIMENSION {
        return Err(err("at most 16383 pixels per side"));
    }
    if samples.len() as u64 != width as u64 * height as u64 * 3 {
        return Err(ExportError::InvalidInput(format!("{} samples for a {width} × {height} RGB image", samples.len())));
    }
    // Lossless casts: both sides are at most WEBP_MAX_DIMENSION.
    let (w, h) = (width as c_int, height as c_int);

    let lossless = quality == 100;
    let effort_or_quality = if lossless { 75.0 } else { f32::from(quality) };
    let mut config = libwebp::WebPConfig::new_with_preset(libwebp::WebPPreset::WEBP_PRESET_DEFAULT, effort_or_quality).map_err(|()| err("libwebp version mismatch"))?;
    config.lossless = c_int::from(lossless);
    config.method = if lossless { 0 } else { 3 };

    let mut out: Vec<u8> = Vec::new();
    let mut picture = Picture::new()?;
    // Lossless works on ARGB, lossy on YUV 4:2:0 (converted while importing, as Skia does).
    picture.0.use_argb = c_int::from(lossless);
    picture.0.width = w;
    picture.0.height = h;
    picture.0.writer = Some(append_to_vec);
    picture.0.custom_ptr = (&raw mut out).cast();
    // SAFETY: `samples` holds `h` rows of `w` RGB triples (checked above), so the import reads
    // within it; `custom_ptr` points to `out`, which outlives the encode and is not otherwise
    // used until it returns.
    let encoded = unsafe { libwebp::WebPPictureImportRGB(&mut picture.0, samples.as_ptr(), w * 3) != 0 && libwebp::WebPEncode(&config, &mut picture.0) != 0 };
    if !encoded {
        return Err(err(&format!("{:?}", picture.0.error_code)));
    }
    Ok(out)
}

/// libwebp's output callback: appends the bytes to the `Vec<u8>` behind the picture's
/// `custom_ptr`.
unsafe extern "C" fn append_to_vec(data: *const u8, size: usize, picture: *const libwebp::WebPPicture) -> c_int {
    if size > 0 {
        // SAFETY: libwebp passes `size` readable bytes at `data` and the picture that
        // `libwebp_encode` set up, whose `custom_ptr` is its output vector.
        unsafe {
            let out = &mut *(*picture).custom_ptr.cast::<Vec<u8>>();
            out.extend_from_slice(std::slice::from_raw_parts(data, size));
        }
    }
    1
}

/// A libwebp picture, freed when dropped.
struct Picture(libwebp::WebPPicture);

impl Picture {
    fn new() -> Result<Picture, ExportError> {
        libwebp::WebPPicture::new().map(Picture).map_err(|()| encode_error("WebP", "libwebp version mismatch"))
    }
}

impl Drop for Picture {
    fn drop(&mut self) {
        // SAFETY: the picture was initialised by libwebp; freeing it is valid whether or not
        // pixels were imported, and happens once.
        unsafe { libwebp::WebPPictureFree(&mut self.0) }
    }
}

/// Rewrites libwebp's simple file (one opaque VP8 or VP8L chunk) as an extended file with the
/// ICC profile, EXIF and XMP, in the chunk order the container spec requires; the web app's
/// `withWebpMetadata` writes the same layout.
fn with_metadata(simple: &[u8], width: u32, height: u32, meta: &Embedded) -> Result<Vec<u8>, ExportError> {
    let image = match simple {
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', image @ ..] if image.starts_with(b"VP8 ") || image.starts_with(b"VP8L") => image,
        _ => return Err(encode_error("WebP", "unexpected libwebp output")),
    };
    let exif = meta.exif.as_ref().map(exif_block).transpose()?;
    let mut vp8x = [0u8; 10];
    vp8x[0] = 0x20 | if exif.is_some() { 0x08 } else { 0 } | if meta.xmp.is_some() { 0x04 } else { 0 };
    vp8x[4..7].copy_from_slice(&(width - 1).to_le_bytes()[..3]);
    vp8x[7..].copy_from_slice(&(height - 1).to_le_bytes()[..3]);

    let mut out = b"RIFF\0\0\0\0WEBP".to_vec();
    push_chunk(&mut out, b"VP8X", &vp8x)?;
    push_chunk(&mut out, b"ICCP", meta.icc)?;
    out.extend_from_slice(image);
    if let Some(exif) = &exif {
        push_chunk(&mut out, b"EXIF", exif)?;
    }
    if let Some(xmp) = &meta.xmp {
        push_chunk(&mut out, b"XMP ", xmp.as_bytes())?;
    }
    let riff_size = riff_size(out.len() - 8)?;
    out[4..8].copy_from_slice(&riff_size.to_le_bytes());
    Ok(out)
}

fn push_chunk(out: &mut Vec<u8>, fourcc: &[u8; 4], data: &[u8]) -> Result<(), ExportError> {
    out.extend_from_slice(fourcc);
    out.extend_from_slice(&riff_size(data.len())?.to_le_bytes());
    out.extend_from_slice(data);
    if data.len() % 2 == 1 {
        out.push(0);
    }
    Ok(())
}

fn riff_size(len: usize) -> Result<u32, ExportError> {
    u32::try_from(len).map_err(|_| encode_error("WebP", "file larger than 4 GB"))
}
