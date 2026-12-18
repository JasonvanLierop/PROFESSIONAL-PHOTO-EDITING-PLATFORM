//! Opens photos as linear working-space (Rec.2020) images for the develop pipeline.
//!
//! RAW files go through LibRaw with the same settings as the web app's decoder
//! (src/modules/raw/rawDecoder.ts): camera white balance, demosaicing (AHD), output in linear
//! Rec.2020, 16 bits, no gamma, no auto-brightening, highlight mode "blend". Other files (JPEG,
//! PNG, TIFF) are decoded by the `image` crate and converted from sRGB.
//!
//! Every input is treated as hostile: sizes are checked against [`Limits`] before decoding
//! allocates for them, and decoder panics are returned as errors (see `limits.rs`).
//!
//! LibRaw is used under its CDDL-1.0 / LGPL-2.1 licence; see docs/LICENSES.md.

mod limits;

use std::ffi::CStr;
use std::fs::File;
use std::io::{Cursor, Read};
use std::mem::MaybeUninit;
use std::path::Path;
use std::sync::LazyLock;
use std::time::Instant;

use image::{DynamicImage, ImageDecoder, ImageError, ImageReader};
use libraw_sys as lr;
use pe_develop::color::{apply_mat3, conversion_matrix, decode, ColorSpace};
use pe_develop::LinearImage;

pub use limits::Limits;
use limits::{catch_panic, rgba_buffer};

#[derive(Debug)]
pub enum OpenError {
    Io(std::io::Error),
    /// The file, or the image its header describes, exceeds the [`Limits`].
    TooLarge(String),
    /// The header claims far more image than the file holds: cut off or crafted.
    Damaged(String),
    LibRaw { step: &'static str, code: i32, message: String },
    Image(String),
    /// A decoder panicked on this input (a bug in the decoder, caught).
    Panic(String),
}

impl std::fmt::Display for OpenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            OpenError::Io(e) => write!(f, "cannot read the file: {e}"),
            OpenError::TooLarge(e) => write!(f, "the photo is too large: {e}"),
            OpenError::Damaged(e) => write!(f, "the file is damaged or incomplete: {e}"),
            OpenError::LibRaw { step, code, message } => write!(f, "LibRaw {step} failed ({code}): {message}"),
            OpenError::Image(e) => write!(f, "cannot decode the image: {e}"),
            OpenError::Panic(e) => write!(f, "the decoder failed unexpectedly: {e}"),
        }
    }
}

impl std::error::Error for OpenError {}

/// Camera data of a photo, as far as the decoder knows it.
#[derive(Clone, Debug, Default)]
pub struct PhotoInfo {
    pub make: String,
    pub model: String,
    pub iso: f32,
    pub shutter: f32,
    pub aperture: f32,
    pub focal_length: f32,
}

#[derive(Clone, Debug)]
pub struct OpenedPhoto {
    pub image: LinearImage,
    pub is_raw: bool,
    pub info: PhotoInfo,
    /// Time spent decoding, in milliseconds.
    pub decode_ms: f64,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct OpenOptions {
    /// RAW only: 2×2 binning instead of demosaicing (much faster, half the size).
    pub half_size: bool,
    pub limits: Limits,
}

/// RAW extensions LibRaw is asked to decode; anything else goes to the image crate first.
const RAW_EXTENSIONS: [&str; 16] = ["cr2", "cr3", "crw", "nef", "nrw", "arw", "srf", "sr2", "raf", "rw2", "orf", "pef", "dng", "srw", "3fr", "iiq"];

pub fn is_raw_path(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| RAW_EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()))
}

/// Opens a photo file.
pub fn open_file(path: &Path, options: OpenOptions) -> Result<OpenedPhoto, OpenError> {
    let bytes = read_file(path, &options.limits)?;
    if is_raw_path(path) {
        decode_raw(&bytes, options)
    } else {
        decode_image(&bytes, options)
    }
}

/// Reads a whole file, refusing files above `limits.max_file_bytes` before reading them.
fn read_file(path: &Path, limits: &Limits) -> Result<Vec<u8>, OpenError> {
    let file = File::open(path).map_err(OpenError::Io)?;
    let size = file.metadata().map_err(OpenError::Io)?.len();
    limits.check_file_size(size)?;
    let mut bytes = Vec::with_capacity(size as usize);
    // The file may have grown since: read at most one byte more than allowed.
    file.take(limits.max_file_bytes.saturating_add(1)).read_to_end(&mut bytes).map_err(OpenError::Io)?;
    limits.check_file_size(bytes.len() as u64)?;
    Ok(bytes)
}

/// LibRaw's version string, e.g. "0.23.0-Snapshot202611".
pub fn libraw_version() -> String {
    unsafe { CStr::from_ptr(lr::libraw_version()) }.to_string_lossy().into_owned()
}

fn c_string(chars: &[std::os::raw::c_char]) -> String {
    let bytes: Vec<u8> = chars.iter().take_while(|&&c| c != 0).map(|&c| c as u8).collect();
    String::from_utf8_lossy(&bytes).trim().to_string()
}

