//! File encoders: JPEG (jpeg-encoder), WebP (image-webp), PNG (png) and TIFF (tiff), each with
//! the ICC profile, EXIF and XMP embedded the way the web app's `containers.ts` does.

use std::io::Cursor;

use jpeg_encoder::{ChromaSubsamplingMethod, SamplingFactor};
use tiff::encoder::{colortype, Compression, DeflateLevel, TiffEncoder};

use crate::metadata::{exif_block, tiff_error, write_sub_ifds, write_tags, Exif, Value};
use crate::output::Samples;
use crate::settings::ExportFormat;
use crate::ExportError;

/// Metadata embedded in a file.
pub(crate) struct Embedded<'a> {
    pub icc: &'a [u8],
    pub exif: Option<Exif>,
    pub xmp: Option<String>,
}

const XMP_JPEG_HEADER: &[u8] = b"http://ns.adobe.com/xap/1.0/\0";

fn encode_error(format: &str, e: impl std::fmt::Display) -> ExportError {
    ExportError::Encode(format!("{format}: {e}"))
}

pub(crate) fn encode(samples: &Samples, width: u32, height: u32, format: ExportFormat, quality: u8, meta: &Embedded) -> Result<Vec<u8>, ExportError> {
    match (format, samples) {
        (ExportFormat::Jpeg, Samples::U8(s)) => jpeg(s, width, height, quality, meta),
        (ExportFormat::Webp, Samples::U8(s)) => webp(s, width, height, quality, meta),
        (ExportFormat::Png, _) => png(samples, width, height, meta),
        (ExportFormat::Tiff, _) => tiff(samples, width, height, meta),
        (_, Samples::U16(_)) => Err(ExportError::InvalidInput(format!("{format:?} is always 8-bit"))),
    }
}

/// JPEG as the browser encodes it for the web app (`canvas.convertToBlob`), so the same quality
/// gives the same file size and look. Chromium (Blink `ImageEncoder` → Skia `SkJpegEncoder` →
/// libjpeg-turbo) uses libjpeg's quality scaling of the Annex K tables (as jpeg-encoder does),
/// optimised Huffman tables, baseline coding, and 4:2:0 chroma averaged like libjpeg's
/// `h2v2_downsample`, except at quality 100, which keeps full-resolution chroma (4:4:4).
fn jpeg(samples: &[u8], width: u32, height: u32, quality: u8, meta: &Embedded) -> Result<Vec<u8>, ExportError> {
    let err = |e: jpeg_encoder::EncodingError| encode_error("JPEG", e);
    let too_large = |_| encode_error("JPEG", "at most 65535 pixels per side");
    let (w, h) = (u16::try_from(width).map_err(too_large)?, u16::try_from(height).map_err(too_large)?);
    let mut out = Vec::new();
    let mut encoder = jpeg_encoder::Encoder::new(&mut out, quality);
    encoder.set_sampling_factor(if quality == 100 { SamplingFactor::R_4_4_4 } else { SamplingFactor::R_4_2_0 });
    encoder.set_chroma_subsampling_method(ChromaSubsamplingMethod::Average);
    encoder.set_optimized_huffman_tables(true);
    if let Some(exif) = &meta.exif {
        encoder.add_exif_metadata(&exif_block(exif)?).map_err(err)?;
    }
    if let Some(xmp) = &meta.xmp {
        encoder.add_app_segment(1, [XMP_JPEG_HEADER, xmp.as_bytes()].concat()).map_err(err)?;
    }
    encoder.add_icc_profile(meta.icc).map_err(err)?;
    encoder.encode(samples, w, h, jpeg_encoder::ColorType::Rgb).map_err(err)?;
    Ok(out)
}

