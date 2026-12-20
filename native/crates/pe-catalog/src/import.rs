//! Importing folders and files by reference (src/modules/import/importPhotos.ts, without
//! copying the originals).
//!
//! Each file is handled on its own and one bad file never stops the import. Importing again is
//! cheap and changes nothing: a known path with the same size and time is skipped without
//! reading it. A new path whose content matches a missing original is that original, moved:
//! the catalogue follows it (path and library folder) instead of adding a second photo.
//!
//! Files are read (hash, metadata, sidecar) outside the database lock and stored in batches,
//! so the app stays responsive while a large folder imports.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use rusqlite::{OptionalExtension, Transaction};
use serde::Serialize;

use crate::file_type::{is_supported_extension, FileType};
use crate::hash::FileSample;
use crate::model::{PhotoMetadata, PhotoRecord};
use crate::photos::{file_name_of, insert_file, insert_photo, inspect_file, path_text, update_file};
use crate::sidecar::{self, sidecar_path, SidecarFile};
use crate::{savepoint, Catalog, Error, Result};

/// Files stored per write transaction.
const BATCH: usize = 500;

/// What a metadata reader found in a file (EXIF, RAW header).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FileInfo {
    pub metadata: PhotoMetadata,
    /// Pixel size of the developed image (after RAW decode and orientation); 0 when unknown.
    pub width: u32,
    pub height: u32,
    /// Scene-referred linear data from RAW files (an HDR merge saved as TIFF).
    pub scene_linear: bool,
}

/// Reads a file's metadata during import. It runs outside the database lock; an error fails
/// that file, as in the web app.
pub type MetadataReader = dyn Fn(&Path, &FileType) -> std::result::Result<FileInfo, String> + Sync;

pub struct ImportOptions<'a> {
    /// Skip files whose content is already in the catalogue under another path that still
    /// exists (`skipDuplicates`).
    pub skip_duplicates: bool,
    /// Take ratings, keywords and edits from `.pepedit` sidecars of newly imported files.
    pub read_sidecars: bool,
    pub album_id: Option<String>,
    /// Added to every photo's keywords.
    pub keywords: Vec<String>,
    /// Replace what the files say, when set.
    pub artist: Option<String>,
    pub copyright: Option<String>,
    pub metadata_reader: Option<&'a MetadataReader>,
}

