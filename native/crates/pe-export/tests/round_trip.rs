//! Encoders: decode what was exported and check size, bit depth, pixels, the embedded ICC
//! profile, EXIF and XMP (not byte equality: encoder output may change between versions).

use std::io::Cursor;

use image::{ImageDecoder, ImageReader};
use pe_export::icc::icc_profile;
use pe_export::metadata::{Gps, PhotoMetadata};
use pe_export::{export_size, ExportError, ExportFormat, ExportSettings, MetadataMode, OutputSpace, ResizeMode, ResizeOptions, RgbF32};

const FORMATS: [ExportFormat; 4] = [ExportFormat::Jpeg, ExportFormat::Webp, ExportFormat::Png, ExportFormat::Tiff];

/// A smooth encoded working-space test image (ramps, so lossy codecs stay close).
fn rendered(width: u32, height: u32) -> RgbF32 {
    let mut data = Vec::with_capacity((width * height * 3) as usize);
    for y in 0..height {
        for x in 0..width {
            data.extend([x as f32 / width as f32, y as f32 / height as f32, 0.4]);
        }
    }
    RgbF32 { width, height, data }
}

fn metadata() -> PhotoMetadata {
    PhotoMetadata {
        make: Some("Canon".into()),
        model: Some("EOS R5".into()),
        lens: Some("RF 24-70mm F2.8".into()),
        artist: Some("Ann Example".into()),
        copyright: Some("© 2026 Ann Example".into()),
        capture_date: Some(1_709_214_307_000.0),
        shutter: Some(1.0 / 250.0),
        aperture: Some(5.6),
        iso: Some(400.0),
        focal_length: Some(35.0),
        gps: Some(Gps { latitude: 52.37, longitude: -4.89 }),
        title: Some("Canal".into()),
        caption: None,
        keywords: vec!["city".into(), "water".into()],
    }
}

/// Exports a render the way the app does: at the size the settings give for it.
fn export_image(image: RgbF32, s: &ExportSettings, m: &PhotoMetadata) -> Result<pe_export::ExportedImage, ExportError> {
    let size = export_size(image.width, image.height, s)?;
    pe_export::export_image(image, size, s, m)
}

fn settings(format: ExportFormat) -> ExportSettings {
    ExportSettings { format, ..ExportSettings::default() }
}

fn decoder(bytes: &[u8]) -> Box<dyn ImageDecoder + '_> {
    // Through ImageReader (which applies decoding limits) image 0.25.10 does not return the
    // ICC profile of a TIFF, although its own TIFF decoder reads it.
    if bytes.starts_with(b"II*\0") || bytes.starts_with(b"MM\0*") {
        return Box::new(image::codecs::tiff::TiffDecoder::new(Cursor::new(bytes)).unwrap());
    }
    let reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format().unwrap();
    Box::new(reader.into_decoder().unwrap())
}

fn exif_fields(bytes: &[u8]) -> exif::Exif {
    exif::Reader::new().read_from_container(&mut Cursor::new(bytes)).expect("EXIF is readable")
}

fn ascii(e: &exif::Exif, tag: exif::Tag) -> String {
    match &e.get_field(tag, exif::In::PRIMARY).unwrap_or_else(|| panic!("{tag} missing")).value {
        exif::Value::Ascii(v) => String::from_utf8_lossy(&v[0]).into_owned(),
        v => panic!("{tag}: {v:?}"),
    }
}

/// XMP is found as text in every container (iTXt uncompressed, APP1, chunk, tag 700).
fn contains(haystack: &[u8], needle: &str) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle.as_bytes())
}

