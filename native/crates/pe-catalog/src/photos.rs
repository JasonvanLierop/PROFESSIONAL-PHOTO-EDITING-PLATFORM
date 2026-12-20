//! Changing photos: adding one, ratings, flags, labels, keywords, metadata, names, the trash,
//! virtual copies and stacks (src/modules/catalog/repository.ts and keywords.ts).

use std::path::{Path, PathBuf};

use rusqlite::{named_params, Connection, OptionalExtension, Transaction};

use crate::file_type::{detect_file_type, FileType};
use crate::hash::{sample_file, FileSample};
use crate::model::{ColorLabel, KeywordCount, MetadataPatch, Photo, PhotoRecord, PickFlag};
use crate::query::photo_by_id;
use crate::{new_id, now_ms, Catalog, Error, Result};

/// Longest keyword or AI label, in characters.
const MAX_KEYWORD_CHARS: usize = 500;
/// Most keywords (or AI labels) on one photo.
const MAX_KEYWORDS: usize = 1000;

/// Keyword lists in `photo_keywords.source`.
#[derive(Clone, Copy)]
pub(crate) enum KeywordSource {
    User = 0,
    Ai = 1,
}

/// `capture_date`, or else the import time re-encoded as local wall-clock time (`captureTime`
/// in query.ts); SQLite's `localtime` uses the operating system's time zone.
pub(crate) const CAPTURE_TIME_SQL: &str =
    "coalesce(:capture_date, CAST(strftime('%s', :imported_at / 1000, 'unixepoch', 'localtime') AS INTEGER) * 1000 + :imported_at % 1000)";

/// A file path as the catalogue stores it: absolute, UTF-8.
pub(crate) fn path_text(path: &Path) -> Result<String> {
    let absolute = std::path::absolute(path).map_err(|e| Error::io(path, e))?;
    absolute.to_str().map(str::to_string).ok_or_else(|| Error::InvalidInput(format!("{} is not a valid Unicode path", absolute.display())))
}

/// Reads what the catalogue needs from an original: size, time, hash and type.
pub(crate) fn inspect_file(path: &Path) -> Result<(FileSample, FileType)> {
    let sample = sample_file(path).map_err(|e| Error::io(path, e))?;
    let name = path.file_name().and_then(|name| name.to_str()).unwrap_or("");
    let file_type = detect_file_type(&sample.head, name, sample.size).ok_or_else(|| Error::InvalidInput(format!("{} is not a supported photo", path.display())))?;
    Ok((sample, file_type))
}

pub(crate) fn photo_pk(conn: &Connection, id: &str) -> Result<i64> {
    conn.prepare_cached("SELECT pk FROM photos WHERE id = ?")?.query_row([id], |row| row.get(0)).optional()?.ok_or_else(|| Error::NotFound(format!("photo {id}")))
}

pub(crate) fn ids_json(ids: &[String]) -> String {
    serde_json::Value::from(ids).to_string()
}

pub(crate) fn insert_file(tx: &Transaction, path: &str, sample: &FileSample, file_type: &FileType) -> Result<i64> {
    tx.prepare_cached(
        "INSERT INTO files (path, size, modified_ms, quick_hash, kind, raw_format, mime_type) VALUES (?, ?, ?, ?, ?, ?, ?) RETURNING id",
    )?
    .query_row(
        rusqlite::params![path, sample.size, sample.modified_ms, sample.quick_hash, file_type.kind, file_type.raw_format, file_type.mime_type],
        |row| row.get(0),
    )
    .map_err(Error::from)
}

/// Stores the content of a file whose path is known but whose bytes changed.
pub(crate) fn update_file(tx: &Transaction, file_id: i64, sample: &FileSample, file_type: &FileType) -> Result<()> {
    tx.prepare_cached("UPDATE files SET size = ?, modified_ms = ?, quick_hash = ?, kind = ?, raw_format = ?, mime_type = ?, missing = 0 WHERE id = ?")?.execute(
        rusqlite::params![sample.size, sample.modified_ms, sample.quick_hash, file_type.kind, file_type.raw_format, file_type.mime_type, file_id],
    )?;
    Ok(())
}

