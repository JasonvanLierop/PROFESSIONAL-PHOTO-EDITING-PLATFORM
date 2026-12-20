//! Edits: a photo's develop settings, its undo history and its snapshots
//! (src/modules/develop/editDocument.ts).
//!
//! Settings are the `settings` object of a pep-edit document, stored as JSON without being
//! interpreted, so every field survives, also ones this crate (or pe-develop) does not know.
//! The history keeps [`MAX_HISTORY`] steps like the web app, but stores each step as the change
//! from the step before it (patch.rs) instead of a full copy (GitHub #12).
//!
//! Two ways to use it: the catalogue runs the history ([`Catalog::commit_edit`],
//! [`Catalog::go_to_history`], snapshots), or the caller keeps a whole pep-edit document and
//! stores it ([`Catalog::put_edit_document`] / [`Catalog::edit_document`]), which is also how a
//! web catalogue's edits are moved over.

use rusqlite::{Connection, OptionalExtension, Transaction};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::patch::{self, Patch};
use crate::photos::photo_pk;
use crate::{new_id, now_ms, Catalog, Error, Result};

pub const EDIT_FORMAT: &str = "pep-edit";
pub const EDIT_VERSION: u32 = 1;
/// Undo steps kept per photo, as in the web app.
pub const MAX_HISTORY: usize = 200;
/// Largest settings object accepted, as JSON text.
const MAX_SETTINGS_BYTES: usize = 64 * 1024 * 1024;
/// Label of the first history entry (`createEditDocument`).
const IMPORT_LABEL: &str = "Import";

