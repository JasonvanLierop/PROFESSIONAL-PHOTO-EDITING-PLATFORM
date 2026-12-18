//! Like `decode_raw`, but with limits that admit the RAW samples' real 20–26 MP sensors, so seeds
//! holding the start of the real raw data (`fuzz.sh seed`: files cut at 2 and 4 MiB) exercise
//! the decoders (Canon CRX, Nikon, Sony, lossless JPEG) on real compressed data. Slower per
//! input than `decode_raw`, which covers LibRaw's parsers.
#![no_main]

use libfuzzer_sys::fuzz_target;
use pe_raw::{decode_raw, Limits, OpenOptions};

const LIMITS: Limits = Limits { max_file_bytes: 1 << 22, max_pixels: 1 << 25 };

fuzz_target!(|data: &[u8]| {
    let _ = decode_raw(data, OpenOptions { half_size: true, limits: LIMITS });
});
