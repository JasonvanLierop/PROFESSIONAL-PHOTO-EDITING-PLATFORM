//! Sidecar files: `IMG_0001.CR3.pepedit` next to `IMG_0001.CR3`, holding what the user did to
//! the photo (ratings, labels, keywords, title, develop settings and snapshots) for every
//! catalogue entry of that file. Edits survive a lost catalogue and travel with the files
//! (copied, synced, opened on another device).
//!
//! The format is our own JSON ("pep-sidecar", versioned); an entry's `settings` and `snapshots`
//! are exactly the fields of a pep-edit document. The undo history stays in the catalogue.
//!
//! The catalogue only replaces a sidecar it knows: the file's BLAKE3 must match what this
//! catalogue last wrote or read. Anything else (another device's newer sidecar, a file a sync
//! tool brought in, an unreadable file) is a conflict, left alone unless the caller forces it
//! or loads it first. Writes are atomic: a temporary file in the same folder, renamed over.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::PoisonError;

use rusqlite::{Connection, OptionalExtension, Transaction};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::edits::{self, Snapshot};
use crate::hash::content_hash;
use crate::model::{ColorLabel, PickFlag};
use crate::photos::{insert_virtual_copy, keyword_list, photo_pk, set_keyword_list, KeywordSource};
use crate::{savepoint, Catalog, Error, Result};

pub const SIDECAR_FORMAT: &str = "pep-sidecar";
pub const SIDECAR_VERSION: u32 = 1;
pub const SIDECAR_EXTENSION: &str = "pepedit";
/// Larger "sidecars" are not ours: they are never read (and so never overwritten).
const MAX_SIDECAR_BYTES: u64 = 256 * 1024 * 1024;
/// History label of settings taken over from a sidecar.
const LOADED_LABEL: &str = "From sidecar";

/// The sidecar of an original: its full file name plus `.pepedit`, so `IMG_1.CR3` and
/// `IMG_1.JPG` never share one (and Lightroom's `IMG_1.xmp` is never touched).
pub fn sidecar_path(original: &Path) -> PathBuf {
    let mut name = original.file_name().unwrap_or_default().to_os_string();
    name.push(".");
    name.push(SIDECAR_EXTENSION);
    original.with_file_name(name)
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SidecarFile {
    pub format: String,
    pub version: u32,
    pub original: Original,
    pub photos: Vec<SidecarPhoto>,
}

/// The original the sidecar was written for.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Original {
    pub file_name: String,
    pub size: u64,
    pub quick_hash: String,
}

/// One catalogue entry: the master photo (no `copyName`) or a virtual copy.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct SidecarPhoto {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub copy_name: Option<String>,
    /// The catalogue name (renaming keeps the file's own name).
    pub file_name: String,
    pub rating: u8,
    pub flag: Option<PickFlag>,
    pub color_label: Option<ColorLabel>,
    pub favorite: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub caption: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub artist: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub copyright: Option<String>,
    pub keywords: Vec<String>,
    /// The develop settings (pep-edit `settings`); absent while the photo has no edit.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub settings: Option<Value>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub snapshots: Vec<Snapshot>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<i64>,
}

impl SidecarFile {
    pub(crate) fn parse(bytes: &[u8]) -> Result<SidecarFile> {
        /// Read first: a later version may change everything else.
        #[derive(Deserialize)]
        struct Header {
            format: String,
            version: u32,
        }
        let invalid = |e: String| Error::InvalidInput(format!("not a readable sidecar: {e}"));
        let header: Header = serde_json::from_slice(bytes).map_err(|e| invalid(e.to_string()))?;
        if header.format != SIDECAR_FORMAT {
            return Err(invalid(format!("format {:?}", header.format)));
        }
        if header.version == 0 || header.version > SIDECAR_VERSION {
            return Err(invalid(format!("version {} (this app reads up to {SIDECAR_VERSION})", header.version)));
        }
        serde_json::from_slice(bytes).map_err(|e| invalid(e.to_string()))
    }
}