/// A photo's edit as the Develop module shows it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EditState {
    pub settings: Value,
    pub history: Vec<HistoryItem>,
    /// The history entry `settings` belongs to.
    pub history_index: usize,
    pub snapshots: Vec<SnapshotInfo>,
    /// The settings differ from the import defaults.
    pub edited: bool,
    pub updated_at: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryItem {
    pub label: String,
    pub timestamp: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotInfo {
    pub id: String,
    pub name: String,
    pub created_at: i64,
}

/// A pep-edit document, version 1 (`EditDocument` in editDocument.ts).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EditDocument {
    pub format: String,
    pub version: u32,
    pub photo_id: String,
    pub settings: Value,
    pub history: Vec<HistoryEntry>,
    pub history_index: usize,
    pub snapshots: Vec<Snapshot>,
    pub updated_at: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryEntry {
    pub id: String,
    pub label: String,
    pub timestamp: i64,
    pub settings: Value,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    pub id: String,
    pub name: String,
    pub created_at: i64,
    pub settings: Value,
}

/// Settings as stored: a JSON object, in serde_json's canonical form (sorted keys, shortest
/// round-tripping numbers), so equal settings are equal text.
pub(crate) fn settings_text(settings: &Value) -> Result<String> {
    if !settings.is_object() {
        return Err(Error::InvalidInput("develop settings must be a JSON object".into()));
    }
    let text = settings.to_string();
    if text.len() > MAX_SETTINGS_BYTES {
        return Err(Error::InvalidInput(format!("develop settings are larger than {} MiB", MAX_SETTINGS_BYTES >> 20)));
    }
    Ok(text)
}

pub(crate) fn parse_settings(text: &str) -> Result<Value> {
    serde_json::from_str(text).map_err(|e| Error::Corrupt(format!("stored develop settings: {e}")))
}

/// The defaults for this photo's kind (RAW or not), as stored text.
fn defaults_for(conn: &Connection, pk: i64) -> Result<String> {
    conn.prepare_cached(
        "SELECT d.settings FROM photos p JOIN files f ON f.id = p.file_id JOIN develop_defaults d ON d.raw = (f.kind = 'raw' OR p.scene_linear) WHERE p.pk = ?",
    )?
    .query_row([pk], |row| row.get(0))
    .optional()?
    .ok_or_else(|| Error::InvalidInput("the develop defaults are not set (Catalog::set_develop_defaults)".into()))
}

struct Current {
    settings: String,
    seq: i64,
}

fn current(conn: &Connection, pk: i64) -> Result<Option<Current>> {
    Ok(conn
        .prepare_cached("SELECT settings, history_seq FROM edits WHERE photo_pk = ?")?
        .query_row([pk], |row| Ok(Current { settings: row.get(0)?, seq: row.get(1)? }))
        .optional()?)
}

/// The photo's edit, starting one from the defaults (history: "Import") when it has none.
fn current_or_new(tx: &Transaction, pk: i64) -> Result<Current> {
    if let Some(current) = current(tx, pk)? {
        return Ok(current);
    }
    let settings = defaults_for(tx, pk)?;
    let now = now_ms();
    tx.execute("INSERT INTO edits (photo_pk, settings, history_seq, edited, updated_at) VALUES (?, ?, 0, 0, ?)", rusqlite::params![pk, settings, now])?;
    tx.execute("INSERT INTO edit_history (photo_pk, seq, label, created_at, settings) VALUES (?, 0, ?, ?, ?)", rusqlite::params![pk, IMPORT_LABEL, now, settings])?;
    Ok(Current { settings, seq: 0 })
}

/// Makes `settings` the current state at history entry `seq`.
fn set_current(tx: &Transaction, pk: i64, settings: &str, seq: i64) -> Result<()> {
    let edited = defaults_for(tx, pk)? != settings;
    tx.prepare_cached("UPDATE edits SET settings = ?, history_seq = ?, edited = ?, updated_at = ? WHERE photo_pk = ?")?
        .execute(rusqlite::params![settings, seq, edited, now_ms(), pk])?;
    Ok(())
}

/// Adds a history entry after the current one, dropping any redo entries, and trims the history.
pub(crate) fn commit_step(tx: &Transaction, pk: i64, settings: &Value, label: &str) -> Result<()> {
    let text = settings_text(settings)?;
    let current = current_or_new(tx, pk)?;
    let change = patch::diff(&parse_settings(&current.settings)?, settings).unwrap_or(Patch::Object { changes: Default::default(), remove: Vec::new() });
    let seq = current.seq + 1;
    tx.prepare_cached("DELETE FROM edit_history WHERE photo_pk = ? AND seq >= ?")?.execute([pk, seq])?;
    tx.prepare_cached("INSERT INTO edit_history (photo_pk, seq, label, created_at, patch) VALUES (?, ?, ?, ?, ?)")?
        .execute(rusqlite::params![pk, seq, label, now_ms(), serde_json::to_string(&change).map_err(|e| Error::InvalidInput(e.to_string()))?])?;
    set_current(tx, pk, &text, seq)?;
    trim_history(tx, pk)
}

/// Drops the oldest entries beyond [`MAX_HISTORY`]; the new oldest entry gets full settings.
fn trim_history(tx: &Transaction, pk: i64) -> Result<()> {
    loop {
        let count: usize = tx.prepare_cached("SELECT count(*) FROM edit_history WHERE photo_pk = ?")?.query_row([pk], |row| row.get(0))?;
        if count <= MAX_HISTORY {
            return Ok(());
        }
        let oldest = entries(tx, pk, 2)?;
        let [(first_seq, first), (second_seq, second)] = <[_; 2]>::try_from(oldest).map_err(|_| Error::Corrupt("edit history".into()))?;
        let mut settings = first.into_full()?;
        second.apply_to(&mut settings)?;
        tx.execute("UPDATE edit_history SET settings = ?, patch = NULL WHERE photo_pk = ? AND seq = ?", rusqlite::params![settings.to_string(), pk, second_seq])?;
        tx.execute("DELETE FROM edit_history WHERE photo_pk = ? AND seq = ?", [pk, first_seq])?;
    }
}

/// A stored history entry: full settings or a change.
enum Step {
    Full(String),
    Change(String),
}

impl Step {
    fn into_full(self) -> Result<Value> {
        match self {
            Step::Full(text) => parse_settings(&text),
            Step::Change(_) => Err(Error::Corrupt("the oldest edit history entry has no full settings".into())),
        }
    }

    fn apply_to(self, settings: &mut Value) -> Result<()> {
        match self {
            Step::Full(text) => *settings = parse_settings(&text)?,
            Step::Change(text) => patch::apply(settings, serde_json::from_str(&text).map_err(|e| Error::Corrupt(format!("edit history: {e}")))?)?,
        }
        Ok(())
    }
}

/// The first `limit` history entries (seq and stored step), oldest first.
fn entries(conn: &Connection, pk: i64, limit: i64) -> Result<Vec<(i64, Step)>> {
    let mut statement = conn.prepare_cached("SELECT seq, settings, patch FROM edit_history WHERE photo_pk = ? ORDER BY seq LIMIT ?")?;
    let rows = statement.query_map([pk, limit], |row| {
        let seq: i64 = row.get(0)?;
        let full: Option<String> = row.get(1)?;
        let change: Option<String> = row.get(2)?;
        Ok((seq, full, change))
    })?;
    rows.map(|row| {
        let (seq, full, change) = row?;
        let step = match (full, change) {
            (Some(full), _) => Step::Full(full),
            (None, Some(change)) => Step::Change(change),
            (None, None) => return Err(Error::Corrupt("empty edit history entry".into())),
        };
        Ok((seq, step))
    })
    .collect()
}

/// The settings of every history entry up to and including position `index`, oldest first.
fn replay(conn: &Connection, pk: i64, index: usize) -> Result<Vec<(i64, Value)>> {
    let mut states = Vec::with_capacity(index + 1);
    let mut settings = Value::Null;
    for (seq, step) in entries(conn, pk, index as i64 + 1)? {
        step.apply_to(&mut settings)?;
        states.push((seq, settings.clone()));
    }
    if states.len() != index + 1 {
        return Err(Error::NotFound(format!("history entry {index}")));
    }
    Ok(states)
}

fn state(conn: &Connection, pk: i64) -> Result<Option<EditState>> {
    let row = conn
        .prepare_cached("SELECT settings, history_seq, edited, updated_at FROM edits WHERE photo_pk = ?")?
        .query_row([pk], |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?, row.get(2)?, row.get(3)?)))
        .optional()?;
    let Some((settings, seq, edited, updated_at)) = row else { return Ok(None) };
    let mut history_index = 0;
    let mut history = Vec::new();
    let mut statement = conn.prepare_cached("SELECT seq, label, created_at FROM edit_history WHERE photo_pk = ? ORDER BY seq")?;
    for (index, row) in statement.query_map([pk], |row| Ok((row.get::<_, i64>(0)?, row.get(1)?, row.get(2)?)))?.enumerate() {
        let (entry_seq, label, timestamp) = row?;
        if entry_seq == seq {
            history_index = index;
        }
        history.push(HistoryItem { label, timestamp });
    }
    Ok(Some(EditState { settings: parse_settings(&settings)?, history, history_index, snapshots: snapshot_list(conn, pk)?, edited, updated_at }))
}