fn libraw_error(step: &'static str, code: i32) -> OpenError {
    let message = unsafe { CStr::from_ptr(lr::libraw_strerror(code)) }.to_string_lossy().into_owned();
    OpenError::LibRaw { step, code, message }
}

/// Closes the LibRaw handle however decoding ends.
struct Handle(*mut lr::libraw_data_t);

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe { lr::libraw_close(self.0) };
    }
}

/// Decodes RAW data to a linear Rec.2020 image.
pub fn decode_raw(bytes: &[u8], options: OpenOptions) -> Result<OpenedPhoto, OpenError> {
    options.limits.check_file_size(bytes.len() as u64)?;
    catch_panic(|| decode_raw_unguarded(bytes, options))
}

fn decode_raw_unguarded(bytes: &[u8], options: OpenOptions) -> Result<OpenedPhoto, OpenError> {
    let start = Instant::now();
    let limits = options.limits;
    let raw = unsafe { lr::libraw_init(0) };
    if raw.is_null() {
        return Err(OpenError::LibRaw { step: "init", code: -1, message: "out of memory".into() });
    }
    let handle = Handle(raw);
    unsafe {
        let p = handle.0;
        lr::pe_libraw_set_max_raw_memory_mb(p, limits.raw_memory_mb());
        let code = lr::pe_libraw_open_buffer(p, bytes.as_ptr().cast(), bytes.len());
        if code != 0 {
            return Err(libraw_error("open", code));
        }
        // Opening only parsed the header: check what it claims before unpacking allocates for it.
        let mut sizes = lr::pe_libraw_sizes::default();
        lr::pe_libraw_get_sizes(p, &mut sizes);
        limits.check_sensor(sizes.raw_width, sizes.raw_height, bytes.len())?;
        limits.check_size("the image", sizes.width, sizes.height)?;
        // Same settings as rawDecoder.ts.
        lr::pe_libraw_set_half_size(p, options.half_size as i32);
        lr::pe_libraw_set_use_camera_wb(p, 1);
        lr::libraw_set_output_color(p, lr::OUTPUT_COLOR_REC2020);
        lr::libraw_set_output_bps(p, 16);
        lr::libraw_set_gamma(p, 0, 1.0);
        lr::libraw_set_gamma(p, 1, 1.0);
        lr::libraw_set_no_auto_bright(p, 1);
        lr::libraw_set_highlight(p, lr::HIGHLIGHT_BLEND);
        lr::libraw_set_demosaic(p, lr::DEMOSAIC_AHD);
        let code = lr::pe_libraw_unpack(p);
        if code != 0 {
            return Err(libraw_error("unpack", code));
        }
        let code = lr::pe_libraw_dcraw_process(p);
        if code != 0 {
            return Err(libraw_error("process", code));
        }
        // Rotation and pixel-aspect stretching may still enlarge the output.
        let (mut out_width, mut out_height) = (0, 0);
        lr::pe_libraw_get_output_size(p, &mut out_width, &mut out_height);
        limits.check_size("the developed image", out_width, out_height)?;
        let mut err = 0;
        let mem = lr::pe_libraw_dcraw_make_mem_image(p, &mut err);
        if mem.is_null() {
            return Err(libraw_error("make_mem_image", err));
        }
        let result = read_mem_image(mem);
        lr::libraw_dcraw_clear_mem(mem);
        let (w, h, data) = result?;
        let mut meta = MaybeUninit::<lr::pe_libraw_photo_info>::uninit();
        lr::pe_libraw_get_photo_info(p, meta.as_mut_ptr());
        let meta = meta.assume_init();
        let info = PhotoInfo {
            make: c_string(&meta.make),
            model: c_string(&meta.model),
            iso: meta.iso_speed,
            shutter: meta.shutter,
            aperture: meta.aperture,
            focal_length: meta.focal_len,
        };
        Ok(OpenedPhoto {
            image: LinearImage { width: w, height: h, data },
            is_raw: true,
            info,
            decode_ms: start.elapsed().as_secs_f64() * 1e3,
        })
    }
}

/// Converts LibRaw's 16-bit RGB output to linear RGBA f32: width, height, pixels.
///
/// Safety: `mem` comes from `libraw_dcraw_make_mem_image` and is not freed yet.
unsafe fn read_mem_image(mem: *const lr::libraw_processed_image_t) -> Result<(u32, u32, Vec<f32>), OpenError> {
    let m = unsafe { &*mem };
    let (w, h, colors, bits) = (u32::from(m.width), u32::from(m.height), usize::from(m.colors), m.bits);
    let samples = (w as usize).checked_mul(h as usize).and_then(|pixels| pixels.checked_mul(colors));
    if bits != 16 || colors < 3 || samples.is_none_or(|n| n.saturating_mul(2) > m.data_size as usize) {
        return Err(OpenError::LibRaw { step: "make_mem_image", code: -1, message: format!("unexpected output: {w} × {h}, {colors} colours, {bits} bits, {} bytes", m.data_size) });
    }
    // `data` is declared as one byte but holds `data_size` bytes: index it through the raw
    // pointer, not through the reference.
    let samples = unsafe { std::slice::from_raw_parts(std::ptr::addr_of!((*mem).data).cast::<u16>(), w as usize * h as usize * colors) };
    let mut data = rgba_buffer(w, h)?;
    for px in samples.chunks_exact(colors) {
        data.extend_from_slice(&[px[0] as f32 / 65535.0, px[1] as f32 / 65535.0, px[2] as f32 / 65535.0, 1.0]);
    }
    Ok((w, h, data))
}