impl Default for ImportOptions<'_> {
    fn default() -> Self {
        ImportOptions {
            skip_duplicates: true,
            read_sidecars: true,
            album_id: None,
            keywords: Vec::new(),
            artist: None,
            copyright: None,
            metadata_reader: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportProgress {
    pub done: usize,
    pub total: usize,
    pub current: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportFailure {
    pub path: PathBuf,
    pub error: String,
    /// Trying again could succeed (the file was busy, a network share timed out).
    pub retryable: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportWarning {
    pub path: PathBuf,
    pub message: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportReport {
    /// Ids of the new photos.
    pub imported: Vec<String>,
    /// Known files, unchanged since the last import.
    pub unchanged: usize,
    /// Known paths whose content changed; their photos keep their edits.
    pub updated: Vec<PathBuf>,
    /// Missing originals found again at a new path.
    pub relinked: Vec<PathBuf>,
    /// Same content as an original already in the catalogue: not imported.
    pub duplicates: Vec<PathBuf>,
    pub failed: Vec<ImportFailure>,
    /// Imported, but something did not fully apply (shown to the user, never hidden).
    pub warnings: Vec<ImportWarning>,
}

impl ImportFailure {
    pub(crate) fn new(path: &Path, error: &Error) -> ImportFailure {
        let retryable = matches!(error, Error::Io { source, .. } if matches!(source.kind(), io::ErrorKind::Interrupted | io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock));
        ImportFailure { path: path.to_path_buf(), error: error.to_string(), retryable }
    }
}

/// A photo file found by [`scan`], with the library folder it belongs to.
pub(crate) struct Candidate {
    pub path: PathBuf,
    pub folder: String,
}

/// Every supported photo under `sources` (folders recursively; files as they are), in path
/// order. Hidden entries (".name", also macOS "._name" files) and links to folders are
/// skipped; unreadable folders are reported.
pub(crate) fn scan(sources: &[PathBuf], failed: &mut Vec<ImportFailure>) -> Vec<Candidate> {
    let mut found = Vec::new();
    let mut seen = HashSet::new();
    for source in sources {
        let metadata = match fs::metadata(source) {
            Ok(metadata) => metadata,
            Err(e) => {
                failed.push(ImportFailure::new(source, &Error::io(source, e)));
                continue;
            }
        };
        if !metadata.is_dir() {
            // A file chosen by the user is imported whatever its name.
            if seen.insert(source.clone()) {
                found.push(Candidate { path: source.clone(), folder: single_file_folder(source) });
            }
            continue;
        }
        // Library folders start at the imported folder itself ("Shoots/2024", not "2024").
        let base = source.parent().unwrap_or(source);
        let mut folders = vec![source.clone()];
        while let Some(folder) = folders.pop() {
            let entries = match fs::read_dir(&folder) {
                Ok(entries) => entries,
                Err(e) => {
                    failed.push(ImportFailure::new(&folder, &Error::io(&folder, e)));
                    continue;
                }
            };
            let mut files = Vec::new();
            let mut subfolders = Vec::new();
            for entry in entries {
                let entry = match entry {
                    Ok(entry) => entry,
                    Err(e) => {
                        failed.push(ImportFailure::new(&folder, &Error::io(&folder, e)));
                        continue;
                    }
                };
                if entry.file_name().to_string_lossy().starts_with('.') {
                    continue;
                }
                let path = entry.path();
                match entry.file_type() {
                    Ok(kind) if kind.is_dir() => subfolders.push(path),
                    // Links to folders are not followed (no loops); links to files are.
                    Ok(kind) if kind.is_symlink() && path.is_dir() => {}
                    Ok(_) if is_supported_extension(&entry.file_name().to_string_lossy()) => files.push(path),
                    Ok(_) => {}
                    Err(e) => failed.push(ImportFailure::new(&path, &Error::io(&path, e))),
                }
            }
            files.sort();
            subfolders.sort();
            for path in files {
                if seen.insert(path.clone()) {
                    let folder = folder_of(&path, base);
                    found.push(Candidate { path, folder });
                }
            }
            // Popped last-in first, so reversed to visit them in order.
            folders.extend(subfolders.into_iter().rev());
        }
    }
    found
}

/// The library folder of a file: its folder's path relative to `base`, with "/" separators.
fn folder_of(file: &Path, base: &Path) -> String {
    let folder = file.parent().unwrap_or(file);
    let relative = folder.strip_prefix(base).unwrap_or(folder);
    relative.components().map(|part| part.as_os_str().to_string_lossy()).filter(|part| part != "/" && part != "\\").collect::<Vec<_>>().join("/")
}

/// The library folder of a file imported on its own: the name of the folder it is in, as if
/// that folder had been imported.
pub(crate) fn single_file_folder(file: &Path) -> String {
    let folder = file.parent().unwrap_or(file);
    folder_of(file, folder.parent().unwrap_or(folder))
}

/// A candidate read and ready to store.
struct Prepared {
    path: PathBuf,
    path_text: String,
    folder: String,
    sample: FileSample,
    file_type: FileType,
    info: FileInfo,
    sidecar: Option<(SidecarFile, String)>,
    warnings: Vec<String>,
}

/// What storing one prepared file did.
enum Stored {
    Imported(String),
    Updated,
    Relinked,
    Duplicate,
}

impl Catalog {
    /// Imports photo files and folders (recursively) by reference. `progress` is called for
    /// every file. Only a database failure stops the import; anything wrong with a file is in
    /// the report.
    pub fn import(&self, sources: &[PathBuf], options: &ImportOptions, progress: &mut dyn FnMut(&ImportProgress)) -> Result<ImportReport> {
        let mut report = ImportReport::default();
        let candidates = scan(sources, &mut report.failed);
        let total = candidates.len();
        for (batch_index, batch) in candidates.chunks(BATCH).enumerate() {
            let known = self.known_files(batch)?;
            let mut prepared = Vec::with_capacity(batch.len());
            for (index, candidate) in batch.iter().enumerate() {
                progress(&ImportProgress { done: batch_index * BATCH + index, total, current: file_name_of(&candidate.path) });
                match prepare(candidate, &known, options) {
                    Ok(Some(file)) => prepared.push(file),
                    Ok(None) => report.unchanged += 1,
                    Err(error) => report.failed.push(ImportFailure::new(&candidate.path, &error)),
                }
            }
            let outcomes = self.write(|tx| Ok(prepared.into_iter().map(|file| {
                let result = savepoint(tx, || store(tx, &file, options));
                (file, result)
            }).collect::<Vec<_>>()))?;
            for (file, outcome) in outcomes {
                match outcome {
                    Ok((stored, warnings)) => {
                        match stored {
                            Stored::Imported(id) => report.imported.push(id),
                            Stored::Updated => report.updated.push(file.path.clone()),
                            Stored::Relinked => report.relinked.push(file.path.clone()),
                            Stored::Duplicate => report.duplicates.push(file.path.clone()),
                        }
                        report.warnings.extend(file.warnings.into_iter().chain(warnings).map(|message| ImportWarning { path: file.path.clone(), message }));
                    }
                    Err(error) => report.failed.push(ImportFailure::new(&file.path, &error)),
                }
            }
        }
        progress(&ImportProgress { done: total, total, current: String::new() });
        Ok(report)
    }

    /// Size and modification time of the batch's paths that are already in the catalogue.
    fn known_files(&self, batch: &[Candidate]) -> Result<HashMap<String, (u64, i64)>> {
        let paths: Vec<String> = batch.iter().filter_map(|candidate| path_text(&candidate.path).ok()).collect();
        self.read(|conn| {
            let mut statement = conn.prepare("SELECT path, size, modified_ms FROM files WHERE path IN (SELECT value FROM json_each(?))")?;
            let known = statement
                .query_map([serde_json::Value::from(paths).to_string()], |row| Ok((row.get(0)?, (row.get(1)?, row.get(2)?))))?
                .collect::<rusqlite::Result<_>>()?;
            Ok(known)
        })
    }
}

/// Reads one candidate; `None` when it is a known file that did not change.
fn prepare(candidate: &Candidate, known: &HashMap<String, (u64, i64)>, options: &ImportOptions) -> Result<Option<Prepared>> {
    let path = &candidate.path;
    let path_text = path_text(path)?;
    if let Some(&(size, modified_ms)) = known.get(&path_text) {
        let metadata = fs::metadata(path).map_err(|e| Error::io(path, e))?;
        let modified = metadata.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_millis() as i64);
        if metadata.len() == size && modified == modified_ms {
            return Ok(None);
        }
    }
    let (sample, file_type) = inspect_file(path)?;
    let mut info = match options.metadata_reader {
        Some(read) => read(path, &file_type).map_err(|e| Error::InvalidInput(format!("cannot read the metadata: {e}")))?,
        None => FileInfo::default(),
    };
    let metadata = &mut info.metadata;
    metadata.keywords.extend(options.keywords.iter().cloned());
    if options.artist.is_some() {
        metadata.artist.clone_from(&options.artist);
    }
    if options.copyright.is_some() {
        metadata.copyright.clone_from(&options.copyright);
    }
    let mut warnings = Vec::new();
    let sidecar = if options.read_sidecars && !known.contains_key(&path_text) {
        match sidecar::read_sidecar(&sidecar_path(path)).and_then(|found| found.map(|on_disk| SidecarFile::parse(&on_disk.bytes).map(|file| (file, on_disk.hash))).transpose()) {
            Ok(sidecar) => sidecar,
            Err(error) => {
                warnings.push(format!("its sidecar was not used: {error}"));
                None
            }
        }
    } else {
        None
    };
    Ok(Some(Prepared { path: path.clone(), path_text, folder: candidate.folder.clone(), sample, file_type, info, sidecar, warnings }))
}

/// Stores one prepared file; returns what happened and warnings.
fn store(tx: &Transaction, file: &Prepared, options: &ImportOptions) -> Result<(Stored, Vec<String>)> {
    let existing: Option<i64> = tx.prepare_cached("SELECT id FROM files WHERE path = ?")?.query_row([&file.path_text], |row| row.get(0)).optional()?;
    if let Some(file_id) = existing {
        update_file(tx, file_id, &file.sample, &file.file_type)?;
        return Ok((Stored::Updated, Vec::new()));
    }
    let same_content: Vec<(i64, String)> = tx
        .prepare_cached("SELECT id, path FROM files WHERE size = ? AND quick_hash = ? ORDER BY id")?
        .query_map(rusqlite::params![file.sample.size, file.sample.quick_hash], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    if let Some((file_id, _)) = same_content.iter().find(|(_, path)| !Path::new(path).exists()) {
        crate::relink::move_file(tx, *file_id, &file.path_text, &file.folder, &file.sample)?;
        return Ok((Stored::Relinked, Vec::new()));
    }
    if options.skip_duplicates && !same_content.is_empty() {
        return Ok((Stored::Duplicate, Vec::new()));
    }
    let file_id = insert_file(tx, &file.path_text, &file.sample, &file.file_type)?;
    let record = PhotoRecord {
        folder: file.folder.clone(),
        metadata: file.info.metadata.clone(),
        width: file.info.width,
        height: file.info.height,
        scene_linear: file.info.scene_linear,
        album_ids: options.album_id.iter().cloned().collect(),
        ..PhotoRecord::default()
    };
    let pk = insert_photo(tx, file_id, &record, &file_name_of(&file.path))?;
    let warnings = match &file.sidecar {
        Some((sidecar, hash)) => sidecar::apply(tx, file_id, sidecar, hash)?,
        None => Vec::new(),
    };
    let id: String = tx.query_row("SELECT id FROM photos WHERE pk = ?", [pk], |row| row.get(0))?;
    Ok((Stored::Imported(id), warnings))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_are_relative_to_the_imported_folders_parent() {
        assert_eq!(folder_of(Path::new("/p/2024/Wedding/a.jpg"), Path::new("/p")), "2024/Wedding");
        assert_eq!(folder_of(Path::new("/p/2024/a.jpg"), Path::new("/p")), "2024");
        assert_eq!(folder_of(Path::new("/a.jpg"), Path::new("/")), "");
        assert_eq!(single_file_folder(Path::new("/p/2024/a.jpg")), "2024");
        assert_eq!(single_file_folder(Path::new("/a.jpg")), "");
    }
}
