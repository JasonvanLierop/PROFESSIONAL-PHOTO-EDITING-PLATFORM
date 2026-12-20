use std::fmt;
use std::io;
use std::path::PathBuf;

use rusqlite::ErrorCode;

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Debug)]
pub enum Error {
    /// The catalogue file is not a SQLite database, or its contents are damaged.
    Corrupt(String),
    /// The catalogue was written by a newer version of the app; it is left untouched.
    NewerSchema { found: i64, supported: i64 },
    /// No photo, album, snapshot or history entry with this id.
    NotFound(String),
    /// The caller passed something the catalogue refuses (bad JSON, a rating of 9, …).
    InvalidInput(String),
    /// A sidecar exists that the catalogue did not write (or that changed since); it is never
    /// overwritten without `force`.
    SidecarConflict(PathBuf),
    Io { path: PathBuf, source: io::Error },
    Sqlite(rusqlite::Error),
}

impl Error {
    pub(crate) fn io(path: impl Into<PathBuf>, source: io::Error) -> Error {
        Error::Io { path: path.into(), source }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Corrupt(e) => write!(f, "the catalogue is damaged: {e}"),
            Error::NewerSchema { found, supported } => {
                write!(f, "the catalogue was made by a newer version of the app (schema {found}, this app knows up to {supported})")
            }
            Error::NotFound(what) => write!(f, "not found: {what}"),
            Error::InvalidInput(e) => write!(f, "invalid input: {e}"),
            Error::SidecarConflict(path) => write!(f, "{} was changed outside this catalogue; it is not overwritten", path.display()),
            Error::Io { path, source } => write!(f, "{}: {source}", path.display()),
            Error::Sqlite(e) => write!(f, "database error: {e}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Io { source, .. } => Some(source),
            Error::Sqlite(e) => Some(e),
            _ => None,
        }
    }
}

impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Error {
        match e.sqlite_error_code() {
            Some(ErrorCode::NotADatabase | ErrorCode::DatabaseCorrupt) => Error::Corrupt(e.to_string()),
            _ => Error::Sqlite(e),
        }
    }
}
