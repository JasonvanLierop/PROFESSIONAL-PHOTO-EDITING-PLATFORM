//! Which files are photos: the extensions the app accepts, confirmed by the file's content
//! (port of src/modules/import/fileTypes.ts). A file is never trusted by its extension alone.

use crate::model::{FileKind, RawFormat};

/// RAW extensions and their format family (fileTypes.ts `RAW_EXTENSIONS`).
const RAW_EXTENSIONS: [(&str, RawFormat); 20] = [
    ("cr2", RawFormat::Cr2),
    ("cr3", RawFormat::Cr3),
    ("arw", RawFormat::Arw),
    ("srf", RawFormat::Arw),
    ("sr2", RawFormat::Arw),
    ("nef", RawFormat::Nef),
    ("nrw", RawFormat::Nef),
    ("dng", RawFormat::Dng),
    ("raf", RawFormat::Raf),
    ("rw2", RawFormat::Rw2),
    ("orf", RawFormat::Orf),
    ("pef", RawFormat::Pef),
    ("srw", RawFormat::Srw),
    ("3fr", RawFormat::Other),
    ("iiq", RawFormat::Other),
    ("erf", RawFormat::Other),
    ("kdc", RawFormat::Other),
    ("mos", RawFormat::Other),
    ("mrw", RawFormat::Other),
    ("x3f", RawFormat::Other),
];

/// Every extension the import accepts (lower case), as `SUPPORTED_EXTENSIONS` in the web app.
pub const SUPPORTED_EXTENSIONS: [&str; 26] = [
    "jpg", "jpeg", "png", "webp", "tif", "tiff", "cr2", "cr3", "arw", "srf", "sr2", "nef", "nrw", "dng", "raf", "rw2", "orf", "pef", "srw", "3fr",
    "iiq", "erf", "kdc", "mos", "mrw", "x3f",
];

/// Bytes from the start of a file that [`detect_file_type`] needs.
pub(crate) const SNIFF_BYTES: usize = 16;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileType {
    pub kind: FileKind,
    pub raw_format: Option<RawFormat>,
    pub mime_type: String,
}

impl FileType {
    fn new(kind: FileKind, mime_type: &str) -> FileType {
        FileType { kind, raw_format: None, mime_type: mime_type.into() }
    }

    fn raw(format: RawFormat, mime_type: &str) -> FileType {
        FileType { kind: FileKind::Raw, raw_format: Some(format), mime_type: mime_type.into() }
    }

    fn raw_by_extension(format: RawFormat) -> FileType {
        FileType::raw(format, &format!("image/x-{}", format.as_str()))
    }
}

/// The lower-case extension of a file name ("" when it has none).
pub(crate) fn extension_of(name: &str) -> String {
    name.rsplit_once('.').map(|(_, ext)| ext.to_ascii_lowercase()).unwrap_or_default()
}

pub fn is_supported_extension(name: &str) -> bool {
    SUPPORTED_EXTENSIONS.contains(&extension_of(name).as_str())
}

fn raw_format_for(extension: &str) -> Option<RawFormat> {
    RAW_EXTENSIONS.iter().find(|(ext, _)| *ext == extension).map(|&(_, format)| format)
}

