//! Limits for decoding untrusted files.
//!
//! Any photo a user opens may be hostile, and LibRaw (C++) and the `image` crate run natively,
//! without the browser's WebAssembly sandbox. A file's header can claim any size, so sizes are
//! checked against [`Limits`] before the decoders allocate for them, and a decoder that panics
//! becomes an error instead of taking the app down.

use std::panic::{self, AssertUnwindSafe};

use crate::OpenError;

/// Largest width or height of any image: 16-bit sizes are all JPEG and LibRaw can describe.
const MAX_SIDE: u32 = 65_535;

/// Bytes per pixel of the largest integer raw layout LibRaw unpacks: 4 colour planes of 16 bits.
/// Floating-point DNGs need 4 bytes per sample, so LibRaw refuses linear RGB ones above 2/3 of
/// [`Limits::max_pixels`] (179 MP by default) as too big.
const RAW_BYTES_PER_PIXEL: u64 = 8;
/// RAW only: most sensor pixels per byte of input. LibRaw fills data missing from a truncated or
/// crafted file with zeros and develops the whole image, so without this a few kilobytes could
/// claim (and cost) hundreds of megapixels. Camera codecs spend bits on sensor noise in every
/// pixel: lossless JPEG at least 1 bit per sample, Nikon HE about 3 and Canon C-RAW about 4.7
/// (our 24 MP fixture: 14 MB). 64 pixels per byte (1/8 bit per pixel) is far below any real file.
/// The one known edge case: an almost uniformly black lossy DNG (baseline JPEG of demosaiced
/// data) can come near this bound. That is rarer than cut-off files from interrupted copies,
/// which this check reports as damaged instead of showing a mostly black image.
const MAX_RAW_PIXELS_PER_BYTE: u64 = 64;
/// Bytes per pixel of the largest layout the `image` crate decodes to (RGBA, 16 bits) that
/// [`Limits::max_pixels`] must allow.
const IMAGE_BYTES_PER_PIXEL: u64 = 8;

/// What a decoder may be asked to do. [`Limits::DEFAULT`] accepts every real camera; tests and
/// fuzzing use smaller values.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// Largest input, in bytes.
    pub max_file_bytes: u64,
    /// Largest image, in pixels: for RAW files both the sensor data and the developed image.
    /// Also bounds the decoders' own buffers (`max_pixels` × 8 bytes).
    pub max_pixels: u64,
}

impl Limits {
    /// - Files up to 2 GiB − 1: LibRaw's own limit for RAW files
    ///   (`LIBRAW_MAX_NONDNG_RAW_FILE_SIZE`). The largest real RAW files (150 MP Phase One IQ4,
    ///   pixel-shift composites) are 0.3–1.2 GB.
    /// - Images up to 2^28 = 268 MP: the largest real captures are 151 MP (Phase One IQ4,
    ///   14204 × 10652), 187 MP (Panasonic S1R high-resolution mode, 16736 × 11168) and 241 MP
    ///   (Sony 16-shot pixel shift, 19008 × 12672). At this limit LibRaw may use 2 GiB for raw
    ///   buffers: exactly its default `LIBRAW_MAX_ALLOC_MB_DEFAULT`.
    pub const DEFAULT: Limits = Limits { max_file_bytes: i32::MAX as u64, max_pixels: 1 << 28 };

    pub(crate) fn check_file_size(&self, bytes: u64) -> Result<(), OpenError> {
        if bytes > self.max_file_bytes {
            return Err(OpenError::TooLarge(format!("{bytes} bytes (at most {} allowed)", self.max_file_bytes)));
        }
        Ok(())
    }

    /// Refuses `width` × `height` images above [`Limits::max_pixels`] or [`MAX_SIDE`], and empty
    /// ones; `what` names the image in the error.
    pub(crate) fn check_size(&self, what: &str, width: u32, height: u32) -> Result<(), OpenError> {
        if width == 0 || height == 0 {
            return Err(OpenError::Damaged(format!("{what} is empty ({width} × {height})")));
        }
        let pixels = u64::from(width) * u64::from(height);
        if width > MAX_SIDE || height > MAX_SIDE || pixels > self.max_pixels {
            return Err(OpenError::TooLarge(format!("{what} is {width} × {height} pixels (at most {} MP allowed)", self.max_pixels / 1_000_000)));
        }
        Ok(())
    }

