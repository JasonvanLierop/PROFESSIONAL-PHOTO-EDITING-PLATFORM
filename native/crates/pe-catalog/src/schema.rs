//! The database schema and its migrations, numbered by SQLite's `user_version`.
//!
//! Entry `i` of [`MIGRATIONS`] upgrades a catalogue from version `i` to `i + 1`, each in its own
//! transaction. A released entry is never edited: changes go into a new entry, so every older
//! catalogue upgrades step by step to the same schema as a new one (the tests check this).

use rusqlite::{Connection, TransactionBehavior};

use crate::{Error, Result};

/// Marks a SQLite file as a photo catalogue ("PECA"), so another app's database is refused.
pub(crate) const APPLICATION_ID: i32 = 0x5045_4341;

pub(crate) const MIGRATIONS: &[&str] = &[V1];

/// Brings the catalogue to the newest schema.
pub(crate) fn migrate(conn: &mut Connection) -> Result<()> {
    run(conn, MIGRATIONS)
}

fn run(conn: &mut Connection, migrations: &[&str]) -> Result<()> {
    let version: i64 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    let application_id: i32 = conn.pragma_query_value(None, "application_id", |row| row.get(0))?;
    let supported = migrations.len() as i64;
    if version < 0 || (application_id != APPLICATION_ID && application_id != 0) {
        return Err(Error::Corrupt("this database is not a photo catalogue".into()));
    }
    if version == 0 {
        let objects: i64 = conn.query_row("SELECT count(*) FROM sqlite_schema", [], |row| row.get(0))?;
        if objects > 0 {
            return Err(Error::Corrupt("this database is not a photo catalogue (it already holds other tables)".into()));
        }
    }
    if version > supported {
        return Err(Error::NewerSchema { found: version, supported });
    }
    for (index, sql) in migrations.iter().enumerate().skip(version as usize) {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute_batch(sql)?;
        tx.pragma_update(None, "user_version", index as i64 + 1)?;
        tx.pragma_update(None, "application_id", APPLICATION_ID)?;
        tx.commit()?;
    }
    Ok(())
}

const V1: &str = r#"
-- Originals on disk. Several photos (virtual copies) can share one file.
CREATE TABLE files (
    id            INTEGER PRIMARY KEY,
    path          TEXT NOT NULL UNIQUE,
    size          INTEGER NOT NULL,
    modified_ms   INTEGER NOT NULL,
    quick_hash    TEXT NOT NULL,
    kind          TEXT NOT NULL CHECK (kind IN ('jpeg', 'png', 'webp', 'tiff', 'raw')),
    raw_format    TEXT,
    mime_type     TEXT NOT NULL,
    missing       INTEGER NOT NULL DEFAULT 0,
    -- BLAKE3 of the sidecar as this catalogue last wrote or read it (NULL: none known).
    sidecar_hash  TEXT,
    -- Changes to the sidecar's content since it was last written (a counter, so a change made
    -- while the sidecar is being written is not lost).
    sidecar_dirty INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX files_by_content ON files (size, quick_hash);
CREATE INDEX files_sidecar_dirty ON files (id) WHERE sidecar_dirty > 0;

-- Catalogue entries. `pk` is the internal key; `id` is the app's (UUID) id.
CREATE TABLE photos (
    pk                INTEGER PRIMARY KEY,
    id                TEXT NOT NULL UNIQUE,
    file_id           INTEGER NOT NULL REFERENCES files (id),
    master_pk         INTEGER REFERENCES photos (pk) ON DELETE SET NULL,
    copy_name         TEXT,
    file_name         TEXT NOT NULL,
    folder            TEXT NOT NULL DEFAULT '',
    imported_at       INTEGER NOT NULL,
    -- capture_date, or the import time as local wall-clock time: what date filters and sorting use.
    capture_time      INTEGER NOT NULL,
    width             INTEGER NOT NULL DEFAULT 0,
    height            INTEGER NOT NULL DEFAULT 0,
    rating            INTEGER NOT NULL DEFAULT 0 CHECK (rating BETWEEN 0 AND 5),
    flag              TEXT CHECK (flag IN ('pick', 'reject')),
    color_label       TEXT CHECK (color_label IN ('red', 'yellow', 'green', 'blue', 'purple')),
    favorite          INTEGER NOT NULL DEFAULT 0,
    stack_id          TEXT,
    stack_top         INTEGER NOT NULL DEFAULT 0,
    deleted_at        INTEGER,
    scene_linear      INTEGER NOT NULL DEFAULT 0,
    ai_labels_version INTEGER,
    make              TEXT,
    model             TEXT,
    camera            TEXT,
    lens              TEXT,
    iso               REAL,
    aperture          REAL,
    shutter           REAL,
    focal_length      REAL,
    capture_date      INTEGER,
    exif_width        INTEGER,
    exif_height       INTEGER,
    orientation       INTEGER,
    software          TEXT,
    artist            TEXT,
    copyright         TEXT,
    gps_latitude      REAL,
    gps_longitude     REAL,
    title             TEXT,
    caption           TEXT
);
CREATE INDEX photos_by_file ON photos (file_id);
CREATE INDEX photos_by_capture ON photos (capture_time);
CREATE INDEX photos_by_import ON photos (imported_at);
CREATE INDEX photos_by_folder ON photos (folder);
CREATE INDEX photos_by_stack ON photos (stack_id) WHERE stack_id IS NOT NULL;
CREATE INDEX photos_by_master ON photos (master_pk) WHERE master_pk IS NOT NULL;