/// Inserts a catalogue entry for `file_id`; `default_name` is used when the record has none.
pub(crate) fn insert_photo(tx: &Transaction, file_id: i64, record: &PhotoRecord, default_name: &str) -> Result<i64> {
    if record.rating > 5 {
        return Err(Error::InvalidInput(format!("rating {} is not 0–5", record.rating)));
    }
    let id = match &record.id {
        Some(id) if !id.is_empty() => id.clone(),
        Some(_) => return Err(Error::InvalidInput("empty photo id".into())),
        None => new_id(tx)?,
    };
    let master_pk = match &record.virtual_copy_of {
        Some(master) => {
            let (pk, master_file): (i64, i64) = tx
                .query_row("SELECT pk, file_id FROM photos WHERE id = ?", [master], |row| Ok((row.get(0)?, row.get(1)?)))
                .optional()?
                .ok_or_else(|| Error::NotFound(format!("photo {master}")))?;
            if master_file != file_id {
                return Err(Error::InvalidInput(format!("a virtual copy of {master} must use the same original")));
            }
            Some(pk)
        }
        None => None,
    };
    let metadata = &record.metadata;
    let imported_at = record.imported_at.unwrap_or_else(now_ms);
    let sql = format!(
        "INSERT INTO photos (id, file_id, master_pk, copy_name, file_name, folder, imported_at, capture_time, width, height, rating, flag, \
         color_label, favorite, stack_id, stack_top, deleted_at, scene_linear, ai_labels_version, make, model, camera, lens, iso, aperture, \
         shutter, focal_length, capture_date, exif_width, exif_height, orientation, software, artist, copyright, gps_latitude, gps_longitude, \
         title, caption) \
         VALUES (:id, :file_id, :master_pk, :copy_name, :file_name, :folder, :imported_at, {CAPTURE_TIME_SQL}, :width, :height, :rating, :flag, \
         :color_label, :favorite, :stack_id, :stack_top, :deleted_at, :scene_linear, :ai_labels_version, :make, :model, :camera, :lens, :iso, \
         :aperture, :shutter, :focal_length, :capture_date, :exif_width, :exif_height, :orientation, :software, :artist, :copyright, \
         :gps_latitude, :gps_longitude, :title, :caption) RETURNING pk"
    );
    let pk: i64 = tx
        .prepare_cached(&sql)?
        .query_row(
            named_params! {
                ":id": id,
                ":file_id": file_id,
                ":master_pk": master_pk,
                ":copy_name": record.copy_name,
                ":file_name": record.file_name.as_deref().unwrap_or(default_name),
                ":folder": record.folder,
                ":imported_at": imported_at,
                ":width": record.width,
                ":height": record.height,
                ":rating": record.rating,
                ":flag": record.flag,
                ":color_label": record.color_label,
                ":favorite": record.favorite,
                ":stack_id": record.stack_id,
                ":stack_top": record.stack_top,
                ":deleted_at": record.deleted_at,
                ":scene_linear": record.scene_linear,
                ":ai_labels_version": record.ai_labels_version,
                ":make": metadata.make,
                ":model": metadata.model,
                ":camera": metadata.camera_name(),
                ":lens": metadata.lens,
                ":iso": metadata.iso,
                ":aperture": metadata.aperture,
                ":shutter": metadata.shutter,
                ":focal_length": metadata.focal_length,
                ":capture_date": metadata.capture_date,
                ":exif_width": metadata.width,
                ":exif_height": metadata.height,
                ":orientation": metadata.orientation,
                ":software": metadata.software,
                ":artist": metadata.artist,
                ":copyright": metadata.copyright,
                ":gps_latitude": metadata.gps.map(|gps| gps.latitude),
                ":gps_longitude": metadata.gps.map(|gps| gps.longitude),
                ":title": metadata.title,
                ":caption": metadata.caption,
            },
            |row| row.get(0),
        )
        .map_err(|e| match e.sqlite_error_code() {
            Some(rusqlite::ErrorCode::ConstraintViolation) => Error::InvalidInput(format!("photo {id} already exists")),
            _ => e.into(),
        })?;
    set_keyword_list(tx, pk, KeywordSource::User, &metadata.keywords)?;
    set_keyword_list(tx, pk, KeywordSource::Ai, &record.ai_labels)?;
    for album in &record.album_ids {
        let added = tx.execute("INSERT OR IGNORE INTO album_photos (album_id, photo_pk) SELECT id, ? FROM albums WHERE id = ?", rusqlite::params![pk, album])?;
        if added == 0 && !album_exists(tx, album)? {
            return Err(Error::NotFound(format!("album {album}")));
        }
    }
    Ok(pk)
}