/// A sidecar as found on disk, with the hash the catalogue records for it.
pub(crate) struct SidecarOnDisk {
    pub bytes: Vec<u8>,
    pub hash: String,
}

/// Reads the sidecar at `path`; `None` when there is none.
pub(crate) fn read_sidecar(path: &Path) -> Result<Option<SidecarOnDisk>> {
    match fs::metadata(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(Error::io(path, e)),
        Ok(metadata) if !metadata.is_file() || metadata.len() > MAX_SIDECAR_BYTES => {
            return Err(Error::InvalidInput(format!("{} is not a sidecar this app wrote", path.display())));
        }
        Ok(_) => {}
    }
    let bytes = fs::read(path).map_err(|e| Error::io(path, e))?;
    Ok(Some(SidecarOnDisk { hash: content_hash(&bytes), bytes }))
}

/// What happened to one file's sidecar in [`Catalog::write_sidecars`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "result", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum SidecarOutcome {
    Written { path: PathBuf },
    /// Changed outside the catalogue: left as it is (load it, or write with `force`).
    Conflict { path: PathBuf },
    Failed { path: PathBuf, error: String },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum SidecarStatus {
    /// No sidecar next to the original.
    Missing,
    /// The sidecar is the one this catalogue last wrote or read.
    Known,
    /// Something else wrote it (another device, a sync tool, an older catalogue).
    Changed,
}

