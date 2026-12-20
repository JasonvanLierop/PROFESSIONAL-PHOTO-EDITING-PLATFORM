//! The local photo catalogue: SQLite instead of the web app's IndexedDB (src/modules/catalog).
//!
//! - Originals stay where they are; the catalogue stores their path, size, modification time
//!   and a content hash ([`quick_hash`]), so moved files can be found again
//!   ([`Catalog::relink_folder`]).
//! - Import walks folders, is idempotent and reports every file ([`Catalog::import`]).
//! - Ratings, flags, labels, keywords, albums and smart collections live in SQL; filters are a
//!   typed tree ([`Filter`]) compiled to parameterised SQL, and text search uses FTS5.
//! - Edits keep the develop settings (pep-edit JSON) and a bounded undo history stored as
//!   changes (patch.rs); each original gets a `.pepedit` sidecar file next to it
//!   ([`Catalog::write_sidecars`]).
//!
//! [`Catalog`] is `Send + Sync`: one writer connection behind a mutex and a small pool of
//! read-only connections, with the database in WAL mode so reads never wait for a write. Every
//! method blocks, so an async caller (a Tauri command) runs it on a blocking thread pool.
//!
//! Design notes and the mapping from the web catalogue: docs/CATALOG.md.

mod albums;
mod edits;
mod error;
mod file_type;
mod filter;
mod hash;
mod import;
mod kv;
mod model;
mod patch;
mod photos;
mod query;
mod relink;
mod schema;
mod sidecar;

use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rusqlite::functions::FunctionFlags;
use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags, Transaction, TransactionBehavior};

pub use edits::{EditDocument, EditState, HistoryEntry, HistoryItem, Snapshot, SnapshotInfo, EDIT_FORMAT, EDIT_VERSION, MAX_HISTORY};
pub use error::{Error, Result};
pub use file_type::{detect_file_type, is_supported_extension, FileType, SUPPORTED_EXTENSIONS};
pub use filter::{Filter, NumberField, NumberOp, TextField, TextOp};
pub use import::{FileInfo, ImportFailure, ImportOptions, ImportProgress, ImportReport, ImportWarning, MetadataReader};
pub use model::{Album, AlbumKind, ColorLabel, FileKind, Gps, KeywordCount, MetadataPatch, Photo, PhotoMetadata, PhotoRecord, PickFlag, RawFormat};
pub use query::{PhotoQuery, SortKey};
pub use relink::{MissingFile, RelinkReport};
pub use hash::{quick_hash, SAMPLE_BYTES};
pub use sidecar::{sidecar_path, SidecarOutcome, SidecarStatus, SIDECAR_EXTENSION, SIDECAR_FORMAT, SIDECAR_VERSION};

/// Read-only connections kept open for reuse.
const IDLE_READERS: usize = 4;
/// How long a statement waits for a lock held by another connection before failing.
const BUSY_TIMEOUT: Duration = Duration::from_secs(5);

/// A catalogue file. See the crate documentation for the threading model.
pub struct Catalog {
    path: PathBuf,
    writer: Mutex<Connection>,
    readers: Mutex<Vec<Connection>>,
    /// Held while a sidecar file is written (sidecar.rs).
    sidecar_lock: Mutex<()>,
}

