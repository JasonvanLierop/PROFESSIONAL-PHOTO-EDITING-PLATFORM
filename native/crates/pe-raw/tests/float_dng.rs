//! Floating-point DNGs, as written by HDR and panorama merges (Lightroom, Camera Raw, HDRMerge):
//! deflate-compressed with a floating-point predictor, which LibRaw decodes only when it is built
//! with zlib (libraw-sys/build.rs). The files are built here, so the expected pixels are known.

mod common;

use std::io::Write;
use std::time::Instant;

use common::{bayer_dng, dng, Value};
use flate2::write::ZlibEncoder;
use pe_raw::{decode_raw, OpenError, OpenOptions, OpenedPhoto};

/// Floating-point samples, `channels` per pixel: 1 for a Bayer sensor, 3 for linear RGB.
struct Samples {
    width: u32,
    height: u32,
    channels: u32,
    values: Vec<f32>,
}

impl Samples {
    fn new(width: u32, height: u32, channels: u32, value: impl Fn(u32, u32, u32) -> f32) -> Self {
        let values = (0..height)
            .flat_map(|y| (0..width).flat_map(move |x| (0..channels).map(move |c| (x, y, c))))
            .map(|(x, y, c)| value(x, y, c))
            .collect();
        Samples { width, height, channels, values }
    }

    /// The sample at (`x`, `y`); 1.0 outside the image (the padding of edge tiles).
    fn get(&self, x: u32, y: u32, channel: u32) -> f32 {
        if x >= self.width || y >= self.height {
            return 1.0;
        }
        self.values[((y * self.width + x) * self.channels + channel) as usize]
    }
}

/// Samples that vary in every byte across the image, so that a wrong predictor, byte order or
/// tile position shows: multiples of 1/1024 in [1/16, 1). 72 × 52 pixels make 3 × 2 tiles of
/// 32 × 32, the right and bottom ones partly outside the image.
fn varied(channels: u32) -> Samples {
    Samples::new(72, 52, channels, |x, y, c| (64 + (x * 29 + y * 53 + c * 101 + x * y % 17) % 960) as f32 / 1024.0)
}

#[derive(Clone, Copy, Debug)]
enum Codec {
    None,
    /// Deflate with a floating-point predictor: 3 (TIFF Technical Note 3), or 34894 / 34895
    /// (Adobe's variants that take differences across 2 or 4 pixels).
    Deflate { predictor: u16 },
}

#[derive(Clone, Copy, Debug)]
enum Layout {
    Strips { rows: u32 },
    Tiles { size: u32 },
}

#[derive(Clone, Copy, Debug)]
struct Format {
    /// 16 (half), 24 or 32 bits per sample.
    bits: u32,
    codec: Codec,
    layout: Layout,
}

const UNCOMPRESSED: Format = Format { bits: 32, codec: Codec::None, layout: Layout::Strips { rows: u32::MAX } };

const fn deflate(bits: u32, predictor: u16) -> Format {
    Format { bits, codec: Codec::Deflate { predictor }, layout: Layout::Tiles { size: 32 } }
}

fn float_dng(samples: &Samples, format: Format) -> Vec<u8> {
    float_dng_edited(samples, format, |_| {})
}

/// A DNG of `samples` (a Bayer sensor for one channel, linear RGB for three), with `edit` applied
/// to its stored strips or tiles.
fn float_dng_edited(samples: &Samples, format: Format, edit: impl FnOnce(&mut [Vec<u8>])) -> Vec<u8> {
    use Value::*;
    let (width, height, channels) = (samples.width, samples.height, samples.channels as usize);
    let mut tiff = match channels {
        1 => bayer_dng(width, height),
        3 => dng(width, height).set(262, Short(vec![34892])).set(277, Short(vec![3])), // LinearRaw, RGB
        _ => unreachable!(),
    }
    .set(258, Short(vec![format.bits as u16; channels])) // BitsPerSample
    .set(339, Short(vec![3; channels])) // SampleFormat: IEEE floating point
    // WhiteLevel 1.0: without it LibRaw assumes 2^bits − 1, as for integers.
    .set(50717, Long(vec![1; channels]));
    tiff = match format.codec {
        Codec::None => tiff.set(259, Short(vec![1])),
        Codec::Deflate { predictor } => tiff.set(259, Short(vec![8])).set(317, Short(vec![predictor])),
    };
    // (x, y, width, height) of each strip or tile.
    let areas: Vec<(u32, u32, u32, u32)> = match format.layout {
        Layout::Strips { rows } => {
            let rows = rows.min(height);
            tiff = tiff.set(273, ChunkOffsets).set(278, Long(vec![rows])).set(279, ChunkSizes);
            (0..height).step_by(rows as usize).map(|y| (0, y, width, rows.min(height - y))).collect()
        }
        Layout::Tiles { size } => {
            tiff = tiff.set(322, Long(vec![size])).set(323, Long(vec![size])).set(324, ChunkOffsets).set(325, ChunkSizes);
            (0..height).step_by(size as usize).flat_map(|y| (0..width).step_by(size as usize).map(move |x| (x, y, size, size))).collect()
        }
    };
    let mut chunks: Vec<Vec<u8>> = areas.into_iter().map(|area| encode_area(samples, area, format)).collect();
    edit(&mut chunks);
    tiff.chunks(chunks).to_bytes()
}

