//! Helpers shared by the integration tests: temporary folders, synthetic photo files and a
//! catalogue with develop defaults.

#![allow(dead_code)] // Each test file uses a different part.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use pe_catalog::Catalog;
use serde_json::{json, Value};

/// A folder under the system's temp folder, removed again when dropped.
pub struct TempDir(PathBuf);

impl TempDir {
    pub fn new(name: &str) -> TempDir {
        static COUNTER: AtomicU32 = AtomicU32::new(0);
        let path = std::env::temp_dir().join(format!("pe-catalog-{name}-{}-{}", std::process::id(), COUNTER.fetch_add(1, Ordering::Relaxed)));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        TempDir(path)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    pub fn join(&self, part: impl AsRef<Path>) -> PathBuf {
        self.0.join(part)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Writes `bytes` to `path`, creating its folders.
pub fn write(path: &Path, bytes: &[u8]) -> PathBuf {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
    path.to_path_buf()
}

/// A file that passes as a JPEG (by its first bytes), with content unique to `seed`.
pub fn jpeg(path: &Path, seed: u32) -> PathBuf {
    let mut bytes = vec![0xff, 0xd8, 0xff, 0xe0];
    bytes.extend(seed.to_le_bytes());
    bytes.resize(3000, (seed % 251) as u8);
    write(path, &bytes)
}

/// A file that passes as a Canon CR3 (by its first bytes), with content unique to `seed`.
pub fn cr3(path: &Path, seed: u32) -> PathBuf {
    let mut bytes = b"\x00\x00\x00\x18ftypcrx ".to_vec();
    bytes.extend(seed.to_le_bytes());
    bytes.resize(5000, (seed % 251) as u8);
    write(path, &bytes)
}

/// Stand-ins for `defaultSettingsFor(isRaw)`: RAW files get sharpening 40, others 0.
pub fn default_settings(raw: bool) -> Value {
    json!({
        "light": { "exposure": 0, "contrast": 0 },
        "color": { "vibrance": 0 },
        "detail": { "sharpening": { "amount": if raw { 40 } else { 0 } } },
        "masks": []
    })
}

/// A catalogue in `dir` with the develop defaults set.
pub fn catalog(dir: &TempDir) -> Catalog {
    let catalog = Catalog::open(dir.join("catalog.pecatalog")).unwrap();
    catalog.set_develop_defaults(&default_settings(true), &default_settings(false)).unwrap();
    catalog
}

/// `settings` with one value changed, e.g. `with(&s, "/light/exposure", json!(1))`.
pub fn with(settings: &Value, pointer: &str, value: Value) -> Value {
    let mut changed = settings.clone();
    *changed.pointer_mut(pointer).unwrap() = value;
    changed
}

pub fn ids(photos: &[pe_catalog::Photo]) -> Vec<String> {
    photos.iter().map(|photo| photo.id.clone()).collect()
}

pub fn no_progress(_: &pe_catalog::ImportProgress) {}
