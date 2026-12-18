//! Files that lie about themselves must give errors, quickly and without large allocations:
//! headers claiming huge images, truncated data, and inputs the fuzzers (native/fuzz) found.
//! Runs without the RAW samples: the RAW files here are tiny DNGs built by `dng`.

use std::time::Instant;

use pe_raw::{decode_image, decode_raw, Limits, OpenError, OpenOptions};

/// A minimal uncompressed DNG: `width` × `height` 16-bit RGGB samples, `data` appended as is
/// (it need not match the size the header claims).
fn dng(width: u32, height: u32, data: &[u16]) -> Vec<u8> {
    const SHORT: u16 = 3;
    const LONG: u16 = 4;
    const ASCII: u16 = 2;
    const BYTE: u16 = 1;
    let make = b"PE Test\0";
    let model = b"Hostile\0";
    // Header (8) + entry count (2) + entries (12 each) + next-IFD offset (4), then the extras.
    let entries: u32 = 15;
    let extra = 8 + 2 + entries * 12 + 4;
    let (make_at, model_at) = (extra, extra + make.len() as u32);
    let data_at = model_at + model.len() as u32;
    let data_bytes = data.len() as u32 * 2;
    let ifd: [(u16, u16, u32, u32); 15] = [
        (254, LONG, 1, 0),                                // NewSubFileType: main image
        (256, LONG, 1, width),                            // ImageWidth
        (257, LONG, 1, height),                           // ImageLength
        (258, SHORT, 1, 16),                              // BitsPerSample
        (259, SHORT, 1, 1),                               // Compression: none
        (262, SHORT, 1, 32803),                           // Photometric: CFA
        (271, ASCII, make.len() as u32, make_at),         // Make
        (272, ASCII, model.len() as u32, model_at),       // Model
        (273, LONG, 1, data_at),                          // StripOffsets
        (277, SHORT, 1, 1),                               // SamplesPerPixel
        (278, LONG, 1, height),                           // RowsPerStrip
        (279, LONG, 1, data_bytes),                       // StripByteCounts
        (33421, SHORT, 2, 2 | 2 << 16),                   // CFARepeatPatternDim: 2 × 2
        (33422, BYTE, 4, u32::from_le_bytes([0, 1, 1, 2])), // CFAPattern: RGGB
        (50706, BYTE, 4, u32::from_le_bytes([1, 4, 0, 0])), // DNGVersion 1.4
    ];
    let mut out = b"II*\0".to_vec();
    out.extend_from_slice(&8u32.to_le_bytes());
    out.extend_from_slice(&(entries as u16).to_le_bytes());
    for (tag, kind, count, value) in ifd {
        out.extend_from_slice(&tag.to_le_bytes());
        out.extend_from_slice(&kind.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&value.to_le_bytes());
    }
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(make);
    out.extend_from_slice(model);
    assert_eq!(out.len() as u32, data_at);
    out.extend(data.iter().flat_map(|v| v.to_le_bytes()));
    out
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
