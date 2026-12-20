//! App data kept with the catalogue (export and import presets, workspaces, …): the web
//! catalogue's key/value store (`getValue`, `setValue`, `updateValue` in repository.ts).

use rusqlite::OptionalExtension;
use serde_json::Value;

use crate::{now_ms, Catalog, Error, Result};

fn parse(key: &str, text: &str) -> Result<Value> {
    serde_json::from_str(text).map_err(|e| Error::Corrupt(format!("stored value {key}: {e}")))
}

impl Catalog {
    pub fn value(&self, key: &str) -> Result<Option<Value>> {
        self.read(|conn| {
            let text: Option<String> = conn.query_row("SELECT value FROM kv WHERE key = ?", [key], |row| row.get(0)).optional()?;
            text.map(|text| parse(key, &text)).transpose()
        })
    }

    pub fn set_value(&self, key: &str, value: &Value) -> Result<()> {
        self.write(|tx| {
            tx.execute("INSERT OR REPLACE INTO kv (key, value, updated_at) VALUES (?, ?, ?)", rusqlite::params![key, value.to_string(), now_ms()])?;
            Ok(())
        })
    }

    /// Reads, changes and writes one value in a single transaction, so a change made meanwhile
    /// is built on instead of overwritten. Returns the written value.
    pub fn update_value(&self, key: &str, change: impl FnOnce(Option<Value>) -> Value) -> Result<Value> {
        self.write(|tx| {
            let text: Option<String> = tx.query_row("SELECT value FROM kv WHERE key = ?", [key], |row| row.get(0)).optional()?;
            let value = change(text.map(|text| parse(key, &text)).transpose()?);
            tx.execute("INSERT OR REPLACE INTO kv (key, value, updated_at) VALUES (?, ?, ?)", rusqlite::params![key, value.to_string(), now_ms()])?;
            Ok(value)
        })
    }
}
