//! Albums, collections and smart collections (repository.ts "Albums & collections").

use rusqlite::{Connection, OptionalExtension, Row};

use crate::filter::{self, Filter};
use crate::model::{Album, AlbumKind};
use crate::photos::ids_json;
use crate::{new_id, now_ms, Catalog, Error, Result};

fn album_from_row(row: &Row) -> rusqlite::Result<Album> {
    let filter: Option<String> = row.get("filter")?;
    let filter = filter
        .map(|json| serde_json::from_str::<Filter>(&json))
        .transpose()
        .map_err(|e| rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(e)))?;
    Ok(Album { id: row.get("id")?, name: row.get("name")?, kind: row.get("kind")?, parent_id: row.get("parent_id")?, created_at: row.get("created_at")?, filter })
}

fn album_by_id(conn: &Connection, id: &str) -> Result<Option<Album>> {
    Ok(conn.query_row("SELECT id, name, kind, parent_id, created_at, filter FROM albums WHERE id = ?", [id], album_from_row).optional()?)
}

impl Catalog {
    /// Every album, collection and smart collection, by name.
    pub fn albums(&self) -> Result<Vec<Album>> {
        self.read(|conn| {
            let mut statement = conn.prepare("SELECT id, name, kind, parent_id, created_at, filter FROM albums ORDER BY pe_lower(name), id")?;
            let albums = statement.query_map([], album_from_row)?.collect::<rusqlite::Result<_>>()?;
            Ok(albums)
        })
    }

    pub fn album(&self, id: &str) -> Result<Option<Album>> {
        self.read(|conn| album_by_id(conn, id))
    }

    /// Creates an album (`filter: None`) or a smart collection (`kind` Smart with a filter).
    pub fn create_album(&self, name: &str, kind: AlbumKind, parent_id: Option<&str>, filter: Option<Filter>) -> Result<Album> {
        let id = self.read(|conn| new_id(conn))?;
        let album = Album { id, name: name.to_string(), kind, parent_id: parent_id.map(str::to_string), created_at: now_ms(), filter };
        self.save_album(&album)?;
        Ok(album)
    }

    /// Inserts or updates an album by its id (keeping ids, as a moved web catalogue needs).
    pub fn save_album(&self, album: &Album) -> Result<()> {
        let name = album.name.trim();
        if name.is_empty() {
            return Err(Error::InvalidInput("an album needs a name".into()));
        }
        if (album.kind == AlbumKind::Smart) != album.filter.is_some() {
            return Err(Error::InvalidInput("smart collections, and only they, have a filter".into()));
        }
        let filter = album.filter.as_ref().map(|filter| serde_json::to_string(filter).map_err(|e| Error::InvalidInput(e.to_string()))).transpose()?;
        self.write(|tx| {
            tx.execute(
                "INSERT INTO albums (id, name, kind, parent_id, created_at, filter) VALUES (?1, ?2, ?3, ?4, ?5, ?6) \
                 ON CONFLICT (id) DO UPDATE SET name = ?2, kind = ?3, parent_id = ?4, filter = ?6",
                rusqlite::params![album.id, name, album.kind, album.parent_id, album.created_at, filter],
            )
            .map_err(|e| match e.sqlite_error_code() {
                Some(rusqlite::ErrorCode::ConstraintViolation) => Error::InvalidInput(format!("album {}: unknown parent or kind change", album.id)),
                _ => e.into(),
            })?;
            if album.kind != AlbumKind::Album {
                tx.execute("DELETE FROM album_photos WHERE album_id = ?", [&album.id])?;
            }
            // Compiling expands the smart collections it refers to, which refuses a cycle.
            filter::compile(&Filter::Album { id: album.id.clone() }, tx)?;
            Ok(())
        })
    }

    /// Deletes an album; its photos stay in the catalogue. Child albums move to the top level.
    pub fn delete_album(&self, id: &str) -> Result<()> {
        self.write(|tx| {
            if tx.execute("DELETE FROM albums WHERE id = ?", [id])? == 0 {
                return Err(Error::NotFound(format!("album {id}")));
            }
            Ok(())
        })
    }

    /// Adds photos to an album; returns how many were not in it yet.
    pub fn add_to_album(&self, album_id: &str, ids: &[String]) -> Result<usize> {
        self.write(|tx| {
            let kind: AlbumKind = tx
                .query_row("SELECT kind FROM albums WHERE id = ?", [album_id], |row| row.get(0))
                .optional()?
                .ok_or_else(|| Error::NotFound(format!("album {album_id}")))?;
            if kind != AlbumKind::Album {
                return Err(Error::InvalidInput(format!("photos can only be added to an album, not a {}", kind.as_str())));
            }
            Ok(tx.execute(
                "INSERT OR IGNORE INTO album_photos (album_id, photo_pk) SELECT ?, pk FROM photos WHERE id IN (SELECT value FROM json_each(?))",
                rusqlite::params![album_id, ids_json(ids)],
            )?)
        })
    }

    pub fn remove_from_album(&self, album_id: &str, ids: &[String]) -> Result<usize> {
        self.write(|tx| {
            Ok(tx.execute(
                "DELETE FROM album_photos WHERE album_id = ? AND photo_pk IN (SELECT pk FROM photos WHERE id IN (SELECT value FROM json_each(?)))",
                rusqlite::params![album_id, ids_json(ids)],
            )?)
        })
    }
}
