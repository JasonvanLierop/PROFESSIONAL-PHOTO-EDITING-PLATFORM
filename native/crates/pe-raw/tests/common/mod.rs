//! A minimal TIFF writer for building small DNGs in tests: a little-endian header, one IFD, the
//! values that do not fit in an IFD entry, then the image data, in that order.

use std::collections::BTreeMap;

/// The value of a TIFF field.
pub enum Value {
    Byte(Vec<u8>),
    /// Written with its terminating NUL.
    Ascii(&'static str),
    Short(Vec<u16>),
    Long(Vec<u32>),
    /// Where the data chunks start (StripOffsets, TileOffsets); filled in by [`Tiff::to_bytes`].
    ChunkOffsets,
    /// The sizes of the data chunks (StripByteCounts, TileByteCounts).
    ChunkSizes,
}

#[derive(Default)]
pub struct Tiff {
    fields: BTreeMap<u16, Value>,
    chunks: Vec<Vec<u8>>,
}

impl Tiff {
    pub fn set(mut self, tag: u16, value: Value) -> Self {
        self.fields.insert(tag, value);
        self
    }

    /// The image data, one chunk per strip or tile.
    pub fn chunks(mut self, chunks: Vec<Vec<u8>>) -> Self {
        self.chunks = chunks;
        self
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let sizes: Vec<u32> = self.chunks.iter().map(|chunk| chunk.len() as u32).collect();
        let ifd_end = 8 + 2 + 12 * self.fields.len() + 4;
        // Values longer than 4 bytes follow the IFD, each at an even offset. Their lengths do not
        // depend on the chunk offsets, so the data's start is known before the offsets are.
        let outside = |bytes: &[u8]| if bytes.len() > 4 { bytes.len().next_multiple_of(2) } else { 0 };
        let placeholder = vec![0; sizes.len()];
        let data_start = ifd_end + self.fields.values().map(|value| outside(&value.encode(&placeholder, &sizes).2)).sum::<usize>();
        let mut offsets = Vec::with_capacity(sizes.len());
        let mut next = data_start as u32;
        for size in &sizes {
            offsets.push(next);
            next += size;
        }

        let mut out = b"II*\0".to_vec();
        out.extend_from_slice(&8u32.to_le_bytes());
        out.extend_from_slice(&(self.fields.len() as u16).to_le_bytes());
        let mut extra = Vec::new();
        for (&tag, value) in &self.fields {
            let (kind, count, mut bytes) = value.encode(&offsets, &sizes);
            out.extend_from_slice(&tag.to_le_bytes());
            out.extend_from_slice(&kind.to_le_bytes());
            out.extend_from_slice(&(count as u32).to_le_bytes());
            if bytes.len() <= 4 {
                bytes.resize(4, 0);
                out.extend_from_slice(&bytes);
            } else {
                out.extend_from_slice(&((ifd_end + extra.len()) as u32).to_le_bytes());
                extra.extend_from_slice(&bytes);
                extra.resize(extra.len().next_multiple_of(2), 0);
            }
        }
        out.extend_from_slice(&0u32.to_le_bytes()); // no next IFD
        out.extend_from_slice(&extra);
        assert_eq!(out.len(), data_start);
        out.extend(self.chunks.iter().flatten());
        out
    }
}

impl Value {
    /// The TIFF field type (1 BYTE, 2 ASCII, 3 SHORT, 4 LONG), the number of values and their
    /// bytes.
    fn encode(&self, offsets: &[u32], sizes: &[u32]) -> (u16, usize, Vec<u8>) {
        let longs = |values: &[u32]| values.iter().flat_map(|v| v.to_le_bytes()).collect();
        match self {
            Value::Byte(bytes) => (1, bytes.len(), bytes.clone()),
            Value::Ascii(text) => (2, text.len() + 1, text.bytes().chain([0]).collect()),
            Value::Short(values) => (3, values.len(), values.iter().flat_map(|v| v.to_le_bytes()).collect()),
            Value::Long(values) => (4, values.len(), longs(values)),
            Value::ChunkOffsets => (4, offsets.len(), longs(offsets)),
            Value::ChunkSizes => (4, sizes.len(), longs(sizes)),
        }
    }
}

/// A DNG of a `width` × `height` image. The caller adds what the pixels are (photometric
/// interpretation, samples per pixel), their format (bits per sample, compression) and layout.
pub fn dng(width: u32, height: u32) -> Tiff {
    use Value::*;
    Tiff::default()
        .set(254, Long(vec![0])) // NewSubFileType: main image
        .set(256, Long(vec![width])) // ImageWidth
        .set(257, Long(vec![height])) // ImageLength
        .set(271, Ascii("PE Test")) // Make
        .set(272, Ascii("Synthetic")) // Model
        .set(50706, Byte(vec![1, 4, 0, 0])) // DNGVersion 1.4
}

/// A DNG of a sensor with a 2 × 2 RGGB colour filter (Bayer), one sample per pixel.
pub fn bayer_dng(width: u32, height: u32) -> Tiff {
    use Value::*;
    dng(width, height)
        .set(262, Short(vec![32803])) // PhotometricInterpretation: CFA
        .set(277, Short(vec![1])) // SamplesPerPixel
        .set(33421, Short(vec![2, 2])) // CFARepeatPatternDim
        .set(33422, Byte(vec![0, 1, 1, 2])) // CFAPattern: RGGB
}
