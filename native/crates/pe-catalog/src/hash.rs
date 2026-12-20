//! Content hashes for originals and sidecars.
//!
//! An original's *quick hash* is BLAKE3 over its size and its first and last 64 KiB. It finds a
//! moved or renamed file again without reading whole RAW files: hashing everything would read
//! the full 25–100 MB of every photo at import (minutes for a large folder) and again for every
//! candidate when relinking, where 128 KiB per file takes milliseconds. Two different photos
//! with the same size, header (EXIF with capture time, serial number, embedded preview start)
//! and last 64 KiB of sensor data do not occur in practice; and the hash only ever *suggests* a
//! match (relink, duplicate check), it never deletes or merges anything.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;
use std::time::UNIX_EPOCH;

use crate::file_type::SNIFF_BYTES;

/// Bytes hashed from each end of a file.
pub const SAMPLE_BYTES: u64 = 64 * 1024;
/// BLAKE3 key-derivation context: the hash's name and version, so a changed definition can
/// never be confused with this one.
const CONTEXT: &str = "pe-catalog 2026-12 original quick hash v1";

/// What the catalogue reads from an original in one pass.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FileSample {
    pub size: u64,
    pub modified_ms: i64,
    /// The first bytes, for file type detection.
    pub head: Vec<u8>,
    pub quick_hash: String,
}

/// The quick hash of the file at `path`.
pub fn quick_hash(path: &Path) -> io::Result<String> {
    sample_file(path).map(|sample| sample.quick_hash)
}

pub(crate) fn sample_file(path: &Path) -> io::Result<FileSample> {
    // Checked before opening: opening a FIFO (or a device) named like a photo would block.
    if !std::fs::metadata(path)?.is_file() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "not a regular file"));
    }
    let mut file = File::open(path)?;
    let metadata = file.metadata()?;
    let size = metadata.len();
    let modified_ms = metadata.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_millis() as i64);

    let mut hasher = blake3::Hasher::new_derive_key(CONTEXT);
    hasher.update(&size.to_le_bytes());
    let head_len = size.min(SAMPLE_BYTES);
    let mut head = vec![0; head_len as usize];
    file.read_exact(&mut head)?;
    hasher.update(&head);
    let tail_start = size.saturating_sub(SAMPLE_BYTES).max(head_len);
    if tail_start < size {
        let mut tail = vec![0; (size - tail_start) as usize];
        file.seek(SeekFrom::Start(tail_start))?;
        file.read_exact(&mut tail)?;
        hasher.update(&tail);
    }
    head.truncate(SNIFF_BYTES);
    Ok(FileSample { size, modified_ms, head, quick_hash: hasher.finalize().to_hex().to_string() })
}

/// BLAKE3 of a whole (small) file's bytes, hex: how the catalogue recognises its own sidecars.
pub(crate) fn content_hash(bytes: &[u8]) -> String {
    blake3::hash(bytes).to_hex().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashes_size_head_and_tail_only() {
        let dir = std::env::temp_dir().join(format!("pe-catalog-hash-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.bin");
        let mut bytes: Vec<u8> = (0..400_000u32).map(|i| (i % 251) as u8).collect();
        std::fs::write(&path, &bytes).unwrap();
        let first = sample_file(&path).unwrap();
        assert_eq!(first.size, 400_000);
        assert_eq!(first.head, bytes[..SNIFF_BYTES]);

        // A change in the middle is not seen (by design); one at either end, or in size, is.
        bytes[200_000] ^= 1;
        std::fs::write(&path, &bytes).unwrap();
        assert_eq!(quick_hash(&path).unwrap(), first.quick_hash);
        for change in [0, bytes.len() - 1] {
            let mut changed = bytes.clone();
            changed[change] ^= 1;
            std::fs::write(&path, &changed).unwrap();
            assert_ne!(quick_hash(&path).unwrap(), first.quick_hash);
        }
        std::fs::write(&path, &bytes[..399_999]).unwrap();
        assert_ne!(quick_hash(&path).unwrap(), first.quick_hash);

        // Small and empty files are hashed whole.
        for len in [0, 1, 70_000, 2 * SAMPLE_BYTES as usize] {
            std::fs::write(&path, &bytes[..len]).unwrap();
            assert_eq!(sample_file(&path).unwrap().size, len as u64);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}
