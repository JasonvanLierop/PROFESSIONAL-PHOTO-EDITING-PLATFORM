//! The catalogue's data types. Field names and JSON shapes follow the web app's catalogue
//! (src/modules/catalog/types.ts), so the app's TypeScript can use them unchanged.

use rusqlite::types::{Assign, FromSql, FromSqlError, FromSqlResult, ToSql, ValueRef};
use serde::{Deserialize, Deserializer, Serialize};

/// An enum stored as fixed lower-case text: in SQL (TEXT columns with a CHECK) and in JSON.
macro_rules! text_enum {
    ($(#[$meta:meta])* $name:ident { $($variant:ident = $text:literal),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
        pub enum $name {
            $(#[serde(rename = $text)] $variant),+
        }

        impl $name {
            pub const ALL: &'static [$name] = &[$($name::$variant),+];

            pub fn as_str(self) -> &'static str {
                match self {
                    $($name::$variant => $text),+
                }
            }

            pub fn parse(text: &str) -> Option<$name> {
                match text {
                    $($text => Some($name::$variant),)+
                    _ => None,
                }
            }
        }

        impl ToSql for $name {
            fn to_sql(&self, assign: Assign) -> rusqlite::Result<()> {
                self.as_str().to_sql(assign)
            }
        }

        impl FromSql for $name {
            fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
                let text = value.as_str()?;
                $name::parse(text).ok_or_else(|| FromSqlError::Other(format!("unknown {} {text:?}", stringify!($name)).into()))
            }
        }
    };
}

text_enum!(
    /// Kind of an original file, detected from its content.
    FileKind { Jpeg = "jpeg", Png = "png", Webp = "webp", Tiff = "tiff", Raw = "raw" }
);

text_enum!(
    /// RAW format family (by container or extension).
    RawFormat {
        Cr2 = "cr2", Cr3 = "cr3", Arw = "arw", Nef = "nef", Dng = "dng", Raf = "raf",
        Rw2 = "rw2", Orf = "orf", Pef = "pef", Srw = "srw", Other = "other",
    }
);

text_enum!(PickFlag { Pick = "pick", Reject = "reject" });

text_enum!(ColorLabel { Red = "red", Yellow = "yellow", Green = "green", Blue = "blue", Purple = "purple" });

text_enum!(
    /// `album` holds photos, `collection` groups albums, `smart` is a saved filter.
    AlbumKind { Album = "album", Collection = "collection", Smart = "smart" }
);

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Gps {
    pub latitude: f64,
    pub longitude: f64,
}

/// Camera and descriptive metadata. Times use the app's capture-date encoding: the camera's
/// wall-clock time as if it were UTC, in milliseconds (src/lib/time.ts).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct PhotoMetadata {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub make: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lens: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub iso: Option<f64>,
    /// f-number, e.g. 2.8.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub aperture: Option<f64>,
    /// Exposure time in seconds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shutter: Option<f64>,
    /// Focal length in mm.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub focal_length: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub capture_date: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    /// EXIF orientation 1..8.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub orientation: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub software: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub artist: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub copyright: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gps: Option<Gps>,
    /// The user's keywords, in order (AI labels are separate: [`Photo::ai_labels`]).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub keywords: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub caption: Option<String>,
}

impl PhotoMetadata {
    /// The camera's display name: the model, prefixed by the make unless the model already
    /// starts with it ("Canon EOS R5", "SONY ILCE-7M4"). Same rule as `cameraName` in query.ts.
    pub fn camera_name(&self) -> Option<String> {
        let make = self.make.as_deref().unwrap_or("").trim();
        let model = self.model.as_deref().unwrap_or("").trim();
        let name = if model.to_lowercase().starts_with(&make.to_lowercase()) { model.to_string() } else { format!("{make} {model}").trim().to_string() };
        (!name.is_empty()).then_some(name)
    }
}

/// One catalogue entry. Several entries can share an original file (virtual copies).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Photo {
    pub id: String,
    /// The catalogue name; renaming changes only this, never the file on disk.
    pub file_name: String,
    /// Where the original is on disk.
    pub path: String,
    pub kind: FileKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub raw_format: Option<RawFormat>,
    pub mime_type: String,
    pub file_size: u64,
    /// Content hash of the original (see `hash.rs`), used to find moved files and duplicates.
    pub hash: String,
    pub imported_at: i64,
    /// Folder path shown in the library, e.g. "2024/Wedding" (the file's folder, relative to the
    /// parent of the imported folder).
    pub folder: String,
    pub metadata: PhotoMetadata,
    /// Pixel size of the developed image before crop; 0 while unknown.
    pub width: u32,
    pub height: u32,
    pub rating: u8,
    pub flag: Option<PickFlag>,
    pub color_label: Option<ColorLabel>,
    pub favorite: bool,
    pub album_ids: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stack_id: Option<String>,
    pub stack_top: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub virtual_copy_of: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub copy_name: Option<String>,
    /// Set while the photo is in the trash.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deleted_at: Option<i64>,
    pub ai_labels: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ai_labels_version: Option<u32>,
    /// Scene-referred linear data from RAW files (an HDR merge): developed like a RAW file.
    pub scene_linear: bool,
    /// The edit differs from the import defaults.
    pub edited: bool,
    /// The original was not found at `path` when last checked.
    pub missing: bool,
}

impl Photo {
    /// Whether the photo is developed as RAW data (`developsAsRaw` in types.ts).
    pub fn develops_as_raw(&self) -> bool {
        self.kind == FileKind::Raw || self.scene_linear
    }
}

/// The catalogue fields of a new entry; the file's own fields (path, size, hash, kind) are read
/// from the file. Used by [`crate::Catalog::add_photo`], for example when moving a web catalogue.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PhotoRecord {
    /// Keep this id (a migrated photo); a new UUID otherwise.
    pub id: Option<String>,
    /// Catalogue name; the file's name otherwise.
    pub file_name: Option<String>,
    pub folder: String,
    /// Milliseconds since the epoch; now otherwise.
    pub imported_at: Option<i64>,
    pub metadata: PhotoMetadata,
    pub width: u32,
    pub height: u32,
    pub rating: u8,
    pub flag: Option<PickFlag>,
    pub color_label: Option<ColorLabel>,
    pub favorite: bool,
    pub album_ids: Vec<String>,
    pub stack_id: Option<String>,
    pub stack_top: bool,
    pub virtual_copy_of: Option<String>,
    pub copy_name: Option<String>,
    pub deleted_at: Option<i64>,
    pub ai_labels: Vec<String>,
    pub ai_labels_version: Option<u32>,
    pub scene_linear: bool,
}

/// Changes to descriptive metadata: an absent field (`None`) is left as it is, `Some(None)`
/// (JSON `null`) clears it.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct MetadataPatch {
    #[serde(deserialize_with = "present")]
    pub title: Option<Option<String>>,
    #[serde(deserialize_with = "present")]
    pub caption: Option<Option<String>>,
    #[serde(deserialize_with = "present")]
    pub artist: Option<Option<String>>,
    #[serde(deserialize_with = "present")]
    pub copyright: Option<Option<String>>,
}

/// A field that is present in the JSON, `null` included.
fn present<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Option<String>>, D::Error> {
    Option::<String>::deserialize(deserializer).map(Some)
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Album {
    pub id: String,
    pub name: String,
    pub kind: AlbumKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<String>,
    pub created_at: i64,
    /// Smart collections only: the saved filter.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub filter: Option<crate::Filter>,
}

/// A keyword with the number of photos (outside the trash) that carry it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KeywordCount {
    pub name: String,
    pub photos: u64,
}