fn album_exists(conn: &Connection, id: &str) -> Result<bool> {
    Ok(conn.query_row("SELECT EXISTS (SELECT 1 FROM albums WHERE id = ?)", [id], |row| row.get(0))?)
}

/// Trimmed, without empty or repeated names, in order (`parseKeywords`); refuses absurd lists.
fn clean_keywords(names: &[String]) -> Result<Vec<String>> {
    let mut clean: Vec<String> = Vec::with_capacity(names.len());
    for name in names {
        let name = name.trim();
        if name.chars().count() > MAX_KEYWORD_CHARS {
            return Err(Error::InvalidInput(format!("keyword longer than {MAX_KEYWORD_CHARS} characters")));
        }
        if !name.is_empty() && !clean.iter().any(|kept| kept == name) {
            clean.push(name.to_string());
        }
    }
    if clean.len() > MAX_KEYWORDS {
        return Err(Error::InvalidInput(format!("more than {MAX_KEYWORDS} keywords on one photo")));
    }
    Ok(clean)
}

/// Replaces one of a photo's keyword lists.
pub(crate) fn set_keyword_list(tx: &Transaction, pk: i64, source: KeywordSource, names: &[String]) -> Result<()> {
    let names = clean_keywords(names)?;
    let source = source as i64;
    let current = keyword_list(tx, pk, source)?;
    if current == names {
        return Ok(());
    }
    tx.prepare_cached("DELETE FROM photo_keywords WHERE photo_pk = ? AND source = ?")?.execute(rusqlite::params![pk, source])?;
    for (position, name) in names.iter().enumerate() {
        tx.prepare_cached("INSERT INTO keywords (name) VALUES (?) ON CONFLICT (name) DO NOTHING")?.execute([name])?;
        tx.prepare_cached("INSERT INTO photo_keywords (photo_pk, source, keyword_id, position) SELECT ?, ?, id, ? FROM keywords WHERE name = ?")?
            .execute(rusqlite::params![pk, source, position as i64, name])?;
    }
    Ok(())
}

pub(crate) fn keyword_list(conn: &Connection, pk: i64, source: i64) -> Result<Vec<String>> {
    let mut statement = conn.prepare_cached(
        "SELECT k.name FROM photo_keywords pk JOIN keywords k ON k.id = pk.keyword_id WHERE pk.photo_pk = ? AND pk.source = ? ORDER BY pk.position",
    )?;
    let names = statement.query_map(rusqlite::params![pk, source], |row| row.get(0))?.collect::<rusqlite::Result<_>>()?;
    Ok(names)
}

/// Removes `removed` and appends `added` (once), keeping a photo's other keywords in order
/// (`applyKeywordChange` in keywords.ts).
fn apply_keyword_change(current: &[String], added: &[String], removed: &[String]) -> Vec<String> {
    let mut kept: Vec<String> = current.iter().filter(|k| !removed.contains(k)).cloned().collect();
    for keyword in added {
        if !kept.contains(keyword) {
            kept.push(keyword.clone());
        }
    }
    kept
}

/// Deletes file rows no photo uses any more (the files on disk are never touched).
pub(crate) fn delete_unused_files(tx: &Transaction, file_ids: &[i64]) -> Result<()> {
    for file_id in file_ids {
        tx.prepare_cached("DELETE FROM files WHERE id = ? AND NOT EXISTS (SELECT 1 FROM photos WHERE file_id = ?)")?.execute([file_id, file_id])?;
    }
    Ok(())
}

