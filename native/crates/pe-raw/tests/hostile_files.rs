//! Files that lie about themselves must give errors, quickly and without large allocations:
//! headers claiming huge images, truncated data, and inputs the fuzzers (native/fuzz) found.
//! Runs without the RAW samples: the RAW files here are tiny DNGs built by `dng`.

mod common;

use std::time::Instant;

use common::{bayer_dng, Value};
use pe_raw::{decode_image, decode_raw, Limits, OpenError, OpenOptions};

/// A minimal uncompressed DNG: `width` × `height` 16-bit RGGB samples, `data` appended as is
/// (it need not match the size the header claims).
fn dng(width: u32, height: u32, data: &[u16]) -> Vec<u8> {
    bayer_dng(width, height)
        .set(258, Value::Short(vec![16])) // BitsPerSample
        .set(259, Value::Short(vec![1])) // Compression: none
        .set(273, Value::ChunkOffsets) // StripOffsets
        .set(278, Value::Long(vec![height])) // RowsPerStrip
        .set(279, Value::ChunkSizes) // StripByteCounts
        .chunks(vec![data.iter().flat_map(|v| v.to_le_bytes()).collect()])
        .to_bytes()
}

/// A mid-grey 64 × 64 sensor.
fn small_dng() -> Vec<u8> {
    dng(64, 64, &vec![20_000; 64 * 64])
}

fn half_size(limits: Limits) -> OpenOptions {
    OpenOptions { half_size: true, limits }
}

fn assert_too_large<T: std::fmt::Debug>(result: Result<T, OpenError>, expected: &str) {
    match result {
        Err(OpenError::TooLarge(message)) => assert!(message.contains(expected), "{message}"),
        other => panic!("expected TooLarge({expected}…), got {other:?}"),
    }
}

#[test]
fn a_small_honest_dng_decodes() {
    let photo = decode_raw(&small_dng(), half_size(Limits::DEFAULT)).unwrap();
    assert_eq!((photo.image.width, photo.image.height), (32, 32));
    assert_eq!(photo.info.make, "PE Test");
    assert!(photo.image.data.iter().all(|v| v.is_finite() && *v >= 0.0));
}

#[test]
fn a_header_claiming_a_huge_sensor_is_refused_before_unpacking() {
    let start = Instant::now();
    assert_too_large(decode_raw(&dng(60_000, 60_000, &[0; 64]), half_size(Limits::DEFAULT)), "sensor data is 60000 × 60000");
    assert!(start.elapsed().as_millis() < 500, "refused before decoding: {:?}", start.elapsed());
}

#[test]
fn a_tiny_file_claiming_a_large_sensor_is_refused() {
    // 12 MP in 8 KB: LibRaw would fill the missing data with zeros and develop all of it.
    let result = decode_raw(&dng(4000, 3000, &[0; 4096]), half_size(Limits::DEFAULT));
    assert!(matches!(&result, Err(OpenError::Damaged(m)) if m.contains("4000 × 3000")), "{result:?}");
}

#[test]
fn smaller_limits_are_applied() {
    let tight = Limits { max_pixels: 1000, ..Limits::DEFAULT };
    assert_too_large(decode_raw(&small_dng(), half_size(tight)), "at most");
    let tiny_files = Limits { max_file_bytes: 100, ..Limits::DEFAULT };
    assert_too_large(decode_raw(&small_dng(), half_size(tiny_files)), "bytes (at most 100");
}

/// A JPEG whose frame header (SOF0) claims `width` × `height`.
fn jpeg_claiming(width: u16, height: u16) -> Vec<u8> {
    let mut out = std::io::Cursor::new(Vec::new());
    image::write_buffer_with_format(&mut out, &[128; 8 * 8 * 3], 8, 8, image::ColorType::Rgb8, image::ImageFormat::Jpeg).unwrap();
    let mut bytes = out.into_inner();
    let sof = bytes.windows(2).position(|m| m == [0xFF, 0xC0]).expect("baseline JPEG");
    bytes[sof + 5..sof + 7].copy_from_slice(&height.to_be_bytes());
    bytes[sof + 7..sof + 9].copy_from_slice(&width.to_be_bytes());
    bytes
}

#[test]
fn an_image_header_claiming_a_huge_size_is_refused_before_decoding() {
    let start = Instant::now();
    assert_too_large(decode_image(&jpeg_claiming(65_000, 65_000), OpenOptions::default()), "65000 × 65000");
    assert!(start.elapsed().as_millis() < 500, "refused before decoding: {:?}", start.elapsed());
    let tight = Limits { max_pixels: 63, ..Limits::DEFAULT };
    assert_too_large(decode_image(&jpeg_claiming(8, 8), OpenOptions { limits: tight, ..OpenOptions::default() }), "8 × 8");
    assert!(decode_image(&jpeg_claiming(8, 8), OpenOptions::default()).is_ok());
}

#[test]
fn garbage_and_truncated_files_are_errors() {
    let options = OpenOptions::default();
    for bytes in [&b""[..], b"II*\0", b"\xFF\xD8\xFF", b"\x89PNG\r\n\x1a\n", &[0u8; 1000]] {
        assert!(decode_raw(bytes, options).is_err(), "{bytes:?}");
        assert!(decode_image(bytes, options).is_err(), "{bytes:?}");
    }
    let dng = small_dng();
    for len in [8, 100, 200, dng.len() / 2] {
        let _ = decode_raw(&dng[..len], options); // an error, or zeros for the missing data
    }
}