fn snapshot_list(conn: &Connection, pk: i64) -> Result<Vec<SnapshotInfo>> {
    let mut statement = conn.prepare_cached("SELECT id, name, created_at FROM snapshots WHERE photo_pk = ? ORDER BY created_at, id")?;
    let snapshots = statement.query_map([pk], |row| Ok(SnapshotInfo { id: row.get(0)?, name: row.get(1)?, created_at: row.get(2)? }))?.collect::<rusqlite::Result<_>>()?;
    Ok(snapshots)
}

fn state_of(tx: &Transaction, pk: i64) -> Result<EditState> {
    state(tx, pk)?.ok_or_else(|| Error::Corrupt("edit missing right after writing it".into()))
}

/// Gives a new (virtual copy) photo a copy of another photo's edit.
pub(crate) fn copy_edit(tx: &Transaction, from: i64, to: i64) -> Result<()> {
    tx.execute("INSERT INTO edits (photo_pk, settings, history_seq, edited, updated_at) SELECT ?, settings, history_seq, edited, updated_at FROM edits WHERE photo_pk = ?", [to, from])?;
    tx.execute("INSERT INTO edit_history (photo_pk, seq, label, created_at, settings, patch) SELECT ?, seq, label, created_at, settings, patch FROM edit_history WHERE photo_pk = ?", [to, from])?;
    tx.execute("INSERT INTO snapshots (photo_pk, id, name, created_at, settings) SELECT ?, id, name, created_at, settings FROM snapshots WHERE photo_pk = ?", [to, from])?;
    Ok(())
}