/// The stored bytes of one strip or tile.
fn encode_area(samples: &Samples, (x0, y0, width, height): (u32, u32, u32, u32), format: Format) -> Vec<u8> {
    let rows = (y0..y0 + height).map(|y| (x0..x0 + width).flat_map(|x| (0..samples.channels).map(move |c| samples.get(x, y, c))).collect::<Vec<f32>>());
    match format.codec {
        // In the file's byte order: little-endian.
        Codec::None => rows.flatten().flat_map(|v| float_bytes(v, format.bits).into_iter().rev()).collect(),
        Codec::Deflate { predictor } => {
            let pixels = match predictor {
                3 => 1,
                34894 => 2,
                34895 => 4,
                _ => unreachable!(),
            };
            let stride = samples.channels as usize * pixels;
            zlib(&rows.flat_map(|row| predict(&row, format.bits, stride)).collect::<Vec<u8>>())
        }
    }
}

/// The floating-point predictor for one row: the samples' bytes are regrouped by significance
/// (every sample's most significant byte first), then each byte becomes its difference to the
/// byte `stride` places before it.
fn predict(row: &[f32], bits: u32, stride: usize) -> Vec<u8> {
    let samples: Vec<Vec<u8>> = row.iter().map(|&v| float_bytes(v, bits)).collect();
    let mut bytes: Vec<u8> = (0..bits as usize / 8).flat_map(|i| samples.iter().map(move |s| s[i])).collect();
    for i in (stride..bytes.len()).rev() {
        bytes[i] = bytes[i].wrapping_sub(bytes[i - stride]);
    }
    bytes
}

/// `value` as a 16-bit (half), 24-bit or 32-bit float, most significant byte first. The test
/// values are positive and exact in all three.
fn float_bytes(value: f32, bits: u32) -> Vec<u8> {
    let f32_bits = value.to_bits();
    // 24 bits: 7 exponent bits (bias 63) and 16 mantissa bits; 16 bits: 5 (bias 15) and 10.
    let (exponent_bias, mantissa_bits) = match bits {
        32 => return f32_bits.to_be_bytes().to_vec(),
        24 => (63, 16),
        16 => (15, 10),
        _ => unreachable!(),
    };
    let exponent = (f32_bits >> 23) as i32 - 127;
    let mantissa = f32_bits & 0x7f_ffff;
    let dropped = 23 - mantissa_bits;
    assert!(value > 0.0 && (-14..16).contains(&exponent) && mantissa & ((1 << dropped) - 1) == 0, "{value} is not exact in {bits} bits");
    let packed = ((exponent + exponent_bias) as u32) << mantissa_bits | mantissa >> dropped;
    packed.to_be_bytes()[4 - bits as usize / 8..].to_vec()
}

fn zlib(bytes: &[u8]) -> Vec<u8> {
    let mut stream = ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    stream.write_all(bytes).unwrap();
    stream.finish().unwrap()
}

fn decode(dng: &[u8]) -> OpenedPhoto {
    decode_raw(dng, OpenOptions::default()).unwrap_or_else(|e| panic!("{e}"))
}