CREATE TABLE keywords (
    id   INTEGER PRIMARY KEY,
    name TEXT NOT NULL UNIQUE
);
-- source 0: the user's keywords (in order); source 1: AI content labels.
CREATE TABLE photo_keywords (
    photo_pk   INTEGER NOT NULL REFERENCES photos (pk) ON DELETE CASCADE,
    source     INTEGER NOT NULL CHECK (source IN (0, 1)),
    keyword_id INTEGER NOT NULL REFERENCES keywords (id),
    position   INTEGER NOT NULL,
    PRIMARY KEY (photo_pk, source, keyword_id)
) WITHOUT ROWID;
CREATE INDEX photo_keywords_by_keyword ON photo_keywords (keyword_id);

CREATE TABLE albums (
    id         TEXT PRIMARY KEY,
    name       TEXT NOT NULL,
    kind       TEXT NOT NULL CHECK (kind IN ('album', 'collection', 'smart')),
    parent_id  TEXT REFERENCES albums (id) ON DELETE SET NULL,
    created_at INTEGER NOT NULL,
    -- Smart collections: the filter as JSON (crate::Filter).
    filter     TEXT,
    CHECK ((kind = 'smart') = (filter IS NOT NULL))
);
CREATE TABLE album_photos (
    album_id TEXT NOT NULL REFERENCES albums (id) ON DELETE CASCADE,
    photo_pk INTEGER NOT NULL REFERENCES photos (pk) ON DELETE CASCADE,
    PRIMARY KEY (album_id, photo_pk)
) WITHOUT ROWID;
CREATE INDEX album_photos_by_photo ON album_photos (photo_pk);

-- The current develop settings (pep-edit `settings` JSON) of photos that have an edit.
CREATE TABLE edits (
    photo_pk    INTEGER PRIMARY KEY REFERENCES photos (pk) ON DELETE CASCADE,
    settings    TEXT NOT NULL,
    -- The history entry `settings` belongs to.
    history_seq INTEGER NOT NULL,
    -- `settings` differ from develop_defaults (kept current by the catalogue).
    edited      INTEGER NOT NULL DEFAULT 0,
    updated_at  INTEGER NOT NULL
);
-- Undo history: the oldest entry holds full settings, every later one the change from the
-- entry before it (patch.rs).
CREATE TABLE edit_history (
    photo_pk   INTEGER NOT NULL REFERENCES edits (photo_pk) ON DELETE CASCADE,
    seq        INTEGER NOT NULL,
    label      TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    settings   TEXT,
    patch      TEXT,
    PRIMARY KEY (photo_pk, seq),
    CHECK ((settings IS NULL) <> (patch IS NULL))
) WITHOUT ROWID;
CREATE TABLE snapshots (
    photo_pk   INTEGER NOT NULL REFERENCES edits (photo_pk) ON DELETE CASCADE,
    id         TEXT NOT NULL,
    name       TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    settings   TEXT NOT NULL,
    PRIMARY KEY (photo_pk, id)
) WITHOUT ROWID;
-- The settings a fresh import gets (`defaultSettingsFor` in the app), for RAW and other photos:
-- the start of every history, and what `edits.edited` compares with.
CREATE TABLE develop_defaults (
    raw      INTEGER PRIMARY KEY CHECK (raw IN (0, 1)),
    settings TEXT NOT NULL
);