#[test]
fn every_format_round_trips_size_profile_and_metadata() {
    for format in FORMATS {
        for space in [OutputSpace::Srgb, OutputSpace::DisplayP3, OutputSpace::AdobeRgb] {
            let s = ExportSettings { color_space: space, ..settings(format) };
            let out = export_image(rendered(64, 40), &s, &metadata()).unwrap();
            let mut d = decoder(&out.bytes);
            assert_eq!(d.dimensions(), (64, 40), "{format:?}");
            assert_eq!(d.color_type(), image::ColorType::Rgb8, "{format:?}");
            assert_eq!(d.icc_profile().unwrap().as_deref(), Some(icc_profile(space).unwrap()), "{format:?} {space:?}: ICC profile");

            let e = exif_fields(&out.bytes);
            assert_eq!(ascii(&e, exif::Tag::Make), "Canon", "{format:?}");
            assert_eq!(ascii(&e, exif::Tag::Copyright), "© 2026 Ann Example");
            assert_eq!(ascii(&e, exif::Tag::DateTimeOriginal), "2024:02:29 13:45:07");
            let colour_space = e.get_field(exif::Tag::ColorSpace, exif::In::PRIMARY).unwrap().value.get_uint(0);
            assert_eq!(colour_space, Some(if space == OutputSpace::Srgb { 1 } else { 0xffff }));
            assert_eq!(e.get_field(exif::Tag::PixelXDimension, exif::In::PRIMARY).unwrap().value.get_uint(0), Some(64));
            assert_eq!(e.get_field(exif::Tag::ExposureTime, exif::In::PRIMARY).unwrap().display_value().to_string(), "1/250");
            assert!(e.get_field(exif::Tag::GPSLatitude, exif::In::PRIMARY).is_some(), "{format:?}: GPS");
            assert!(contains(&out.bytes, "<rdf:li>water</rdf:li>"), "{format:?}: XMP");
        }
    }
}

#[test]
fn lossless_formats_keep_the_samples_and_16_bits() {
    let image = rendered(31, 17);
    for format in [ExportFormat::Png, ExportFormat::Tiff] {
        let eight = export_image(image.clone(), &settings(format), &PhotoMetadata::default()).unwrap();
        let sixteen = export_image(image.clone(), &ExportSettings { bit_depth: 16, ..settings(format) }, &PhotoMetadata::default()).unwrap();
        let d8 = image::load_from_memory(&eight.bytes).unwrap();
        let d16 = image::load_from_memory(&sixteen.bytes).unwrap();
        assert_eq!(d8.color(), image::ColorType::Rgb8, "{format:?}");
        assert_eq!(d16.color(), image::ColorType::Rgb16, "{format:?}");
        // The 16-bit file holds the same picture with more precision.
        let (a, b) = (d8.to_rgb8(), d16.to_rgb16());
        for (p8, p16) in a.pixels().zip(b.pixels()) {
            for c in 0..3 {
                assert!((p8[c] as f64 - p16[c] as f64 / 257.0).abs() <= 0.5 + 1e-9, "{format:?}");
            }
        }
    }
}

#[test]
fn lossy_formats_stay_close_and_quality_matters() {
    let image = rendered(96, 64);
    let reference = image::load_from_memory(&export_image(image.clone(), &settings(ExportFormat::Png), &PhotoMetadata::default()).unwrap().bytes).unwrap().to_rgb8();
    for format in [ExportFormat::Jpeg, ExportFormat::Webp] {
        let high = export_image(image.clone(), &ExportSettings { quality: 95.0, ..settings(format) }, &PhotoMetadata::default()).unwrap();
        let low = export_image(image.clone(), &ExportSettings { quality: 20.0, ..settings(format) }, &PhotoMetadata::default()).unwrap();
        assert!(low.bytes.len() < high.bytes.len(), "{format:?}: lower quality, smaller file");
        let decoded = image::load_from_memory(&high.bytes).unwrap().to_rgb8();
        let mean_error = decoded.as_raw().iter().zip(reference.as_raw()).map(|(a, b)| a.abs_diff(*b) as f64).sum::<f64>() / reference.as_raw().len() as f64;
        assert!(mean_error < 2.0, "{format:?}: mean error {mean_error}");
    }
}