#[test]
fn deflate_dngs_decode_like_the_same_samples_uncompressed() {
    let mut formats = vec![Format { layout: Layout::Strips { rows: 20 }, ..deflate(16, 3) }];
    for bits in [16, 24, 32] {
        formats.extend([3, 34894, 34895].map(|predictor| deflate(bits, predictor)));
    }
    for channels in [1, 3] {
        let samples = varied(channels);
        let expected = decode(&float_dng(&samples, UNCOMPRESSED)).image;
        let mean = expected.data.iter().map(|&v| f64::from(v)).sum::<f64>() / expected.data.len() as f64;
        assert!(mean > 0.1, "{channels} channel(s): the reference is nearly black ({mean})");
        for format in &formats {
            let image = decode(&float_dng(&samples, *format)).image;
            assert_eq!((image.width, image.height), (72, 52));
            let differing = image.data.iter().zip(&expected.data).filter(|(a, b)| a != b).count();
            assert_eq!(differing, 0, "{channels} channel(s), {format:?}: samples differ from the uncompressed file");
        }
    }
}

#[test]
fn a_deflate_hdr_dng_decodes_to_the_expected_levels() {
    // Grey bands of 4.0, 1.0 and 0.25: the first is two stops above the white level (1.0). LibRaw
    // keeps such highlights by scaling the image so that its brightest sample becomes white, so
    // the bands come out at 1, 1/4 and 1/16 (within LibRaw's 14-bit steps).
    let bands = [4.0, 1.0, 0.25];
    for channels in [1, 3] {
        let samples = Samples::new(96, 32, channels, |x, _, _| bands[x as usize / 32]);
        let image = decode(&float_dng(&samples, deflate(16, 34894))).image;
        for (band, value) in bands.iter().enumerate() {
            let (x, y) = (band * 32 + 16, 16);
            let pixel = &image.data[(y * 96 + x) * 4..][..3];
            let expected = value / 4.0;
            assert!(pixel.iter().all(|v| (v - expected).abs() < 1e-4), "{channels} channel(s), band {band}: {pixel:?}, expected {expected}");
        }
    }
}

#[test]
fn corrupt_deflate_data_is_an_error() {
    /// What happens to the second tile's stored bytes.
    type Corruption = (&'static str, fn(&mut Vec<u8>));
    let samples = varied(1);
    let format = deflate(16, 3);
    let corruptions: [Corruption; 4] = [
        ("a flipped bit", |tile| {
            let middle = tile.len() / 2;
            tile[middle] ^= 0x10;
        }),
        ("garbage after the zlib header", |tile| tile[2..].iter_mut().for_each(|b| *b = !*b)),
        ("a stream cut short", |tile| tile.truncate(tile.len() / 2)),
        // More data than the tile holds: zlib must stop at the end of LibRaw's buffer.
        ("a tile inflating to four tiles", |tile| *tile = zlib(&[0x3c; 4 * 32 * 32 * 2])),
    ];
    let mut files: Vec<(&str, Vec<u8>)> = corruptions.into_iter().map(|(name, corrupt)| (name, float_dng_edited(&samples, format, |tiles| corrupt(&mut tiles[1])))).collect();
    let mut cut = float_dng(&samples, format);
    cut.truncate(cut.len() - 100);
    files.push(("the file cut in its last tile", cut));
    for (name, file) in files {
        let start = Instant::now();
        let result = decode_raw(&file, OpenOptions::default());
        assert!(matches!(&result, Err(OpenError::LibRaw { step: "unpack", .. })), "{name}: {result:?}");
        assert!(start.elapsed().as_millis() < 1000, "{name}: took {:?}", start.elapsed());
    }
}

#[test]
fn integer_deflate_dngs_are_refused_not_misread() {
    // LibRaw decodes deflate data only as floating point: 16-bit integers fail when unpacked,
    // 8-bit ones when opened.
    for bits in [8, 16] {
        let row_bytes = 64 * usize::from(bits) / 8;
        let data = zlib(&(0..48 * row_bytes).map(|i| (i % 251) as u8).collect::<Vec<u8>>());
        let file = bayer_dng(64, 48)
            .set(258, Value::Short(vec![bits])) // BitsPerSample
            .set(259, Value::Short(vec![8])) // Compression: deflate
            .set(273, Value::ChunkOffsets) // StripOffsets
            .set(278, Value::Long(vec![48])) // RowsPerStrip
            .set(279, Value::ChunkSizes) // StripByteCounts
            .chunks(vec![data])
            .to_bytes();
        let result = decode_raw(&file, OpenOptions::default());
        assert!(matches!(&result, Err(OpenError::LibRaw { .. })), "{bits} bits: {result:?}");
    }
}
