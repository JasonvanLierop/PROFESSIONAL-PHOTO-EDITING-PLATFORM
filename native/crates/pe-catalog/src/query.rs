//! Reading photos: one photo, a list by id, or a filtered, sorted page of the library
//! (the SQL version of `visiblePhotos`, `matchesFilter`, `sortPhotos` and `collapseStacks`).

use std::collections::{BTreeSet, HashMap};

use rusqlite::types::{Type, Value as SqlValue};
use rusqlite::{params_from_iter, Connection, OptionalExtension, Row};
use serde::{Deserialize, Serialize};

use crate::filter::{self, Filter};
use crate::model::{Gps, Photo, PhotoMetadata};
use crate::{Catalog, Result};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SortKey {
    /// Capture time; the import time for photos without one.
    #[default]
    CaptureDate,
    ImportedAt,
    FileName,
    Rating,
    FileSize,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct PhotoQuery {
    pub filter: Filter,
    /// List the photos in the trash instead of the others.
    pub trash: bool,
    pub sort: SortKey,
    pub descending: bool,
    /// One photo per stack: its cover, or the first match when the cover does not match.
    pub collapse_stacks: bool,
    pub offset: u64,
    pub limit: Option<u64>,
}

impl Default for Filter {
    fn default() -> Filter {
        Filter::everything()
    }
}

/// Everything a [`Photo`] is read from. `p` photos, `f` files, `e` edits (left-joined).
const PHOTO_COLUMNS: &str = "p.id, p.file_name, f.path, f.kind, f.raw_format, f.mime_type, f.size, f.quick_hash, p.imported_at, p.folder, \
    p.make, p.model, p.lens, p.iso, p.aperture, p.shutter, p.focal_length, p.capture_date, p.exif_width, p.exif_height, p.orientation, \
    p.software, p.artist, p.copyright, p.gps_latitude, p.gps_longitude, p.title, p.caption, \
    p.width, p.height, p.rating, p.flag, p.color_label, p.favorite, p.stack_id, p.stack_top, \
    (SELECT m.id FROM photos m WHERE m.pk = p.master_pk) AS master_id, p.copy_name, p.deleted_at, p.ai_labels_version, p.scene_linear, \
    coalesce(e.edited, 0) AS edited, f.missing, \
    (SELECT json_group_array(k.name ORDER BY pk.position) FROM photo_keywords pk JOIN keywords k ON k.id = pk.keyword_id \
        WHERE pk.photo_pk = p.pk AND pk.source = 0) AS keywords, \
    (SELECT json_group_array(k.name ORDER BY pk.position) FROM photo_keywords pk JOIN keywords k ON k.id = pk.keyword_id \
        WHERE pk.photo_pk = p.pk AND pk.source = 1) AS ai_labels, \
    (SELECT json_group_array(ap.album_id) FROM album_photos ap WHERE ap.photo_pk = p.pk) AS album_ids";

const PHOTO_TABLES: &str = "photos p JOIN files f ON f.id = p.file_id LEFT JOIN edits e ON e.photo_pk = p.pk";

fn json_list(row: &Row, column: &str) -> rusqlite::Result<Vec<String>> {
    let text: String = row.get(column)?;
    serde_json::from_str(&text).map_err(|e| rusqlite::Error::FromSqlConversionFailure(0, Type::Text, Box::new(e)))
}

fn photo_from_row(row: &Row) -> rusqlite::Result<Photo> {
    let latitude: Option<f64> = row.get("gps_latitude")?;
    let longitude: Option<f64> = row.get("gps_longitude")?;
    Ok(Photo {
        id: row.get("id")?,
        file_name: row.get("file_name")?,
        path: row.get("path")?,
        kind: row.get("kind")?,
        raw_format: row.get("raw_format")?,
        mime_type: row.get("mime_type")?,
        file_size: row.get("size")?,
        hash: row.get("quick_hash")?,
        imported_at: row.get("imported_at")?,
        folder: row.get("folder")?,
        metadata: PhotoMetadata {
            make: row.get("make")?,
            model: row.get("model")?,
            lens: row.get("lens")?,
            iso: row.get("iso")?,
            aperture: row.get("aperture")?,
            shutter: row.get("shutter")?,
            focal_length: row.get("focal_length")?,
            capture_date: row.get("capture_date")?,
            width: row.get("exif_width")?,
            height: row.get("exif_height")?,
            orientation: row.get("orientation")?,
            software: row.get("software")?,
            artist: row.get("artist")?,
            copyright: row.get("copyright")?,
            gps: latitude.zip(longitude).map(|(latitude, longitude)| Gps { latitude, longitude }),
            keywords: json_list(row, "keywords")?,
            title: row.get("title")?,
            caption: row.get("caption")?,
        },
        width: row.get("width")?,
        height: row.get("height")?,
        rating: row.get("rating")?,
        flag: row.get("flag")?,
        color_label: row.get("color_label")?,
        favorite: row.get("favorite")?,
        album_ids: json_list(row, "album_ids")?,
        stack_id: row.get("stack_id")?,
        stack_top: row.get("stack_top")?,
        virtual_copy_of: row.get("master_id")?,
        copy_name: row.get("copy_name")?,
        deleted_at: row.get("deleted_at")?,
        ai_labels: json_list(row, "ai_labels")?,
        ai_labels_version: row.get("ai_labels_version")?,
        scene_linear: row.get("scene_linear")?,
        edited: row.get("edited")?,
        missing: row.get("missing")?,
    })
}

fn order_by(sort: SortKey, descending: bool) -> String {
    let column = match sort {
        SortKey::CaptureDate => "p.capture_time",
        SortKey::ImportedAt => "p.imported_at",
        SortKey::FileName => "p.file_name COLLATE NOCASE",
        SortKey::Rating => "p.rating",
        SortKey::FileSize => "f.size",
    };
    let direction = if descending { "DESC" } else { "ASC" };
    // Ties are ordered by name, then by insertion, so pages never overlap.
    format!("{column} {direction}, p.file_name COLLATE NOCASE {direction}, p.pk {direction}")
}

/// The SELECT for `query`, returning `columns`, with its parameters. Ordered and paged unless
/// `count_only`.
fn select(conn: &Connection, query: &PhotoQuery, columns: &str, count_only: bool) -> Result<(String, Vec<SqlValue>)> {
    let condition = filter::compile(&query.filter, conn)?;
    let mut params = condition.params;
    let trash = if query.trash { "p.deleted_at IS NOT NULL" } else { "p.deleted_at IS NULL" };
    let order = order_by(query.sort, query.descending);
    let mut sql = if query.collapse_stacks {
        format!(
            "SELECT {columns} FROM (SELECT p.pk AS pk, row_number() OVER (PARTITION BY p.stack_id ORDER BY p.stack_top DESC, {order}) AS stack_rank \
             FROM {PHOTO_TABLES} WHERE {trash} AND ({})) m \
             JOIN photos p ON p.pk = m.pk JOIN files f ON f.id = p.file_id LEFT JOIN edits e ON e.photo_pk = p.pk \
             WHERE p.stack_id IS NULL OR m.stack_rank = 1",
            condition.sql
        )
    } else {
        format!("SELECT {columns} FROM {PHOTO_TABLES} WHERE {trash} AND ({})", condition.sql)
    };
    if !count_only {
        sql.push_str(" ORDER BY ");
        sql.push_str(&order);
        sql.push_str(" LIMIT ? OFFSET ?");
        params.push(query.limit.map_or(-1, |limit| limit.min(i64::MAX as u64) as i64).into());
        params.push((query.offset.min(i64::MAX as u64) as i64).into());
    }
    Ok((sql, params))
}

pub(crate) fn photo_by_id(conn: &Connection, id: &str) -> Result<Option<Photo>> {
    let sql = format!("SELECT {PHOTO_COLUMNS} FROM {PHOTO_TABLES} WHERE p.id = ?");
    Ok(conn.prepare_cached(&sql)?.query_row([id], photo_from_row).optional()?)
}

impl Catalog {
    pub fn photo(&self, id: &str) -> Result<Option<Photo>> {
        self.read(|conn| photo_by_id(conn, id))
    }

    /// The photos with these ids, in the same order; unknown ids are left out.
    pub fn photos(&self, ids: &[String]) -> Result<Vec<Photo>> {
        self.read(|conn| {
            let sql = format!("SELECT {PHOTO_COLUMNS} FROM {PHOTO_TABLES} WHERE p.id IN (SELECT value FROM json_each(?))");
            let ids_json = serde_json::to_string(ids).map_err(|e| crate::Error::InvalidInput(e.to_string()))?;
            let mut found: HashMap<String, Photo> =
                conn.prepare(&sql)?.query_map([ids_json], photo_from_row)?.map(|row| row.map(|photo| (photo.id.clone(), photo))).collect::<rusqlite::Result<_>>()?;
            Ok(ids.iter().filter_map(|id| found.remove(id)).collect())
        })
    }

    /// One page of the library: the photos `query` selects, in its order.
    pub fn query(&self, query: &PhotoQuery) -> Result<Vec<Photo>> {
        self.read(|conn| {
            let (sql, params) = select(conn, query, PHOTO_COLUMNS, false)?;
            let photos = conn.prepare(&sql)?.query_map(params_from_iter(params), photo_from_row)?.collect::<rusqlite::Result<_>>()?;
            Ok(photos)
        })
    }

    /// The ids `query` selects, in its order (cheaper than [`Catalog::query`] for a whole grid).
    pub fn query_ids(&self, query: &PhotoQuery) -> Result<Vec<String>> {
        self.read(|conn| {
            let (sql, params) = select(conn, query, "p.id", false)?;
            let ids = conn.prepare(&sql)?.query_map(params_from_iter(params), |row| row.get(0))?.collect::<rusqlite::Result<_>>()?;
            Ok(ids)
        })
    }

    /// How many photos `query` selects, ignoring its offset and limit.
    pub fn count(&self, query: &PhotoQuery) -> Result<u64> {
        self.read(|conn| {
            let (sql, params) = select(conn, query, "p.pk", true)?;
            Ok(conn.query_row(&format!("SELECT count(*) FROM ({sql})"), params_from_iter(params), |row| row.get(0))?)
        })
    }

    /// Every folder that holds photos outside the trash, with its parent folders, sorted
    /// (`folderTree` in the web app).
    pub fn folders(&self) -> Result<Vec<String>> {
        self.read(|conn| {
            let mut folders = BTreeSet::new();
            let mut statement = conn.prepare("SELECT DISTINCT folder FROM photos WHERE deleted_at IS NULL AND folder <> ''")?;
            for folder in statement.query_map([], |row| row.get::<_, String>(0))? {
                let folder = folder?;
                for (index, _) in folder.match_indices('/') {
                    folders.insert(folder[..index].to_string());
                }
                folders.insert(folder);
            }
            Ok(folders.into_iter().collect())
        })
    }

    /// The camera names in the library (outside the trash), each once regardless of case, sorted.
    pub fn camera_names(&self) -> Result<Vec<String>> {
        self.names(
            "SELECT min(camera) AS name FROM photos WHERE deleted_at IS NULL AND coalesce(camera, '') <> '' \
             GROUP BY pe_lower(camera) ORDER BY pe_lower(name)",
        )
    }

    /// The lens names in the library (outside the trash), each once regardless of case, sorted.
    pub fn lens_names(&self) -> Result<Vec<String>> {
        self.names(
            "SELECT min(trim(lens)) AS name FROM photos WHERE deleted_at IS NULL AND coalesce(trim(lens), '') <> '' \
             GROUP BY pe_lower(trim(lens)) ORDER BY pe_lower(name)",
        )
    }

    fn names(&self, sql: &'static str) -> Result<Vec<String>> {
        self.read(|conn| {
            let names = conn.prepare(sql)?.query_map([], |row| row.get(0))?.collect::<rusqlite::Result<_>>()?;
            Ok(names)
        })
    }
}