/// Payload of the first JPEG marker segment for which `wanted` is true, searched up to the scan.
fn jpeg_segment(bytes: &[u8], wanted: impl Fn(u8, &[u8]) -> bool) -> &[u8] {
    let mut at = 2;
    while bytes[at] == 0xff && bytes[at + 1] != 0xda {
        let length = u16::from_be_bytes([bytes[at + 2], bytes[at + 3]]) as usize;
        let payload = &bytes[at + 4..at + 2 + length];
        if wanted(bytes[at + 1], payload) {
            return payload;
        }
        at += 2 + length;
    }
    panic!("JPEG segment not found");
}

#[test]
fn jpeg_is_encoded_like_the_browser() {
    let image = rendered(64, 40);
    let encode = |quality| export_image(image.clone(), &ExportSettings { quality, ..settings(ExportFormat::Jpeg) }, &PhotoMetadata::default()).unwrap().bytes;
    // Chromium's canvas encoder: 4:2:0 chroma (luma sampled 2 × 2) below quality 100, 4:4:4 at 100.
    for (quality, luma_sampling) in [(1.0, 0x22), (60.0, 0x22), (90.0, 0x22), (99.0, 0x22), (100.0, 0x11)] {
        let bytes = encode(quality);
        let frame = jpeg_segment(&bytes, |marker, _| marker == 0xc0);
        assert_eq!(frame[5], 3, "three components");
        assert_eq!([frame[7], frame[10], frame[13]], [luma_sampling, 0x11, 0x11], "quality {quality}: sampling factors");
    }
    // libjpeg's quality scaling of the Annex K tables: cjpeg's well-known quality 75 luma table
    // (zigzag order), and all ones at 100.
    let luma_table = |bytes: &[u8]| jpeg_segment(bytes, |marker, payload| marker == 0xdb && payload[0] == 0)[1..65].to_vec();
    assert_eq!(luma_table(&encode(75.0))[..8], [8, 6, 6, 7, 6, 5, 8, 7]);
    assert!(luma_table(&encode(100.0)).iter().all(|&q| q == 1));
}