/// Unique temporary names within this process.
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Writes `bytes` to `path` atomically, but only while the file there is absent or has the
/// hash `known` (the catalogue's own sidecar); with `force` any file is replaced. A folder
/// there is never replaced (whether a rename may replace an empty folder differs by platform).
fn write_owned(path: &Path, bytes: &[u8], known: Option<&str>, force: bool) -> Result<()> {
    let check = || -> Result<()> {
        if force {
            return if path.is_dir() { Err(Error::InvalidInput(format!("{} is a folder", path.display()))) } else { Ok(()) };
        }
        match read_sidecar(path) {
            Ok(None) => Ok(()),
            Ok(Some(existing)) if Some(existing.hash.as_str()) == known => Ok(()),
            Ok(Some(_)) | Err(Error::InvalidInput(_)) => Err(Error::SidecarConflict(path.to_path_buf())),
            Err(e) => Err(e),
        }
    };
    check()?;
    let name = path.file_name().ok_or_else(|| Error::InvalidInput(format!("{} is not a file path", path.display())))?.to_string_lossy();
    let temp = path.with_file_name(format!(".{name}.{}-{}.tmp", std::process::id(), TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)));
    let result = (|| {
        let mut file = OpenOptions::new().write(true).create_new(true).open(&temp).map_err(|e| Error::io(&temp, e))?;
        file.write_all(bytes).and_then(|_| file.sync_all()).map_err(|e| Error::io(&temp, e))?;
        // Checked again right before the rename: what remains is a window of microseconds.
        check()?;
        fs::rename(&temp, path).map_err(|e| Error::io(path, e))
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

struct FileRow {
    path: String,
    size: u64,
    quick_hash: String,
    sidecar_hash: Option<String>,
    dirty: i64,
}

fn file_row(conn: &Connection, file_id: i64) -> Result<FileRow> {
    conn.query_row("SELECT path, size, quick_hash, sidecar_hash, sidecar_dirty FROM files WHERE id = ?", [file_id], |row| {
        Ok(FileRow { path: row.get(0)?, size: row.get(1)?, quick_hash: row.get(2)?, sidecar_hash: row.get(3)?, dirty: row.get(4)? })
    })
    .optional()?
    .ok_or_else(|| Error::NotFound(format!("file {file_id}")))
}

/// The sidecar content for one file: its master entries first, then copies by name.
fn build(conn: &Connection, file_id: i64, file: &FileRow) -> Result<SidecarFile> {
    let mut statement = conn.prepare(
        "SELECT pk, copy_name, file_name, rating, flag, color_label, favorite, title, caption, artist, copyright FROM photos \
         WHERE file_id = ? ORDER BY master_pk IS NOT NULL, copy_name, pk",
    )?;
    let rows = statement.query_map([file_id], |row| {
        let pk: i64 = row.get(0)?;
        let photo = SidecarPhoto {
            copy_name: row.get(1)?,
            file_name: row.get(2)?,
            rating: row.get(3)?,
            flag: row.get(4)?,
            color_label: row.get(5)?,
            favorite: row.get(6)?,
            title: row.get(7)?,
            caption: row.get(8)?,
            artist: row.get(9)?,
            copyright: row.get(10)?,
            ..SidecarPhoto::default()
        };
        Ok((pk, photo))
    })?;
    let mut photos = Vec::new();
    for row in rows {
        let (pk, mut photo) = row?;
        photo.keywords = keyword_list(conn, pk, KeywordSource::User as i64)?;
        if let Some((settings, updated_at)) = edits::current_settings(conn, pk)? {
            photo.settings = Some(settings);
            photo.updated_at = Some(updated_at);
            photo.snapshots = edits::snapshots(conn, pk)?;
        }
        photos.push(photo);
    }
    let file_name = Path::new(&file.path).file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    Ok(SidecarFile {
        format: SIDECAR_FORMAT.into(),
        version: SIDECAR_VERSION,
        original: Original { file_name, size: file.size, quick_hash: file.quick_hash.clone() },
        photos,
    })
}

/// Takes a sidecar's content into the catalogue for the photos of `file_id`; returns warnings.
/// Settings become a new history step, so loading can be undone.
pub(crate) fn apply(tx: &Transaction, file_id: i64, sidecar: &SidecarFile, on_disk_hash: &str) -> Result<Vec<String>> {
    let mut warnings = Vec::new();
    let file = file_row(tx, file_id)?;
    if sidecar.original.quick_hash != file.quick_hash {
        warnings.push("the sidecar was written for a different version of this file".to_string());
    }
    let existing: Vec<(i64, Option<String>)> =
        tx.prepare("SELECT pk, copy_name FROM photos WHERE file_id = ? ORDER BY master_pk IS NOT NULL, pk")?.query_map([file_id], |row| Ok((row.get(0)?, row.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
    let source = existing.first().map(|(pk, _)| *pk).ok_or_else(|| Error::NotFound(format!("photos of file {file_id}")))?;
    let mut masters = existing.iter().filter(|(_, copy)| copy.is_none()).map(|(pk, _)| *pk);
    for entry in &sidecar.photos {
        let applied = match &entry.copy_name {
            None => match masters.next() {
                Some(pk) => savepoint(tx, || apply_photo(tx, pk, entry)),
                None => {
                    warnings.push(format!("{}: more entries than photos of this file; skipped", entry.file_name));
                    continue;
                }
            },
            // A copy the catalogue lacks is created; a bad entry leaves none behind.
            Some(name) => savepoint(tx, || {
                let pk = match existing.iter().find(|(_, copy)| copy.as_deref() == Some(name)) {
                    Some((pk, _)) => *pk,
                    None => insert_virtual_copy(tx, source, name)?,
                };
                apply_photo(tx, pk, entry)
            }),
        };
        if let Err(error) = applied {
            warnings.push(format!("{}: {error}", entry.copy_name.as_deref().unwrap_or(&entry.file_name)));
        }
    }
    tx.execute("UPDATE files SET sidecar_hash = ?, sidecar_dirty = 0 WHERE id = ?", rusqlite::params![on_disk_hash, file_id])?;
    Ok(warnings)
}

fn apply_photo(tx: &Transaction, pk: i64, entry: &SidecarPhoto) -> Result<()> {
    if entry.rating > 5 {
        return Err(Error::InvalidInput(format!("rating {}", entry.rating)));
    }
    let name = if entry.file_name.trim().is_empty() { None } else { Some(entry.file_name.trim()) };
    tx.execute(
        "UPDATE photos SET file_name = coalesce(?, file_name), rating = ?, flag = ?, color_label = ?, favorite = ?, title = ?, caption = ?, artist = ?, copyright = ? WHERE pk = ?",
        rusqlite::params![name, entry.rating, entry.flag, entry.color_label, entry.favorite, entry.title, entry.caption, entry.artist, entry.copyright, pk],
    )?;
    set_keyword_list(tx, pk, KeywordSource::User, &entry.keywords)?;
    if let Some(settings) = &entry.settings {
        let unchanged = edits::current_settings(tx, pk)?.is_some_and(|(current, _)| &current == settings);
        if !unchanged {
            edits::commit_step(tx, pk, settings, LOADED_LABEL)?;
        }
        edits::store_snapshots(tx, pk, &entry.snapshots)?;
    }
    Ok(())
}

impl Catalog {
    /// Writes the sidecar of every original whose catalogue data changed since its sidecar was
    /// last written. One file's failure or conflict never stops the others.
    pub fn write_sidecars(&self) -> Result<Vec<SidecarOutcome>> {
        let pending: Vec<i64> = self.read(|conn| {
            let ids = conn.prepare("SELECT id FROM files WHERE sidecar_dirty > 0")?.query_map([], |row| row.get(0))?.collect::<rusqlite::Result<_>>()?;
            Ok(ids)
        })?;
        pending
            .into_iter()
            .map(|file_id| match self.write_file_sidecar(file_id, false) {
                Ok(path) => Ok(SidecarOutcome::Written { path }),
                Err(Error::SidecarConflict(path)) => Ok(SidecarOutcome::Conflict { path }),
                Err(error @ (Error::Io { .. } | Error::InvalidInput(_))) => {
                    let path = self.read(|conn| Ok(sidecar_path(Path::new(&file_row(conn, file_id)?.path))))?;
                    Ok(SidecarOutcome::Failed { path, error: error.to_string() })
                }
                Err(error) => Err(error),
            })
            .collect()
    }

    /// Writes the sidecar of a photo's original now. With `force` it also replaces a sidecar the
    /// catalogue did not write (after the user chose this catalogue's version).
    pub fn write_sidecar(&self, id: &str, force: bool) -> Result<PathBuf> {
        let file_id = self.read(|conn| file_of(conn, id))?;
        self.write_file_sidecar(file_id, force)
    }

    fn write_file_sidecar(&self, file_id: i64, force: bool) -> Result<PathBuf> {
        // One sidecar writer at a time, so two writers never mistake each other's file for a
        // foreign one. The catalogue itself stays free for other writes meanwhile.
        let _writing = self.sidecar_lock.lock().unwrap_or_else(PoisonError::into_inner);
        let (file, content) = self.read(|conn| {
            let file = file_row(conn, file_id)?;
            let content = build(conn, file_id, &file)?;
            Ok((file, content))
        })?;
        let path = sidecar_path(Path::new(&file.path));
        let bytes = serde_json::to_vec(&content).map_err(|e| Error::InvalidInput(e.to_string()))?;
        write_owned(&path, &bytes, file.sidecar_hash.as_deref(), force)?;
        let hash = content_hash(&bytes);
        self.write(|tx| {
            // Changes made while writing keep the file pending.
            tx.execute(
                "UPDATE files SET sidecar_hash = ?, sidecar_dirty = CASE WHEN sidecar_dirty = ? THEN 0 ELSE sidecar_dirty END WHERE id = ?",
                rusqlite::params![hash, file.dirty, file_id],
            )?;
            Ok(())
        })?;
        Ok(path)
    }

    /// Whether the sidecar next to a photo's original is the one this catalogue knows.
    pub fn sidecar_status(&self, id: &str) -> Result<SidecarStatus> {
        let file = self.read(|conn| file_row(conn, file_of(conn, id)?))?;
        match read_sidecar(&sidecar_path(Path::new(&file.path))) {
            Ok(None) => Ok(SidecarStatus::Missing),
            Ok(Some(on_disk)) if file.sidecar_hash.as_deref() == Some(on_disk.hash.as_str()) => Ok(SidecarStatus::Known),
            Ok(Some(_)) | Err(Error::InvalidInput(_)) => Ok(SidecarStatus::Changed),
            Err(e) => Err(e),
        }
    }

    /// Takes the sidecar next to a photo's original into the catalogue (after it was changed
    /// elsewhere); returns warnings. Afterwards the catalogue owns that sidecar again.
    pub fn load_sidecar(&self, id: &str) -> Result<Vec<String>> {
        let file_id = self.read(|conn| file_of(conn, id))?;
        let path = self.read(|conn| Ok(sidecar_path(Path::new(&file_row(conn, file_id)?.path))))?;
        let on_disk = read_sidecar(&path)?.ok_or_else(|| Error::NotFound(path.display().to_string()))?;
        let sidecar = SidecarFile::parse(&on_disk.bytes)?;
        self.write(|tx| apply(tx, file_id, &sidecar, &on_disk.hash))
    }
}

fn file_of(conn: &Connection, id: &str) -> Result<i64> {
    let pk = photo_pk(conn, id)?;
    Ok(conn.query_row("SELECT file_id FROM photos WHERE pk = ?", [pk], |row| row.get(0))?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("pe-catalog-sidecar-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn names_keep_the_whole_file_name() {
        assert_eq!(sidecar_path(Path::new("/a/IMG_1.CR3")), PathBuf::from("/a/IMG_1.CR3.pepedit"));
        assert_eq!(sidecar_path(Path::new("x.jpg")), PathBuf::from("x.jpg.pepedit"));
    }

    #[test]
    fn replaces_only_its_own_file_atomically() {
        let dir = temp_dir("owned");
        let path = dir.join("a.jpg.pepedit");
        write_owned(&path, b"one", None, false).unwrap();
        let own = content_hash(b"one");
        write_owned(&path, b"two", Some(&own), false).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"two");
        // "two" is not what the caller says it wrote: a conflict, the file stays.
        assert!(matches!(write_owned(&path, b"three", Some(&own), false), Err(Error::SidecarConflict(_))));
        assert!(matches!(write_owned(&path, b"three", None, false), Err(Error::SidecarConflict(_))));
        assert_eq!(fs::read(&path).unwrap(), b"two");
        write_owned(&path, b"three", None, true).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"three");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1, "no temporary files left behind");
        // A folder in the way is never replaced either.
        fs::create_dir(dir.join("b.jpg.pepedit")).unwrap();
        assert!(write_owned(&dir.join("b.jpg.pepedit"), b"x", None, false).is_err());
        assert!(write_owned(&dir.join("b.jpg.pepedit"), b"x", None, true).is_err());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn parses_only_known_versions() {
        let file = SidecarFile {
            format: SIDECAR_FORMAT.into(),
            version: SIDECAR_VERSION,
            original: Original { file_name: "a.jpg".into(), size: 1, quick_hash: "h".into() },
            photos: vec![SidecarPhoto { file_name: "a.jpg".into(), rating: 3, ..SidecarPhoto::default() }],
        };
        let bytes = serde_json::to_vec(&file).unwrap();
        assert_eq!(SidecarFile::parse(&bytes).unwrap(), file);
        let newer = String::from_utf8(bytes).unwrap().replace("\"version\":1", "\"version\":2");
        assert!(SidecarFile::parse(newer.as_bytes()).is_err());
        assert!(SidecarFile::parse(b"{\"format\":\"pep-edit\"}").is_err());
        assert!(SidecarFile::parse(b"\xff\xfe garbage").is_err());
    }
}