/// The type of a file from its first bytes (`head`, at least [`SNIFF_BYTES`] when the file is
/// that long), its name and its size; `None` when it is not a supported image.
pub fn detect_file_type(head: &[u8], file_name: &str, file_size: u64) -> Option<FileType> {
    let ascii = |offset: usize, text: &[u8]| head.get(offset..offset + text.len()) == Some(text);
    let extension = extension_of(file_name);
    if head.starts_with(&[0xff, 0xd8, 0xff]) {
        return Some(FileType::new(FileKind::Jpeg, "image/jpeg"));
    }
    if head.starts_with(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]) {
        return Some(FileType::new(FileKind::Png, "image/png"));
    }
    if ascii(0, b"RIFF") && ascii(8, b"WEBP") {
        return Some(FileType::new(FileKind::Webp, "image/webp"));
    }
    // ISO base media (CR3): an 'ftyp' box with brand 'crx '.
    if ascii(4, b"ftyp") && ascii(8, b"crx ") {
        return Some(FileType::raw(RawFormat::Cr3, "image/x-canon-cr3"));
    }
    if ascii(0, b"FUJIFILMCCD-RAW") {
        return Some(FileType::raw(RawFormat::Raf, "image/x-fuji-raf"));
    }
    // Olympus ORF and Panasonic RW2 use TIFF-like headers with their own magic numbers.
    if ascii(0, b"IIRO") || ascii(0, b"IIRS") || ascii(0, b"MMOR") {
        return Some(FileType::raw(RawFormat::Orf, "image/x-olympus-orf"));
    }
    if head.starts_with(&[0x49, 0x49, 0x55, 0x00]) {
        return Some(FileType::raw(RawFormat::Rw2, "image/x-panasonic-rw2"));
    }
    let tiff = head.len() >= 8 && (head.starts_with(&[0x49, 0x49, 0x2a, 0x00]) || head.starts_with(&[0x4d, 0x4d, 0x00, 0x2a]));
    if tiff {
        // Canon CR2: a TIFF header followed by "CR" at offset 8.
        if ascii(8, b"CR") {
            return Some(FileType::raw(RawFormat::Cr2, "image/x-canon-cr2"));
        }
        return Some(raw_format_for(&extension).map_or_else(|| FileType::new(FileKind::Tiff, "image/tiff"), FileType::raw_by_extension));
    }
    // Remaining proprietary containers are recognised by extension and decoded by LibRaw.
    raw_format_for(&extension).filter(|_| file_size > 1024).map(FileType::raw_by_extension)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_by_content_and_checks_the_extension() {
        let jpeg = [0xff, 0xd8, 0xff, 0xe0, 0, 0, 0, 0];
        assert_eq!(detect_file_type(&jpeg, "photo.png", 100).unwrap().kind, FileKind::Jpeg, "content wins over the name");
        let cr2 = *b"II\x2a\x00\x10\x00\x00\x00CR\x02\x00";
        assert_eq!(detect_file_type(&cr2, "x.tif", 100).unwrap().raw_format, Some(RawFormat::Cr2));
        let tiff = *b"II\x2a\x00\x08\x00\x00\x00\x00\x00";
        assert_eq!(detect_file_type(&tiff, "x.nef", 100).unwrap(), FileType::raw(RawFormat::Nef, "image/x-nef"));
        assert_eq!(detect_file_type(&tiff, "x.tif", 100).unwrap().kind, FileKind::Tiff);
        let cr3 = *b"\x00\x00\x00\x18ftypcrx \x00\x00";
        assert_eq!(detect_file_type(&cr3, "a.CR3", 5000).unwrap().mime_type, "image/x-canon-cr3");
        let unknown = [0u8; 16];
        assert_eq!(detect_file_type(&unknown, "a.x3f", 5000).unwrap().raw_format, Some(RawFormat::Other));
        assert!(detect_file_type(&unknown, "a.x3f", 100).is_none(), "too small to be a RAW file");
        assert!(detect_file_type(&unknown, "a.jpg", 5000).is_none(), "a .jpg that is not a JPEG");
        assert!(detect_file_type(&[], "", 0).is_none());
    }

    #[test]
    fn extensions_match_the_web_app() {
        for (ext, _) in RAW_EXTENSIONS {
            assert!(SUPPORTED_EXTENSIONS.contains(&ext));
        }
        assert!(is_supported_extension("IMG_0001.CR3"));
        assert!(is_supported_extension("a.b.JPEG"));
        assert!(!is_supported_extension("notes.txt"));
        assert!(!is_supported_extension("jpg"));
    }
}
