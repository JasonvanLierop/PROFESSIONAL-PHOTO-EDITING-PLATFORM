//! Photos sent as base64 text in chunks, for the web view that cannot send raw request bodies:
//! Android's.
//!
//! Elsewhere `open_photo` and `export_photo` receive the photo as the raw request body. Android's
//! web view hands the app every request without its body (wry builds each intercepted request
//! with an empty one), so Tauri sends invokes there as JSON messages, in which bytes would become
//! arrays of numbers. There the page first sends the photo with `upload_chunk`, as base64 in
//! chunks of a few megabytes, and the command then takes the finished [`Upload`] instead of a
//! body. Base64 is what Tauri itself recommends for Android (`tauri::ipc::InvokeBody`); chunks
//! keep every message, and each copy the web view makes of it, small. See src-tauri/README.md.

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use pe_raw::Limits;

/// The photo a window is sending in chunks, if any.
#[derive(Debug, Default)]
pub struct Upload(Option<Partial>);

/// The bytes of one photo received so far, in order.
#[derive(Debug)]
struct Partial {
    bytes: Vec<u8>,
    total: usize,
}

impl Upload {
    /// Adds the base64 `chunk` that starts at byte `offset` of a photo of `total` bytes. A chunk
    /// at offset 0 starts a new upload (replacing an unfinished one); the others must continue
    /// the upload in progress exactly where it stands. Any chunk that does not fit ends the
    /// upload, so a photo with a gap or a wrong byte is never opened.
    pub fn receive(&mut self, offset: u64, total: u64, chunk: &str) -> Result<(), String> {
        if offset == 0 {
            // The old photo's memory is freed before the new one's is taken.
            self.0 = None;
            self.0 = Some(Partial::new(total)?);
        }
        let received = match &mut self.0 {
            Some(partial) if partial.total as u64 == total => partial.append(offset, chunk),
            _ => Err(format!("no upload of a {total}-byte photo is in progress")),
        };
        if received.is_err() {
            self.0 = None;
        }
        received
    }

    /// The uploaded photo, once all its bytes have arrived. The upload ends either way.
    pub fn take(&mut self) -> Result<Vec<u8>, String> {
        let partial = self.0.take().ok_or("no photo was uploaded")?;
        if partial.bytes.len() != partial.total {
            return Err(format!("the upload is incomplete: {} of {} bytes arrived", partial.bytes.len(), partial.total));
        }
        Ok(partial.bytes)
    }
}

impl Partial {
    /// Room for a photo of `total` bytes, at most the largest file pe-raw opens. Allocated at
    /// once, so that the chunks never move it and a photo too large for the memory left fails
    /// here, cleanly, instead of aborting the app later.
    fn new(total: u64) -> Result<Self, String> {
        let max = Limits::DEFAULT.max_file_bytes;
        if total > max {
            return Err(format!("the photo is too large: {total} bytes (at most {max} allowed)"));
        }
        let total = total as usize;
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(total).map_err(|_| format!("not enough memory for a {total}-byte photo"))?;
        Ok(Self { bytes, total })
    }

    fn append(&mut self, offset: u64, chunk: &str) -> Result<(), String> {
        let received = self.bytes.len();
        if offset != received as u64 {
            return Err(format!("the chunk at byte {offset} does not continue the upload (at byte {received})"));
        }
        let decoded = STANDARD.decode(chunk).map_err(|e| format!("the chunk at byte {offset} is not base64: {e}"))?;
        if decoded.len() > self.total - received {
            return Err(format!("the chunk at byte {offset} goes past the photo's {} bytes", self.total));
        }
        self.bytes.extend_from_slice(&decoded);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base64(bytes: &[u8]) -> String {
        STANDARD.encode(bytes)
    }

    /// Uploads `bytes` in chunks of `chunk_bytes`, as the page does.
    fn upload(bytes: &[u8], chunk_bytes: usize) -> Upload {
        let mut upload = Upload::default();
        for (i, chunk) in bytes.chunks(chunk_bytes).enumerate() {
            upload.receive((i * chunk_bytes) as u64, bytes.len() as u64, &base64(chunk)).unwrap();
        }
        upload
    }

    #[test]
    fn reassembles_a_photo_from_its_chunks() {
        let photo: Vec<u8> = (0..1000u32).map(|i| (i * 7 % 256) as u8).collect();
        // Chunk sizes that do and do not divide the photo, or a multiple of 3 (base64 padding).
        for chunk_bytes in [1, 3, 64, 999, 1000, 4096] {
            assert_eq!(upload(&photo, chunk_bytes).take().unwrap(), photo, "{chunk_bytes}-byte chunks");
        }
    }

    #[test]
    fn an_upload_is_taken_once() {
        let mut upload = upload(b"raw", 2);
        assert_eq!(upload.take().unwrap(), b"raw");
        assert_eq!(upload.take().unwrap_err(), "no photo was uploaded");
    }

    #[test]
    fn an_empty_file_is_an_upload_too() {
        let mut upload = Upload::default();
        upload.receive(0, 0, "").unwrap();
        assert_eq!(upload.take().unwrap(), b"");
    }

    #[test]
    fn refuses_an_incomplete_photo() {
        let mut upload = Upload::default();
        upload.receive(0, 6, &base64(b"abc")).unwrap();
        assert_eq!(upload.take().unwrap_err(), "the upload is incomplete: 3 of 6 bytes arrived");
    }

    #[test]
    fn chunks_must_continue_the_upload_where_it_stands() {
        let mut upload = Upload::default();
        upload.receive(0, 6, &base64(b"ab")).unwrap();
        assert_eq!(upload.receive(4, 6, &base64(b"ef")).unwrap_err(), "the chunk at byte 4 does not continue the upload (at byte 2)");
        assert!(upload.take().is_err(), "a refused chunk ends the upload");
    }

    #[test]
    fn a_chunk_at_offset_zero_starts_over() {
        let mut upload = Upload::default();
        upload.receive(0, 6, &base64(b"ab")).unwrap();
        upload.receive(0, 3, &base64(b"xyz")).unwrap();
        assert_eq!(upload.take().unwrap(), b"xyz");
    }

    #[test]
    fn refuses_chunks_that_do_not_belong_to_the_photo() {
        let started = || {
            let mut upload = Upload::default();
            upload.receive(0, 4, &base64(b"ab")).unwrap();
            upload
        };
        let mut upload = started();
        assert_eq!(upload.receive(2, 5, &base64(b"cd")).unwrap_err(), "no upload of a 5-byte photo is in progress");
        assert!(upload.take().is_err());

        let mut upload = started();
        assert_eq!(upload.receive(2, 4, &base64(b"cde")).unwrap_err(), "the chunk at byte 2 goes past the photo's 4 bytes");
        assert!(upload.take().is_err());

        let mut upload = started();
        let error = upload.receive(2, 4, "not base64!").unwrap_err();
        assert!(error.starts_with("the chunk at byte 2 is not base64"), "{error}");
        assert!(upload.take().is_err());

        let mut never_started = Upload::default();
        assert!(never_started.receive(2, 4, &base64(b"cd")).is_err());
    }

    #[test]
    fn refuses_photos_larger_than_pe_raw_opens_before_allocating() {
        let mut upload = Upload::default();
        let error = upload.receive(0, Limits::DEFAULT.max_file_bytes + 1, "").unwrap_err();
        assert!(error.starts_with("the photo is too large"), "{error}");
        assert!(upload.receive(0, u64::MAX, "").is_err());
    }
}