-- App data that lived in the web catalogue's key/value store (export presets, workspaces, …).
CREATE TABLE kv (
    key        TEXT PRIMARY KEY,
    value      TEXT NOT NULL,
    updated_at INTEGER NOT NULL
) WITHOUT ROWID;

-- Full-text search; rowid = photos.pk. Kept current by the triggers below.
CREATE VIRTUAL TABLE photos_fts USING fts5 (
    file_name, title, caption, keywords, camera, lens, folder, copy_name,
    tokenize = 'unicode61 remove_diacritics 2'
);

CREATE TRIGGER photos_fts_insert AFTER INSERT ON photos BEGIN
    INSERT INTO photos_fts (rowid, file_name, title, caption, keywords, camera, lens, folder, copy_name)
    VALUES (NEW.pk, NEW.file_name, NEW.title, NEW.caption, '', NEW.camera, NEW.lens, NEW.folder, NEW.copy_name);
END;
CREATE TRIGGER photos_fts_update AFTER UPDATE OF file_name, title, caption, camera, lens, folder, copy_name ON photos BEGIN
    UPDATE photos_fts SET file_name = NEW.file_name, title = NEW.title, caption = NEW.caption, camera = NEW.camera,
        lens = NEW.lens, folder = NEW.folder, copy_name = NEW.copy_name
    WHERE rowid = NEW.pk;
END;
CREATE TRIGGER photos_fts_delete AFTER DELETE ON photos BEGIN
    DELETE FROM photos_fts WHERE rowid = OLD.pk;
END;
CREATE TRIGGER photo_keywords_fts_insert AFTER INSERT ON photo_keywords BEGIN
    UPDATE photos_fts SET keywords = (
        SELECT group_concat(k.name, ' ') FROM photo_keywords pk JOIN keywords k ON k.id = pk.keyword_id WHERE pk.photo_pk = NEW.photo_pk
    ) WHERE rowid = NEW.photo_pk;
END;
CREATE TRIGGER photo_keywords_fts_delete AFTER DELETE ON photo_keywords BEGIN
    UPDATE photos_fts SET keywords = coalesce((
        SELECT group_concat(k.name, ' ') FROM photo_keywords pk JOIN keywords k ON k.id = pk.keyword_id WHERE pk.photo_pk = OLD.photo_pk
    ), '') WHERE rowid = OLD.photo_pk;
END;

-- Changes that a file's sidecar holds mark the file, so the sidecar is written again.
CREATE TRIGGER photos_sidecar_update
AFTER UPDATE OF file_name, rating, flag, color_label, favorite, title, caption, artist, copyright, copy_name ON photos BEGIN
    UPDATE files SET sidecar_dirty = sidecar_dirty + 1 WHERE id = NEW.file_id;
END;
CREATE TRIGGER photos_sidecar_copy AFTER INSERT ON photos WHEN NEW.master_pk IS NOT NULL BEGIN
    UPDATE files SET sidecar_dirty = sidecar_dirty + 1 WHERE id = NEW.file_id;
END;
CREATE TRIGGER photos_sidecar_delete AFTER DELETE ON photos BEGIN
    UPDATE files SET sidecar_dirty = sidecar_dirty + 1 WHERE id = OLD.file_id;
END;
CREATE TRIGGER photo_keywords_sidecar_insert AFTER INSERT ON photo_keywords WHEN NEW.source = 0 BEGIN
    UPDATE files SET sidecar_dirty = sidecar_dirty + 1 WHERE id = (SELECT file_id FROM photos WHERE pk = NEW.photo_pk);
END;
CREATE TRIGGER photo_keywords_sidecar_delete AFTER DELETE ON photo_keywords WHEN OLD.source = 0 BEGIN
    UPDATE files SET sidecar_dirty = sidecar_dirty + 1 WHERE id = (SELECT file_id FROM photos WHERE pk = OLD.photo_pk);
END;
CREATE TRIGGER edits_sidecar_update AFTER UPDATE OF settings ON edits BEGIN
    UPDATE files SET sidecar_dirty = sidecar_dirty + 1 WHERE id = (SELECT file_id FROM photos WHERE pk = NEW.photo_pk);
END;
CREATE TRIGGER snapshots_sidecar_insert AFTER INSERT ON snapshots BEGIN
    UPDATE files SET sidecar_dirty = sidecar_dirty + 1 WHERE id = (SELECT file_id FROM photos WHERE pk = NEW.photo_pk);