fn webp(samples: &[u8], width: u32, height: u32, quality: u8, meta: &Embedded) -> Result<Vec<u8>, ExportError> {
    let mut out = Vec::new();
    let mut encoder = image_webp::WebPEncoder::new(&mut out);
    let mut params = image_webp::EncoderParams::default();
    params.use_lossy = true;
    params.lossy_quality = quality;
    encoder.set_params(params);
    encoder.set_icc_profile(meta.icc.to_vec());
    if let Some(exif) = &meta.exif {
        encoder.set_exif_metadata(exif_block(exif)?);
    }
    if let Some(xmp) = &meta.xmp {
        encoder.set_xmp_metadata(xmp.as_bytes().to_vec());
    }
    encoder.encode(samples, width, height, image_webp::ColorType::Rgb8).map_err(|e| encode_error("WebP", e))?;
    Ok(out)
}

fn png(samples: &Samples, width: u32, height: u32, meta: &Embedded) -> Result<Vec<u8>, ExportError> {
    let err = |e: png::EncodingError| encode_error("PNG", e);
    let mut info = png::Info::with_size(width, height);
    info.color_type = png::ColorType::Rgb;
    info.icc_profile = Some(meta.icc.into());
    if let Some(exif) = &meta.exif {
        info.exif_metadata = Some(exif_block(exif)?.into());
    }
    let bytes = match samples {
        Samples::U8(s) => {
            info.bit_depth = png::BitDepth::Eight;
            s.clone()
        }
        Samples::U16(s) => {
            info.bit_depth = png::BitDepth::Sixteen;
            s.iter().flat_map(|v| v.to_be_bytes()).collect()
        }
    };
    let mut out = Vec::new();
    let mut encoder = png::Encoder::with_info(&mut out, info).map_err(err)?;
    // fdeflate's fast mode: on a 24 MP photo ~30× faster than the default level, 3% larger.
    encoder.set_compression(png::Compression::Fast);
    if let Some(xmp) = &meta.xmp {
        encoder.add_itxt_chunk("XML:com.adobe.xmp".into(), xmp.clone()).map_err(err)?;
    }
    let mut writer = encoder.write_header().map_err(err)?;
    writer.write_image_data(&bytes).map_err(err)?;
    writer.finish().map_err(err)?;
    Ok(out)
}

/// Deflate-compressed TIFF at 300 dpi; the EXIF IFD0 tags live in the image's own IFD0.
/// Fast Deflate with the horizontal predictor: on a 24 MP photo ~6× faster than the default
/// level without predictor, and smaller at 16 bits.
fn tiff(samples: &Samples, width: u32, height: u32, meta: &Embedded) -> Result<Vec<u8>, ExportError> {
    let mut out = Cursor::new(Vec::new());
    let mut encoder = TiffEncoder::new(&mut out).map_err(tiff_error)?.with_compression(Compression::Deflate(DeflateLevel::Fast)).with_predictor(tiff::tags::Predictor::Horizontal);
    let mut tags = match &meta.exif {
        Some(exif) => [exif.ifd0.clone(), write_sub_ifds(&mut encoder, exif)?].concat(),
        None => Vec::new(),
    };
    if let Some(xmp) = &meta.xmp {
        tags.push((700, Value::Byte(xmp.as_bytes().to_vec())));
    }
    // The spec types the ICC tag UNDEFINED, but the Rust tiff/image decoders only read BYTE
    // (as the image crate writes it); libtiff reads either.
    tags.push((34675, Value::Byte(meta.icc.to_vec())));
    macro_rules! write_image {
        ($color:ty, $data:expr) => {{
            let mut image = encoder.new_image::<$color>(width, height).map_err(tiff_error)?;
            image.resolution(tiff::tags::ResolutionUnit::Inch, tiff::encoder::Rational { n: 300, d: 1 });
            write_tags(image.encoder(), &tags)?;
            image.write_data($data).map_err(tiff_error)?;
        }};
    }
    match samples {
        Samples::U8(s) => write_image!(colortype::RGB8, s),
        Samples::U16(s) => write_image!(colortype::RGB16, s),
    }
    Ok(out.into_inner())
}