/// Stores a whole edit: current settings, history and snapshots, replacing what was there.
/// Of a history longer than [`MAX_HISTORY`] the newest entries are kept (and the current one).
pub(crate) fn store_document(tx: &Transaction, pk: i64, doc: &EditDocument) -> Result<()> {
    if doc.format != EDIT_FORMAT {
        return Err(Error::InvalidInput("not a pep-edit document".into()));
    }
    if doc.version == 0 || doc.version > EDIT_VERSION {
        return Err(Error::InvalidInput(format!("edit document version {} is not supported (this app reads up to {EDIT_VERSION})", doc.version)));
    }
    let settings = settings_text(&doc.settings)?;
    let start = doc.history.len().saturating_sub(MAX_HISTORY).min(doc.history_index);
    let kept = &doc.history[start..doc.history.len().min(start + MAX_HISTORY)];
    // History entries hold changes from one to the next, so the current settings must be
    // those of the current entry. Without history they become the only entry.
    let seq = match kept.get(doc.history_index - start) {
        Some(entry) if entry.settings == doc.settings => doc.history_index - start,
        None if kept.is_empty() => 0,
        _ => return Err(Error::InvalidInput("the document's settings are not those of its current history entry".into())),
    } as i64;
    tx.execute("DELETE FROM edits WHERE photo_pk = ?", [pk])?;
    tx.execute("INSERT INTO edits (photo_pk, settings, history_seq, edited, updated_at) VALUES (?, ?, ?, 0, ?)", rusqlite::params![pk, settings, seq, doc.updated_at])?;
    let mut previous: Option<&Value> = None;
    for (index, entry) in kept.iter().enumerate() {
        let (full, change) = match previous {
            None => (Some(settings_text(&entry.settings)?), None),
            Some(before) => {
                settings_text(&entry.settings)?;
                let change = patch::diff(before, &entry.settings).unwrap_or(Patch::Object { changes: Default::default(), remove: Vec::new() });
                (None, Some(serde_json::to_string(&change).map_err(|e| Error::InvalidInput(e.to_string()))?))
            }
        };
        tx.prepare_cached("INSERT INTO edit_history (photo_pk, seq, label, created_at, settings, patch) VALUES (?, ?, ?, ?, ?, ?)")?
            .execute(rusqlite::params![pk, index as i64, entry.label, entry.timestamp, full, change])?;
        previous = Some(&entry.settings);
    }
    if kept.is_empty() {
        // A document without history still gets one entry, so undo has a start.
        tx.execute("INSERT INTO edit_history (photo_pk, seq, label, created_at, settings) VALUES (?, 0, ?, ?, ?)", rusqlite::params![pk, IMPORT_LABEL, doc.updated_at, settings])?;
    }
    store_snapshots(tx, pk, &doc.snapshots)?;
    let edited = defaults_for(tx, pk)? != settings;
    tx.execute("UPDATE edits SET edited = ? WHERE photo_pk = ?", rusqlite::params![edited, pk])?;
    Ok(())
}

pub(crate) fn store_snapshots(tx: &Transaction, pk: i64, snapshots: &[Snapshot]) -> Result<()> {
    tx.execute("DELETE FROM snapshots WHERE photo_pk = ?", [pk])?;
    for snapshot in snapshots {
        let id = if snapshot.id.is_empty() { new_id(tx)? } else { snapshot.id.clone() };
        tx.prepare_cached("INSERT OR REPLACE INTO snapshots (photo_pk, id, name, created_at, settings) VALUES (?, ?, ?, ?, ?)")?
            .execute(rusqlite::params![pk, id, snapshot.name, snapshot.created_at, settings_text(&snapshot.settings)?])?;
    }
    Ok(())
}

pub(crate) fn snapshots(conn: &Connection, pk: i64) -> Result<Vec<Snapshot>> {
    let mut statement = conn.prepare_cached("SELECT id, name, created_at, settings FROM snapshots WHERE photo_pk = ? ORDER BY created_at, id")?;
    let rows = statement.query_map([pk], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get::<_, String>(3)?)))?;
    rows.map(|row| {
        let (id, name, created_at, settings) = row?;
        Ok(Snapshot { id, name, created_at, settings: parse_settings(&settings)? })
    })
    .collect()
}