    /// Checks the sensor size a RAW file's header claims against [`Limits::max_pixels`] and
    /// against the file's size (see `MAX_RAW_PIXELS_PER_BYTE`).
    pub(crate) fn check_sensor(&self, width: u32, height: u32, file_bytes: usize) -> Result<(), OpenError> {
        self.check_size("the sensor data", width, height)?;
        let pixels = u64::from(width) * u64::from(height);
        if pixels > (file_bytes as u64).saturating_mul(MAX_RAW_PIXELS_PER_BYTE) {
            return Err(OpenError::Damaged(format!("the header claims {width} × {height} pixels, far more than {file_bytes} bytes can hold")));
        }
        Ok(())
    }

    /// LibRaw's cap on a single raw buffer, in MiB.
    pub(crate) fn raw_memory_mb(&self) -> u32 {
        u32::try_from(self.max_pixels.saturating_mul(RAW_BYTES_PER_PIXEL) >> 20).unwrap_or(u32::MAX).max(1)
    }

    /// The same limits in the `image` crate's terms.
    pub(crate) fn for_image_crate(&self) -> image::Limits {
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(MAX_SIDE);
        limits.max_image_height = Some(MAX_SIDE);
        limits.max_alloc = Some(self.max_pixels.saturating_mul(IMAGE_BYTES_PER_PIXEL));
        limits
    }
}

impl Default for Limits {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// An f32 buffer for `width` × `height` RGBA pixels that reports a failed allocation as an error
/// (a plain `Vec::with_capacity` would abort the process).
pub(crate) fn rgba_buffer(width: u32, height: u32) -> Result<Vec<f32>, OpenError> {
    let len = u64::from(width)
        .checked_mul(u64::from(height))
        .and_then(|pixels| usize::try_from(pixels).ok()?.checked_mul(4))
        .ok_or_else(|| out_of_memory(width, height))?;
    let mut data = Vec::new();
    data.try_reserve_exact(len).map_err(|_| out_of_memory(width, height))?;
    Ok(data)
}

fn out_of_memory(width: u32, height: u32) -> OpenError {
    OpenError::TooLarge(format!("not enough memory for {width} × {height} pixels"))
}

/// Runs a decoder on untrusted input; a panic inside it (a decoder bug) becomes
/// [`OpenError::Panic`]. All state is local to the decoder, so nothing is left half-updated.
/// Builds with `panic = "abort"` still abort.
pub(crate) fn catch_panic<T>(decode: impl FnOnce() -> Result<T, OpenError>) -> Result<T, OpenError> {
    panic::catch_unwind(AssertUnwindSafe(decode)).unwrap_or_else(|payload| {
        let message = payload
            .downcast_ref::<&str>()
            .map(|s| s.to_string())
            .or_else(|| payload.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "unknown panic".into());
        Err(OpenError::Panic(message))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_limits_accept_the_largest_cameras_and_refuse_absurd_sizes() {
        let limits = Limits::DEFAULT;
        for (width, height) in [(14204, 10652), (16736, 11168), (19008, 12672), (65535, 4000)] {
            assert!(limits.check_size("image", width, height).is_ok(), "{width} × {height}");
        }
        for (width, height) in [(65535, 65535), (20000, 20000), (65536, 1)] {
            assert!(matches!(limits.check_size("image", width, height), Err(OpenError::TooLarge(_))), "{width} × {height}");
        }
        assert!(matches!(limits.check_size("image", 0, 100), Err(OpenError::Damaged(_))));
        assert_eq!(limits.raw_memory_mb(), 2048, "LibRaw's own default");
        // A 24 MP sensor needs more than 375 KB; real files of such cameras have 14 MB or more.
        assert!(limits.check_sensor(6000, 4000, 400_000).is_ok());
        assert!(matches!(limits.check_sensor(6000, 4000, 300_000), Err(OpenError::Damaged(_))));
        assert!(limits.check_file_size(1_200_000_000).is_ok());
        assert!(limits.check_file_size(1 << 31).is_err());
    }

    #[test]
    fn buffers_report_failed_allocations() {
        let buffer = rgba_buffer(3, 2).unwrap();
        assert!(buffer.capacity() >= 24 && buffer.is_empty());
        assert!(matches!(rgba_buffer(u32::MAX, u32::MAX), Err(OpenError::TooLarge(_))));
    }

    #[test]
    fn panics_become_errors() {
        let caught = catch_panic::<()>(|| panic!("decoder bug {}", 42));
        assert!(matches!(&caught, Err(OpenError::Panic(m)) if m == "decoder bug 42"), "{caught:?}");
        assert!(matches!(catch_panic::<()>(|| std::panic::panic_any(7)), Err(OpenError::Panic(m)) if m == "unknown panic"));
        assert_eq!(catch_panic(|| Ok(5)).unwrap(), 5);
    }
}