impl Catalog {
    /// Adds a catalogue entry for the photo at `path`, with the catalogue fields of `record`.
    /// An original already in the catalogue is shared (a second entry, or a virtual copy when
    /// `record.virtual_copy_of` names its master). For folders and many files use
    /// [`Catalog::import`].
    pub fn add_photo(&self, path: &Path, record: &PhotoRecord) -> Result<Photo> {
        let path_text = path_text(path)?;
        let (sample, file_type) = inspect_file(path)?;
        let name = file_name_of(path);
        self.write(|tx| {
            let existing: Option<i64> = tx.query_row("SELECT id FROM files WHERE path = ?", [&path_text], |row| row.get(0)).optional()?;
            let file_id = match existing {
                Some(file_id) => {
                    update_file(tx, file_id, &sample, &file_type)?;
                    file_id
                }
                None => insert_file(tx, &path_text, &sample, &file_type)?,
            };
            let pk = insert_photo(tx, file_id, record, &name)?;
            let id: String = tx.query_row("SELECT id FROM photos WHERE pk = ?", [pk], |row| row.get(0))?;
            photo_by_id(tx, &id)?.ok_or_else(|| Error::NotFound(id))
        })
    }

    /// Where the original of a photo is on disk.
    pub fn original_path(&self, id: &str) -> Result<PathBuf> {
        self.read(|conn| {
            let path: Option<String> = conn.query_row("SELECT f.path FROM photos p JOIN files f ON f.id = p.file_id WHERE p.id = ?", [id], |row| row.get(0)).optional()?;
            path.map(PathBuf::from).ok_or_else(|| Error::NotFound(format!("photo {id}")))
        })
    }

    /// Sets a column on the photos in `ids`; returns how many photos exist among them.
    fn set_column(&self, ids: &[String], sql: &'static str, value: impl rusqlite::ToSql) -> Result<usize> {
        self.write(|tx| Ok(tx.execute(sql, rusqlite::params![value, ids_json(ids)])?))
    }

    /// Stars, 0–5.
    pub fn set_rating(&self, ids: &[String], rating: u8) -> Result<usize> {
        if rating > 5 {
            return Err(Error::InvalidInput(format!("rating {rating} is not 0–5")));
        }
        self.set_column(ids, "UPDATE photos SET rating = ? WHERE id IN (SELECT value FROM json_each(?))", rating)
    }

    pub fn set_flag(&self, ids: &[String], flag: Option<PickFlag>) -> Result<usize> {
        self.set_column(ids, "UPDATE photos SET flag = ? WHERE id IN (SELECT value FROM json_each(?))", flag)
    }

    pub fn set_color_label(&self, ids: &[String], label: Option<ColorLabel>) -> Result<usize> {
        self.set_column(ids, "UPDATE photos SET color_label = ? WHERE id IN (SELECT value FROM json_each(?))", label)
    }

    pub fn set_favorite(&self, ids: &[String], favorite: bool) -> Result<usize> {
        self.set_column(ids, "UPDATE photos SET favorite = ? WHERE id IN (SELECT value FROM json_each(?))", favorite)
    }

    /// Changes title, caption, artist or copyright of the photos in `ids`.
    pub fn update_metadata(&self, ids: &[String], patch: &MetadataPatch) -> Result<usize> {
        let ids = ids_json(ids);
        self.write(|tx| {
            let fields = [
                ("UPDATE photos SET title = ? WHERE id IN (SELECT value FROM json_each(?))", &patch.title),
                ("UPDATE photos SET caption = ? WHERE id IN (SELECT value FROM json_each(?))", &patch.caption),
                ("UPDATE photos SET artist = ? WHERE id IN (SELECT value FROM json_each(?))", &patch.artist),
                ("UPDATE photos SET copyright = ? WHERE id IN (SELECT value FROM json_each(?))", &patch.copyright),
            ];
            let mut count = 0;
            for (sql, value) in fields {
                if let Some(value) = value {
                    let value = value.as_deref().map(str::trim).filter(|v| !v.is_empty());
                    count = tx.prepare_cached(sql)?.execute(rusqlite::params![value, ids])?;
                }
            }
            Ok(count)
        })
    }