/// Current settings and last change of a photo's edit, if it has one.
pub(crate) fn current_settings(conn: &Connection, pk: i64) -> Result<Option<(Value, i64)>> {
    let row: Option<(String, i64)> =
        conn.prepare_cached("SELECT settings, updated_at FROM edits WHERE photo_pk = ?")?.query_row([pk], |row| Ok((row.get(0)?, row.get(1)?))).optional()?;
    row.map(|(settings, updated_at)| Ok((parse_settings(&settings)?, updated_at))).transpose()
}

impl Catalog {
    /// Stores the settings a fresh import gets, for RAW (and scene-linear) photos and for others
    /// (`defaultSettingsFor` in the app). Every history starts from them and `edited` compares
    /// with them, so the app sets them once at start; when they change, `edited` is recomputed.
    pub fn set_develop_defaults(&self, raw: &Value, other: &Value) -> Result<()> {
        let raw = settings_text(raw)?;
        let other = settings_text(other)?;
        self.write(|tx| {
            for (is_raw, settings) in [(true, &raw), (false, &other)] {
                let changed = tx.execute(
                    "INSERT INTO develop_defaults (raw, settings) VALUES (?1, ?2) ON CONFLICT (raw) DO UPDATE SET settings = ?2 WHERE settings <> ?2",
                    rusqlite::params![is_raw, settings],
                )?;
                if changed > 0 {
                    tx.execute(
                        "UPDATE edits SET edited = (settings <> ?) WHERE photo_pk IN \
                         (SELECT p.pk FROM photos p JOIN files f ON f.id = p.file_id WHERE (f.kind = 'raw' OR p.scene_linear) = ?)",
                        rusqlite::params![settings, is_raw],
                    )?;
                }
            }
            Ok(())
        })
    }

    /// The photo's edit; `None` when it has none yet (it develops with the defaults).
    pub fn edit(&self, id: &str) -> Result<Option<EditState>> {
        self.read(|conn| state(conn, photo_pk(conn, id)?))
    }

    /// Records new settings under `label` ("Exposure"), after the current history entry; any
    /// entries that could be redone are dropped (`commitEdit`).
    pub fn commit_edit(&self, id: &str, settings: &Value, label: &str) -> Result<EditState> {
        self.write(|tx| {
            let pk = photo_pk(tx, id)?;
            commit_step(tx, pk, settings, label)?;
            state_of(tx, pk)
        })
    }

    /// Moves to a history entry (0 is the oldest): clicking it in the History panel.
    pub fn go_to_history(&self, id: &str, index: usize) -> Result<EditState> {
        self.write(|tx| {
            let pk = photo_pk(tx, id)?;
            let (seq, settings) = replay(tx, pk, index)?.pop().ok_or_else(|| Error::NotFound(format!("history entry {index}")))?;
            set_current(tx, pk, &settings.to_string(), seq)?;
            state_of(tx, pk)
        })
    }

    /// One step back; unchanged at the oldest entry or without an edit.
    pub fn undo(&self, id: &str) -> Result<Option<EditState>> {
        self.step(id, -1)
    }

    /// One step forward; unchanged at the newest entry or without an edit.
    pub fn redo(&self, id: &str) -> Result<Option<EditState>> {
        self.step(id, 1)
    }

    fn step(&self, id: &str, by: isize) -> Result<Option<EditState>> {
        let Some(state) = self.edit(id)? else { return Ok(None) };
        match state.history_index.checked_add_signed(by).filter(|&index| index < state.history.len()) {
            Some(index) => self.go_to_history(id, index).map(Some),
            None => Ok(Some(state)),
        }
    }

    /// The settings of one history entry, e.g. to preview it.
    pub fn history_settings(&self, id: &str, index: usize) -> Result<Value> {
        self.read(|conn| Ok(replay(conn, photo_pk(conn, id)?, index)?.pop().map(|(_, settings)| settings).unwrap_or_default()))
    }