/// The sRGB curve for every 16-bit value: a lookup is much faster than a pow() per sample.
static SRGB_TO_LINEAR: LazyLock<Vec<f64>> = LazyLock::new(|| (0..=65535u32).map(|v| decode(v as f64 / 65535.0)).collect());

/// Decodes a JPEG/PNG/TIFF file (assumed sRGB) to a linear Rec.2020 image.
pub fn decode_image(bytes: &[u8], options: OpenOptions) -> Result<OpenedPhoto, OpenError> {
    options.limits.check_file_size(bytes.len() as u64)?;
    catch_panic(|| decode_image_unguarded(bytes, &options.limits))
}

fn decode_image_unguarded(bytes: &[u8], limits: &Limits) -> Result<OpenedPhoto, OpenError> {
    let start = Instant::now();
    let rgb = read_image(bytes, limits)?.into_rgb16();
    let (w, h) = rgb.dimensions();
    let m = conversion_matrix(ColorSpace::Srgb, ColorSpace::Rec2020);
    let curve = &*SRGB_TO_LINEAR;
    let mut data = rgba_buffer(w, h)?;
    for px in rgb.pixels() {
        let l = apply_mat3(&m, [curve[px[0] as usize], curve[px[1] as usize], curve[px[2] as usize]]);
        data.extend_from_slice(&[l[0] as f32, l[1] as f32, l[2] as f32, 1.0]);
    }
    Ok(OpenedPhoto {
        image: LinearImage { width: w, height: h, data },
        is_raw: false,
        info: PhotoInfo::default(),
        decode_ms: start.elapsed().as_secs_f64() * 1e3,
    })
}

/// Decodes with the `image` crate, checking the header's size against `limits` first.
fn read_image(bytes: &[u8], limits: &Limits) -> Result<DynamicImage, OpenError> {
    let image_error = |e: ImageError| match e {
        ImageError::Limits(e) => OpenError::TooLarge(e.to_string()),
        e => OpenError::Image(e.to_string()),
    };
    let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format().map_err(OpenError::Io)?;
    reader.limits(limits.for_image_crate());
    let decoder = reader.into_decoder().map_err(image_error)?;
    let (width, height) = decoder.dimensions();
    limits.check_size("the image", width, height)?;
    DynamicImage::from_decoder(decoder).map_err(image_error)
}

/// Downscales (box filter in linear light) so the long side is at most `max_side`.
pub fn downscale(image: &LinearImage, max_side: u32) -> LinearImage {
    let long = image.width.max(image.height);
    if long <= max_side {
        return image.clone();
    }
    let scale = max_side as f64 / long as f64;
    let w = ((image.width as f64 * scale).round() as u32).max(1);
    let h = ((image.height as f64 * scale).round() as u32).max(1);
    let mut data = vec![0f32; (w * h * 4) as usize];
    for y in 0..h {
        let y0 = (y as u64 * image.height as u64 / h as u64) as u32;
        let y1 = (((y + 1) as u64 * image.height as u64).div_ceil(h as u64) as u32).max(y0 + 1);
        for x in 0..w {
            let x0 = (x as u64 * image.width as u64 / w as u64) as u32;
            let x1 = (((x + 1) as u64 * image.width as u64).div_ceil(w as u64) as u32).max(x0 + 1);
            let mut sum = [0f64; 3];
            for sy in y0..y1 {
                for sx in x0..x1 {
                    let i = ((sy * image.width + sx) * 4) as usize;
                    for (total, &v) in sum.iter_mut().zip(&image.data[i..i + 3]) {
                        *total += v as f64;
                    }
                }
            }
            let count = ((y1 - y0) * (x1 - x0)) as f64;
            let o = ((y * w + x) * 4) as usize;
            for (out, total) in data[o..o + 3].iter_mut().zip(sum) {
                *out = (total / count) as f32;
            }
            data[o + 3] = 1.0;
        }
    }
    LinearImage { width: w, height: h, data }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn downscale_keeps_the_average() {
        let img = LinearImage { width: 4, height: 2, data: [0.0, 0.2, 0.4, 1.0].repeat(4).into_iter().chain([1.0, 0.0, 0.0, 1.0].repeat(4)).collect() };
        let small = downscale(&img, 2);
        assert_eq!((small.width, small.height), (2, 1));
        assert!((small.data[0] - 0.5).abs() < 1e-6 && (small.data[1] - 0.1).abs() < 1e-6);
    }

    #[test]
    fn reports_its_libraw_version() {
        assert!(libraw_version().starts_with("0."));
    }
}