impl Catalog {
    /// Opens the catalogue at `path`, creating it or upgrading its schema as needed.
    pub fn open(path: impl AsRef<Path>) -> Result<Catalog> {
        let path = path.as_ref().to_path_buf();
        let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let mut conn = Connection::open_with_flags(&path, flags)?;
        configure(&conn)?;
        let mode: String = conn.pragma_update_and_check(None, "journal_mode", "wal", |row| row.get(0))?;
        if !mode.eq_ignore_ascii_case("wal") {
            return Err(Error::InvalidInput(format!("{} cannot use write-ahead logging (journal mode {mode})", path.display())));
        }
        // Safe with WAL: a power cut can lose the last commits, never the database.
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        schema::migrate(&mut conn)?;
        Ok(Catalog { path, writer: Mutex::new(conn), readers: Mutex::new(Vec::new()), sidecar_lock: Mutex::new(()) })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The schema version of this catalogue (SQLite `user_version`).
    pub fn schema_version(&self) -> Result<i64> {
        self.read(|conn| Ok(conn.pragma_query_value(None, "user_version", |row| row.get(0))?))
    }

    /// Runs `f` in a write transaction: committed when `f` succeeds, rolled back otherwise.
    /// Writes take turns; reads go on meanwhile.
    pub(crate) fn write<T>(&self, f: impl FnOnce(&Transaction) -> Result<T>) -> Result<T> {
        // A panic inside `f` rolled its transaction back while unwinding, so the connection is
        // still consistent: a poisoned lock is safe to take over.
        let mut conn = self.writer.lock().unwrap_or_else(PoisonError::into_inner);
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let value = f(&tx)?;
        tx.commit()?;
        Ok(value)
    }

    /// Runs `f` on one consistent snapshot of the catalogue, on a read-only connection.
    pub(crate) fn read<T>(&self, f: impl FnOnce(&Transaction) -> Result<T>) -> Result<T> {
        let idle = self.readers.lock().unwrap_or_else(PoisonError::into_inner).pop();
        let mut conn = match idle {
            Some(conn) => conn,
            None => self.open_reader()?,
        };
        let value = {
            let tx = conn.transaction()?;
            f(&tx)
        };
        let mut readers = self.readers.lock().unwrap_or_else(PoisonError::into_inner);
        if readers.len() < IDLE_READERS {
            readers.push(conn);
        }
        value
    }

    fn open_reader(&self) -> Result<Connection> {
        let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let conn = Connection::open_with_flags(&self.path, flags)?;
        configure(&conn)?;
        Ok(conn)
    }
}

/// Runs `f` inside a savepoint of `tx`: on error only `f`'s changes are undone, so one bad item
/// never undoes the rest of a batch.
pub(crate) fn savepoint<T>(tx: &Transaction, f: impl FnOnce() -> Result<T>) -> Result<T> {
    tx.execute_batch("SAVEPOINT item")?;
    match f() {
        Ok(value) => {
            tx.execute_batch("RELEASE item")?;
            Ok(value)
        }
        Err(error) => {
            tx.execute_batch("ROLLBACK TO item; RELEASE item")?;
            Err(error)
        }
    }
}

/// Settings every connection needs, the writer's and the readers'.
fn configure(conn: &Connection) -> Result<()> {
    conn.busy_timeout(BUSY_TIMEOUT)?;
    conn.pragma_update(None, "foreign_keys", true)?;
    // Schema objects (triggers, views) may not call functions with side effects: a crafted
    // catalogue file cannot make this app do more than read and write its own tables.
    conn.pragma_update(None, "trusted_schema", false)?;
    // Unicode-aware lower case for case-insensitive filters (SQLite's lower() is ASCII-only),
    // as JavaScript's toLowerCase in the web app.
    conn.create_scalar_function("pe_lower", 1, FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC | FunctionFlags::SQLITE_INNOCUOUS, |ctx| {
        Ok(match ctx.get_raw(0) {
            ValueRef::Text(text) => Some(String::from_utf8_lossy(text).to_lowercase()),
            _ => None,
        })
    })?;
    Ok(())
}

/// Milliseconds since the Unix epoch.
pub(crate) fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

/// A random UUID v4, the id format of the web app (`createId`), from SQLite's CSPRNG.
pub(crate) fn new_id(conn: &Connection) -> Result<String> {
    let mut bytes: Vec<u8> = conn.query_row("SELECT randomblob(16)", [], |row| row.get(0))?;
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    Ok(format!("{}-{}-{}-{}-{}", &hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..]))
}