/// Chunk names of a WebP file, in order; checks that the RIFF sizes add up.
fn webp_chunks(bytes: &[u8]) -> Vec<String> {
    let le32 = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;
    assert!(bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" && le32(4) == bytes.len() - 8);
    let mut chunks = Vec::new();
    let mut at = 12;
    while at < bytes.len() {
        chunks.push(String::from_utf8_lossy(&bytes[at..at + 4]).into_owned());
        at += 8 + le32(at + 4).next_multiple_of(2);
    }
    assert_eq!(at, bytes.len(), "chunks fill the file");
    chunks
}

#[test]
fn webp_is_encoded_like_the_browser() {
    let image = rendered(64, 40);
    let encode = |quality| export_image(image.clone(), &ExportSettings { quality, ..settings(ExportFormat::Webp) }, &metadata()).unwrap().bytes;
    // Lossy (VP8) below quality 100 and lossless (VP8L) at 100, as browsers call libwebp.
    assert_eq!(webp_chunks(&encode(90.0)), ["VP8X", "ICCP", "VP8 ", "EXIF", "XMP "]);
    let lossless = encode(100.0);
    assert_eq!(webp_chunks(&lossless), ["VP8X", "ICCP", "VP8L", "EXIF", "XMP "]);
    let png = export_image(image, &settings(ExportFormat::Png), &metadata()).unwrap().bytes;
    assert_eq!(image::load_from_memory(&lossless).unwrap().to_rgb8(), image::load_from_memory(&png).unwrap().to_rgb8(), "quality 100 is lossless");
}

#[test]
fn metadata_modes() {
    for format in FORMATS {
        let none = export_image(rendered(16, 16), &ExportSettings { metadata: MetadataMode::None, ..settings(format) }, &metadata()).unwrap();
        assert!(!contains(&none.bytes, "Canon") && !contains(&none.bytes, "Ann Example"), "{format:?}: nothing written");
        let no_location = export_image(rendered(16, 16), &ExportSettings { metadata: MetadataMode::NoLocation, ..settings(format) }, &metadata()).unwrap();
        let e = exif_fields(&no_location.bytes);
        assert!(e.get_field(exif::Tag::GPSLatitude, exif::In::PRIMARY).is_none(), "{format:?}: no location");
        assert_eq!(ascii(&e, exif::Tag::Model), "EOS R5");
        let copyright = export_image(rendered(16, 16), &ExportSettings { metadata: MetadataMode::Copyright, ..settings(format) }, &metadata()).unwrap();
        let e = exif_fields(&copyright.bytes);
        assert_eq!(ascii(&e, exif::Tag::Artist), "Ann Example");
        assert!(e.get_field(exif::Tag::Make, exif::In::PRIMARY).is_none() && !contains(&copyright.bytes, "Canal"), "{format:?}: creator and rights only");
    }
}

#[test]
fn resizes_before_encoding() {
    let s = ExportSettings { resize: ResizeOptions { mode: ResizeMode::LongEdge, value: 50.0, dont_enlarge: true }, ..settings(ExportFormat::Png) };
    let out = export_image(rendered(200, 120), &s, &metadata()).unwrap();
    assert_eq!((out.width, out.height), (50, 30));
    assert_eq!(image::load_from_memory(&out.bytes).unwrap().width(), 50);
    let e = exif_fields(&out.bytes);
    assert_eq!(e.get_field(exif::Tag::PixelYDimension, exif::In::PRIMARY).unwrap().value.get_uint(0), Some(30));
}

#[test]
fn bad_input_is_an_error_not_a_panic() {
    let s = settings(ExportFormat::Jpeg);
    let m = PhotoMetadata::default();
    let empty = RgbF32 { width: 0, height: 10, data: vec![] };
    assert!(matches!(export_image(empty, &s, &m), Err(ExportError::InvalidInput(_))));
    let short = RgbF32 { width: 10, height: 10, data: vec![0.5; 299] };
    assert!(matches!(export_image(short, &s, &m), Err(ExportError::InvalidInput(_))));
    // Enlarging a tiny render past the format's limits.
    let huge = ExportSettings { resize: ResizeOptions { mode: ResizeMode::Width, value: 20_000.0, dont_enlarge: false }, ..settings(ExportFormat::Webp) };
    assert!(matches!(export_image(rendered(4, 4), &huge, &m), Err(ExportError::TooLarge { .. })));
    let megapixels = ExportSettings { resize: ResizeOptions { mode: ResizeMode::Megapixels, value: 60_000.0, dont_enlarge: false }, ..settings(ExportFormat::Png) };
    assert!(matches!(export_image(rendered(4, 4), &megapixels, &m), Err(ExportError::TooLarge { .. })));
    // A size that does not come from export_size is checked too.
    assert!(matches!(pe_export::export_image(rendered(4, 4), (70_000, 1), &s, &m), Err(ExportError::TooLarge { .. })));
    assert!(matches!(pe_export::export_image(rendered(4, 4), (0, 1), &s, &m), Err(ExportError::InvalidInput(_))));
    let watermark = ExportSettings { watermark: pe_export::settings::WatermarkSettings { enabled: true }, ..s };
    assert!(matches!(export_image(rendered(4, 4), &watermark, &m), Err(ExportError::Unsupported(_))));
    // NaN and infinite render values still give a valid file.
    let mut odd = rendered(8, 8);
    odd.data[0] = f32::NAN;
    odd.data[1] = f32::INFINITY;
    odd.data[2] = -5.0;
    for format in FORMATS {
        export_image(odd.clone(), &settings(format), &m).unwrap();
    }
}


#[test]
fn exports_are_deterministic() {
    for format in FORMATS {
        let a = export_image(rendered(20, 10), &settings(format), &metadata()).unwrap();
        let b = export_image(rendered(20, 10), &settings(format), &metadata()).unwrap();
        assert!(a.bytes == b.bytes, "{format:?}");
    }
}