END;
CREATE TRIGGER snapshots_sidecar_update AFTER UPDATE ON snapshots BEGIN
    UPDATE files SET sidecar_dirty = sidecar_dirty + 1 WHERE id = (SELECT file_id FROM photos WHERE pk = NEW.photo_pk);
END;
CREATE TRIGGER snapshots_sidecar_delete AFTER DELETE ON snapshots BEGIN
    UPDATE files SET sidecar_dirty = sidecar_dirty + 1 WHERE id = (SELECT file_id FROM photos WHERE pk = OLD.photo_pk);
END;
"#;

#[cfg(test)]
mod tests {
    use super::*;

    fn schema_of(conn: &Connection) -> Vec<(String, String)> {
        let mut statement = conn.prepare("SELECT name, coalesce(sql, '') FROM sqlite_schema ORDER BY name").unwrap();
        statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?))).unwrap().map(|row| row.unwrap()).collect()
    }

    fn version_of(conn: &Connection) -> i64 {
        conn.pragma_query_value(None, "user_version", |row| row.get(0)).unwrap()
    }

    #[test]
    fn every_older_version_upgrades_to_the_schema_of_a_new_catalogue() {
        let mut fresh = Connection::open_in_memory().unwrap();
        migrate(&mut fresh).unwrap();
        assert_eq!(version_of(&fresh), MIGRATIONS.len() as i64);
        for start in 0..=MIGRATIONS.len() {
            let mut conn = Connection::open_in_memory().unwrap();
            run(&mut conn, &MIGRATIONS[..start]).unwrap();
            assert_eq!(version_of(&conn), start as i64);
            migrate(&mut conn).unwrap();
            assert_eq!(schema_of(&conn), schema_of(&fresh), "upgrading from version {start}");
            // Running again changes nothing.
            migrate(&mut conn).unwrap();
            assert_eq!(version_of(&conn), MIGRATIONS.len() as i64);
        }
    }

    #[test]
    fn upgrades_step_by_step_and_keeps_data() {
        let steps = [
            "CREATE TABLE t (a INTEGER); INSERT INTO t VALUES (1), (2);",
            "ALTER TABLE t ADD COLUMN b TEXT NOT NULL DEFAULT 'x'; UPDATE t SET b = 'y' WHERE a = 2;",
        ];
        let mut conn = Connection::open_in_memory().unwrap();
        run(&mut conn, &steps[..1]).unwrap();
        run(&mut conn, &steps).unwrap();
        assert_eq!(version_of(&conn), 2);
        let rows: Vec<(i64, String)> = conn.prepare("SELECT a, b FROM t ORDER BY a").unwrap().query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().map(|r| r.unwrap()).collect();
        assert_eq!(rows, [(1, "x".to_string()), (2, "y".to_string())]);
    }

    #[test]
    fn a_failing_migration_leaves_the_previous_version_intact() {
        let steps = ["CREATE TABLE t (a INTEGER);", "CREATE TABLE u (b INTEGER); CREATE TABLE t (oops);"];
        let mut conn = Connection::open_in_memory().unwrap();
        assert!(run(&mut conn, &steps).is_err());
        assert_eq!(version_of(&conn), 1);
        let tables: i64 = conn.query_row("SELECT count(*) FROM sqlite_schema WHERE name = 'u'", [], |r| r.get(0)).unwrap();
        assert_eq!(tables, 0, "the failed step was rolled back as a whole");
    }

    #[test]
    fn refuses_newer_and_foreign_databases() {
        let mut newer = Connection::open_in_memory().unwrap();
        migrate(&mut newer).unwrap();
        newer.pragma_update(None, "user_version", MIGRATIONS.len() as i64 + 1).unwrap();
        assert!(matches!(migrate(&mut newer), Err(Error::NewerSchema { .. })));

        let mut foreign = Connection::open_in_memory().unwrap();
        foreign.execute_batch("CREATE TABLE notes (text TEXT);").unwrap();
        assert!(matches!(migrate(&mut foreign), Err(Error::Corrupt(_))));

        let mut other_app = Connection::open_in_memory().unwrap();
        other_app.pragma_update(None, "application_id", 42).unwrap();
        assert!(matches!(migrate(&mut other_app), Err(Error::Corrupt(_))));
    }
}