    /// Saves the current settings as a named snapshot.
    pub fn add_snapshot(&self, id: &str, name: &str) -> Result<EditState> {
        self.write(|tx| {
            let pk = photo_pk(tx, id)?;
            let current = current_or_new(tx, pk)?;
            tx.execute(
                "INSERT INTO snapshots (photo_pk, id, name, created_at, settings) VALUES (?, ?, ?, ?, ?)",
                rusqlite::params![pk, new_id(tx)?, name, now_ms(), current.settings],
            )?;
            state_of(tx, pk)
        })
    }

    pub fn rename_snapshot(&self, id: &str, snapshot_id: &str, name: &str) -> Result<EditState> {
        self.write(|tx| {
            let pk = photo_pk(tx, id)?;
            if tx.execute("UPDATE snapshots SET name = ? WHERE photo_pk = ? AND id = ?", rusqlite::params![name, pk, snapshot_id])? == 0 {
                return Err(Error::NotFound(format!("snapshot {snapshot_id}")));
            }
            state_of(tx, pk)
        })
    }

    pub fn delete_snapshot(&self, id: &str, snapshot_id: &str) -> Result<EditState> {
        self.write(|tx| {
            let pk = photo_pk(tx, id)?;
            if tx.execute("DELETE FROM snapshots WHERE photo_pk = ? AND id = ?", rusqlite::params![pk, snapshot_id])? == 0 {
                return Err(Error::NotFound(format!("snapshot {snapshot_id}")));
            }
            state_of(tx, pk)
        })
    }

    /// Goes back to a snapshot as a new history entry, "Snapshot: <name>" (`restoreSnapshot`).
    pub fn restore_snapshot(&self, id: &str, snapshot_id: &str) -> Result<EditState> {
        self.write(|tx| {
            let pk = photo_pk(tx, id)?;
            let (name, settings): (String, String) = tx
                .query_row("SELECT name, settings FROM snapshots WHERE photo_pk = ? AND id = ?", rusqlite::params![pk, snapshot_id], |row| Ok((row.get(0)?, row.get(1)?)))
                .optional()?
                .ok_or_else(|| Error::NotFound(format!("snapshot {snapshot_id}")))?;
            commit_step(tx, pk, &parse_settings(&settings)?, &format!("Snapshot: {name}"))?;
            state_of(tx, pk)
        })
    }

    /// The edit as a pep-edit version 1 document; `None` when the photo has no edit. History
    /// entry ids are their positions.
    pub fn edit_document(&self, id: &str) -> Result<Option<EditDocument>> {
        self.read(|conn| {
            let pk = photo_pk(conn, id)?;
            let Some(state) = state(conn, pk)? else { return Ok(None) };
            let last = state.history.len().checked_sub(1).ok_or_else(|| Error::Corrupt("an edit without history".into()))?;
            let history = replay(conn, pk, last)?
                .into_iter()
                .zip(&state.history)
                .enumerate()
                .map(|(index, ((_, settings), item))| HistoryEntry { id: index.to_string(), label: item.label.clone(), timestamp: item.timestamp, settings })
                .collect();
            Ok(Some(EditDocument {
                format: EDIT_FORMAT.into(),
                version: EDIT_VERSION,
                photo_id: id.into(),
                settings: state.settings,
                history,
                history_index: state.history_index,
                snapshots: snapshots(conn, pk)?,
                updated_at: state.updated_at,
            }))
        })
    }

    /// Stores a whole pep-edit document as the photo's edit (its history trimmed to the newest
    /// [`MAX_HISTORY`] entries). The document's `photoId` is not used: `id` says whose it is.
    pub fn put_edit_document(&self, id: &str, doc: &EditDocument) -> Result<EditState> {
        self.write(|tx| {
            let pk = photo_pk(tx, id)?;
            store_document(tx, pk, doc)?;
            // Inserting rows does not fire the sidecar triggers (only changes do).
            tx.execute("UPDATE files SET sidecar_dirty = sidecar_dirty + 1 WHERE id = (SELECT file_id FROM photos WHERE pk = ?)", [pk])?;
            state_of(tx, pk)
        })
    }
}
