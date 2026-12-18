//! Export sizing. Port of `src/modules/export/resize.ts`: the target size, and a separable
//! Lanczos-3 resample in linear light (antialiased when shrinking), done by fast_image_resize.
//!
//! fast_image_resize drops filter taps outside the image and renormalises; the web app clamps
//! them to the edge pixel instead. Resampling a copy with replicated borders, cropped back to
//! the image, gives the clamped result (see the golden test).

use fast_image_resize::images::{Image, ImageRef};
use fast_image_resize::{FilterType, PixelType, ResizeAlg, ResizeOptions as FirOptions, Resizer};

use crate::settings::{ResizeMode, ResizeOptions};
use crate::{ExportError, RgbF32};

/// Lanczos-3 support radius at scale 1.
const LANCZOS_SUPPORT: f64 = 3.0;

/// Target size for an image of `width` × `height`, keeping the aspect ratio.
pub fn target_size(width: u32, height: u32, o: &ResizeOptions) -> (u32, u32) {
    if o.mode == ResizeMode::None || o.value.is_nan() || o.value <= 0.0 {
        return (width, height);
    }
    let (w, h) = (width as f64, height as f64);
    let mut scale = match o.mode {
        ResizeMode::None => 1.0,
        ResizeMode::LongEdge => o.value / w.max(h),
        ResizeMode::ShortEdge => o.value / w.min(h),
        ResizeMode::Width => o.value / w,
        ResizeMode::Height => o.value / h,
        ResizeMode::Megapixels => (o.value * 1e6 / (w * h)).sqrt(),
    };
    if o.dont_enlarge {
        scale = scale.min(1.0);
    }
    // `as` saturates: absurd sizes become u32::MAX and are refused by the size checks.
    let side = |v: f64| ((v * scale).round() as u32).max(1);
    (side(w), side(h))
}

/// Replicated border needed on each side so that no filter tap falls outside the copy.
fn border(src: u32, dst: u32) -> u32 {
    if src == dst {
        return 0;
    }
    let radius = LANCZOS_SUPPORT * (src as f64 / dst as f64).max(1.0);
    radius.ceil() as u32 + 1
}

/// Copy of `img` with its edge pixels repeated `bx` columns and `by` rows outwards.
fn with_border(img: &RgbF32, bx: u32, by: u32) -> RgbF32 {
    let (w, h) = (img.width as usize, img.height as usize);
    let (pw, ph) = (w + 2 * bx as usize, h + 2 * by as usize);
    let mut data = Vec::with_capacity(pw * ph * 3);
    for py in 0..ph {
        let row = &img.data[(py.saturating_sub(by as usize).min(h - 1)) * w * 3..][..w * 3];
        for _ in 0..bx {
            data.extend_from_slice(&row[..3]);
        }
        data.extend_from_slice(row);
        for _ in 0..bx {
            data.extend_from_slice(&row[(w - 1) * 3..]);
        }
    }
    RgbF32 { width: pw as u32, height: ph as u32, data }
}

/// Resamples a linear-light RGB image to `width` × `height` (Lanczos-3, edge-clamped).
/// Lanczos rings slightly below zero at hard edges; those values are clipped to 0.
pub fn resample(img: &RgbF32, width: u32, height: u32) -> Result<RgbF32, ExportError> {
    if (width, height) == (img.width, img.height) {
        return Ok(img.clone());
    }
    let (bx, by) = (border(img.width, width), border(img.height, height));
    let padded = with_border(img, bx, by);
    let src = ImageRef::new(padded.width, padded.height, bytemuck::cast_slice(&padded.data), PixelType::F32x3).map_err(|e| ExportError::Resize(e.to_string()))?;
    let mut dst = Image::new(width, height, PixelType::F32x3);
    let options = FirOptions::new()
        .resize_alg(ResizeAlg::Convolution(FilterType::Lanczos3))
        .crop(bx as f64, by as f64, img.width as f64, img.height as f64);
    Resizer::new().resize(&src, &mut dst, &options).map_err(|e| ExportError::Resize(e.to_string()))?;
    let data = dst.buffer().chunks_exact(4).map(|b| f32::from_ne_bytes([b[0], b[1], b[2], b[3]]).max(0.0)).collect();
    Ok(RgbF32 { width, height, data })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn border_copy_repeats_the_edges() {
        let img = RgbF32 { width: 2, height: 1, data: vec![1.0, 2.0, 3.0, 4.0, 5.0, 6.0] };
        let p = with_border(&img, 1, 1);
        assert_eq!((p.width, p.height), (4, 3));
        let row = [1.0, 2.0, 3.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 4.0, 5.0, 6.0];
        assert_eq!(p.data, [row, row, row].concat());
    }

    #[test]
    fn flat_images_stay_flat() {
        let img = RgbF32 { width: 9, height: 7, data: [0.25f32, 0.5, 0.75].repeat(63) };
        for (w, h) in [(3, 2), (20, 15), (1, 1)] {
            let out = resample(&img, w, h).unwrap();
            for p in out.data.chunks_exact(3) {
                assert!((p[0] - 0.25).abs() < 1e-6 && (p[1] - 0.5).abs() < 1e-6 && (p[2] - 0.75).abs() < 1e-6, "{p:?}");
            }
        }
    }
}