    /// Replaces a photo's keywords (trimmed, each once, in this order).
    pub fn set_keywords(&self, id: &str, keywords: &[String]) -> Result<()> {
        self.write(|tx| set_keyword_list(tx, photo_pk(tx, id)?, KeywordSource::User, keywords))
    }

    /// Adds and removes keywords on several photos, keeping each photo's other keywords in order.
    pub fn change_keywords(&self, ids: &[String], added: &[String], removed: &[String]) -> Result<usize> {
        let added = clean_keywords(added)?;
        let removed = clean_keywords(removed)?;
        self.write(|tx| {
            let mut changed = 0;
            for id in ids {
                let Ok(pk) = photo_pk(tx, id) else { continue };
                let current = keyword_list(tx, pk, KeywordSource::User as i64)?;
                set_keyword_list(tx, pk, KeywordSource::User, &apply_keyword_change(&current, &added, &removed))?;
                changed += 1;
            }
            Ok(changed)
        })
    }

    /// Stores the content labels found on the device (modules/ai/labels.ts) and their version.
    pub fn set_ai_labels(&self, id: &str, labels: &[String], version: u32) -> Result<()> {
        self.write(|tx| {
            let pk = photo_pk(tx, id)?;
            set_keyword_list(tx, pk, KeywordSource::Ai, labels)?;
            tx.execute("UPDATE photos SET ai_labels_version = ? WHERE pk = ?", rusqlite::params![version, pk])?;
            Ok(())
        })
    }

    /// The user's keywords with the number of photos (outside the trash) that carry each, by name.
    pub fn keywords(&self) -> Result<Vec<KeywordCount>> {
        self.read(|conn| {
            let mut statement = conn.prepare(
                "SELECT k.name, count(*) FROM photo_keywords pk JOIN keywords k ON k.id = pk.keyword_id JOIN photos p ON p.pk = pk.photo_pk \
                 WHERE pk.source = 0 AND p.deleted_at IS NULL GROUP BY k.id ORDER BY pe_lower(k.name), k.name",
            )?;
            let counts = statement.query_map([], |row| Ok(KeywordCount { name: row.get(0)?, photos: row.get(1)? }))?.collect::<rusqlite::Result<_>>()?;
            Ok(counts)
        })
    }

    /// Gives photos new catalogue names, as `(id, name)` pairs (the rename dialog's plan). The
    /// files on disk keep their names.
    pub fn rename(&self, renames: &[(String, String)]) -> Result<usize> {
        if let Some((id, _)) = renames.iter().find(|(_, name)| name.trim().is_empty()) {
            return Err(Error::InvalidInput(format!("empty name for photo {id}")));
        }
        self.write(|tx| {
            let mut renamed = 0;
            for (id, name) in renames {
                renamed += tx.prepare_cached("UPDATE photos SET file_name = ? WHERE id = ?")?.execute([name.trim(), id])?;
            }
            Ok(renamed)
        })
    }

    /// Moves photos to the trash (recoverable).
    pub fn trash(&self, ids: &[String]) -> Result<usize> {
        self.set_column(ids, "UPDATE photos SET deleted_at = ? WHERE id IN (SELECT value FROM json_each(?))", now_ms())
    }

    pub fn restore(&self, ids: &[String]) -> Result<usize> {
        self.set_column(ids, "UPDATE photos SET deleted_at = ? WHERE id IN (SELECT value FROM json_each(?))", None::<i64>)
    }

