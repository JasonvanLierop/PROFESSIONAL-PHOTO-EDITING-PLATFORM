//! JPEG, PNG and TIFF decoding of arbitrary bytes through the `image` crate.
//!
//! libfuzzer-sys's panic hook aborts at the first panic, so a panic that pe-raw would turn into
//! `OpenError::Panic` is still reported, with its location.
#![no_main]

use libfuzzer_sys::fuzz_target;
use pe_raw::{decode_image, Limits, OpenOptions};

/// The app's checks with smaller numbers, so inputs decode in milliseconds and any allocation
/// far above them (see fuzz.sh: -malloc_limit_mb) is one the limits failed to bound.
const LIMITS: Limits = Limits { max_file_bytes: 1 << 20, max_pixels: 1 << 22 };

fuzz_target!(|data: &[u8]| {
    let _ = decode_image(data, OpenOptions { limits: LIMITS, ..OpenOptions::default() });
});