    /// Removes photos from the catalogue for good, with their edits. Originals and sidecars on
    /// disk are never deleted: importing the file again brings its sidecar's edits back.
    pub fn remove(&self, ids: &[String]) -> Result<usize> {
        let ids = ids_json(ids);
        self.write(|tx| {
            let file_ids: Vec<i64> = tx
                .prepare("SELECT DISTINCT file_id FROM photos WHERE id IN (SELECT value FROM json_each(?))")?
                .query_map([&ids], |row| row.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            let removed = tx.execute("DELETE FROM photos WHERE id IN (SELECT value FROM json_each(?))", [&ids])?;
            delete_unused_files(tx, &file_ids)?;
            Ok(removed)
        })
    }

    /// A new entry that shares the original of `id` and starts with a copy of its edit,
    /// keywords and albums, named "Copy N" (`createVirtualCopy`).
    pub fn create_virtual_copy(&self, id: &str) -> Result<Photo> {
        self.write(|tx| {
            let source = photo_pk(tx, id)?;
            let master: i64 = tx.query_row("SELECT coalesce(master_pk, pk) FROM photos WHERE pk = ?", [source], |row| row.get(0))?;
            let siblings: i64 = tx.query_row("SELECT count(*) FROM photos WHERE master_pk = ?", [master], |row| row.get(0))?;
            let copy = insert_virtual_copy(tx, source, &format!("Copy {}", siblings + 1))?;
            let copy_id: String = tx.query_row("SELECT id FROM photos WHERE pk = ?", [copy], |row| row.get(0))?;
            photo_by_id(tx, &copy_id)?.ok_or_else(|| Error::NotFound(copy_id))
        })
    }

    /// Groups photos into a stack with the first id as its cover; returns the stack id.
    pub fn stack(&self, ids: &[String]) -> Result<String> {
        let cover = ids.first().ok_or_else(|| Error::InvalidInput("a stack needs at least one photo".into()))?;
        self.write(|tx| {
            let stack_id = new_id(tx)?;
            tx.execute("UPDATE photos SET stack_id = ?, stack_top = (id = ?) WHERE id IN (SELECT value FROM json_each(?))", rusqlite::params![stack_id, cover, ids_json(ids)])?;
            Ok(stack_id)
        })
    }

    pub fn unstack(&self, ids: &[String]) -> Result<usize> {
        self.set_column(ids, "UPDATE photos SET stack_id = ?, stack_top = 0 WHERE id IN (SELECT value FROM json_each(?))", None::<String>)
    }
}

/// Inserts a virtual copy of photo `source` (of its master, when `source` is a copy) with its
/// metadata, keywords, albums and edit; returns the copy's pk.
pub(crate) fn insert_virtual_copy(tx: &Transaction, source: i64, copy_name: &str) -> Result<i64> {
    let copied = "file_id, file_name, folder, capture_time, width, height, rating, flag, color_label, favorite, scene_linear, \
        ai_labels_version, make, model, camera, lens, iso, aperture, shutter, focal_length, capture_date, exif_width, exif_height, \
        orientation, software, artist, copyright, gps_latitude, gps_longitude, title, caption";
    let copy: i64 = tx.query_row(
        &format!(
            "INSERT INTO photos (id, master_pk, copy_name, imported_at, {copied}) \
             SELECT ?, coalesce(master_pk, pk), ?, ?, {copied} FROM photos WHERE pk = ? RETURNING pk"
        ),
        rusqlite::params![new_id(tx)?, copy_name, now_ms(), source],
        |row| row.get(0),
    )?;
    tx.execute("INSERT INTO photo_keywords (photo_pk, source, keyword_id, position) SELECT ?, source, keyword_id, position FROM photo_keywords WHERE photo_pk = ?", [copy, source])?;
    tx.execute("INSERT INTO album_photos (album_id, photo_pk) SELECT album_id, ? FROM album_photos WHERE photo_pk = ?", [copy, source])?;
    crate::edits::copy_edit(tx, source, copy)?;
    Ok(copy)
}

/// The last component of a path, as the photo's default catalogue name.
pub(crate) fn file_name_of(path: &Path) -> String {
    path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn keyword_changes_match_the_web_app() {
        assert_eq!(clean_keywords(&strings(&[" beach", "sun ", "", "beach"])).unwrap(), strings(&["beach", "sun"]));
        assert_eq!(apply_keyword_change(&strings(&["a", "b", "c"]), &strings(&["d"]), &strings(&["b"])), strings(&["a", "c", "d"]));
        assert_eq!(apply_keyword_change(&strings(&["x"]), &strings(&["d"]), &strings(&["b"])), strings(&["x", "d"]));
        assert_eq!(apply_keyword_change(&strings(&["d"]), &strings(&["d"]), &[]), strings(&["d"]));
        assert!(clean_keywords(&["x".repeat(MAX_KEYWORD_CHARS + 1)]).is_err());
    }
}
