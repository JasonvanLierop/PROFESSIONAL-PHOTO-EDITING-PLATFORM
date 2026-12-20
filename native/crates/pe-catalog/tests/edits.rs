//! Edits: history with undo, redo and branches, snapshots, the history cap, the `edited` flag
//! and pep-edit documents.

mod common;

use common::*;
use pe_catalog::{Catalog, EditDocument, Error, Filter, HistoryEntry, PhotoQuery, PhotoRecord, EDIT_FORMAT, MAX_HISTORY};
use serde_json::{json, Value};

fn photo(catalog: &Catalog, dir: &TempDir, name: &str) -> String {
    let path = if name.ends_with(".CR3") { cr3(&dir.join(name), name.len() as u32) } else { jpeg(&dir.join(name), name.len() as u32) };
    catalog.add_photo(&path, &PhotoRecord::default()).unwrap().id
}

fn labels(catalog: &Catalog, id: &str) -> Vec<String> {
    catalog.edit(id).unwrap().unwrap().history.into_iter().map(|item| item.label).collect()
}

#[test]
fn undo_redo_branches_and_snapshots() {
    let dir = TempDir::new("history");
    let catalog = catalog(&dir);
    let id = photo(&catalog, &dir, "p1.jpg");
    assert_eq!(catalog.edit(&id).unwrap(), None);
    assert_eq!(catalog.undo(&id).unwrap(), None);

    let s1 = with(&default_settings(false), "/light/exposure", json!(1));
    catalog.commit_edit(&id, &s1, "Exposure").unwrap();
    let s2 = with(&s1, "/light/contrast", json!(20));
    catalog.commit_edit(&id, &s2, "Contrast").unwrap();
    let state = catalog.add_snapshot(&id, "Before colour").unwrap();
    let snapshot = state.snapshots[0].id.clone();
    let state = catalog.undo(&id).unwrap().unwrap();
    assert_eq!(state.settings["light"]["contrast"], 0);
    assert!(state.history_index < state.history.len() - 1); // can redo
    let state = catalog.redo(&id).unwrap().unwrap();
    assert_eq!(state.settings["light"]["contrast"], 20);
    assert_eq!(catalog.redo(&id).unwrap().unwrap().history_index, 2); // at the newest: unchanged

    catalog.go_to_history(&id, 0).unwrap();
    let s3 = with(&default_settings(false), "/color/vibrance", json!(30));
    catalog.commit_edit(&id, &s3, "Vibrance").unwrap();
    assert_eq!(labels(&catalog, &id), ["Import", "Vibrance"]);
    assert_eq!(catalog.history_settings(&id, 0).unwrap(), default_settings(false));

    let state = catalog.restore_snapshot(&id, &snapshot).unwrap();
    assert_eq!(state.settings["light"]["contrast"], 20);
    assert_eq!(state.settings["color"]["vibrance"], 0);
    assert_eq!(state.history.last().unwrap().label, "Snapshot: Before colour");

    let state = catalog.rename_snapshot(&id, &snapshot, "Contrast done").unwrap();
    assert_eq!(state.snapshots[0].name, "Contrast done");
    assert!(catalog.delete_snapshot(&id, &snapshot).unwrap().snapshots.is_empty());
    assert!(matches!(catalog.restore_snapshot(&id, &snapshot), Err(Error::NotFound(_))));
    assert!(matches!(catalog.go_to_history(&id, 99), Err(Error::NotFound(_))));
}

#[test]
fn history_is_capped_and_stored_as_changes() {
    let dir = TempDir::new("history-cap");
    let catalog = catalog(&dir);
    let id = photo(&catalog, &dir, "p1.CR3");
    // A heavy edit, like one with brushed masks: about 200 KB of settings.
    let masks: Vec<Value> = (0..200).map(|i| json!({ "id": format!("mask-{i}"), "points": vec![i as f64 / 7.0; 60] })).collect();
    let mut settings = with(&default_settings(true), "/masks", Value::Array(masks));
    let settings_size = settings.to_string().len();
    for i in 0..MAX_HISTORY + 20 {
        settings = with(&settings, "/light/exposure", json!(i as f64 / 100.0));
        catalog.commit_edit(&id, &settings, &format!("Step {i}")).unwrap();
    }
    let state = catalog.edit(&id).unwrap().unwrap();
    assert_eq!(state.history.len(), MAX_HISTORY);
    assert_eq!(state.history_index, MAX_HISTORY - 1);
    assert_eq!(state.history[0].label, "Step 20");
    assert_eq!(catalog.history_settings(&id, 0).unwrap()["light"]["exposure"], json!(0.2));
    assert_eq!(catalog.go_to_history(&id, 100).unwrap().settings["light"]["exposure"], json!(1.2));

    // 200 full copies would be 200 × the settings; changes keep the catalogue small. (Closing
    // the catalogue moves the write-ahead log into the database file.)
    drop(catalog);
    let stored = std::fs::metadata(dir.join("catalog.pecatalog")).unwrap().len();
    println!("settings {settings_size} bytes, catalogue with {MAX_HISTORY} history entries {stored} bytes");
    assert!(settings_size > 100_000);
    assert!(stored < 10 * settings_size as u64, "{stored} bytes stored");
}

#[test]
fn edited_compares_with_the_develop_defaults() {
    let dir = TempDir::new("edited");
    let catalog = catalog(&dir);
    let raw = photo(&catalog, &dir, "raw.CR3");
    let jpeg = photo(&catalog, &dir, "photo.jpg");
    let edited = PhotoQuery { filter: Filter::Edited { value: true }, ..PhotoQuery::default() };

    let state = catalog.commit_edit(&raw, &with(&default_settings(true), "/light/exposure", json!(0.5)), "Exposure").unwrap();
    assert!(state.edited);
    assert_eq!(catalog.query_ids(&edited).unwrap(), [raw.as_str()]);
    // Back to the defaults by hand: not edited, even with history.
    assert!(!catalog.commit_edit(&raw, &default_settings(true), "Reset").unwrap().edited);
    assert!(catalog.undo(&raw).unwrap().unwrap().edited); // back at exposure 0.5
    // JPEG defaults differ from RAW ones.
    assert!(catalog.commit_edit(&jpeg, &default_settings(true), "Sharpen").unwrap().edited);
    // New defaults: the flag is computed again.
    catalog.set_develop_defaults(&default_settings(true), &default_settings(true)).unwrap();
    assert!(!catalog.edit(&jpeg).unwrap().unwrap().edited);
    assert!(catalog.edit(&raw).unwrap().unwrap().edited); // its undo left exposure 0.5

    assert!(matches!(catalog.commit_edit(&raw, &json!([1, 2]), "Bad"), Err(Error::InvalidInput(_))));
    assert!(matches!(catalog.commit_edit("nope", &default_settings(true), "Bad"), Err(Error::NotFound(_))));
    assert!(catalog.set_develop_defaults(&json!("text"), &default_settings(false)).is_err());
}

#[test]
fn an_edit_without_defaults_is_refused() {
    let dir = TempDir::new("no-defaults");
    let catalog = Catalog::open(dir.join("catalog.pecatalog")).unwrap();
    let id = photo(&catalog, &dir, "a.jpg");
    assert!(matches!(catalog.commit_edit(&id, &default_settings(false), "Exposure"), Err(Error::InvalidInput(_))));
}

#[test]
fn edit_documents_round_trip() {
    let dir = TempDir::new("documents");
    let catalog = catalog(&dir);
    let source = photo(&catalog, &dir, "a.jpg");
    let target = photo(&catalog, &dir, "b.jpg");
    let s1 = with(&default_settings(false), "/light/exposure", json!(1));
    catalog.commit_edit(&source, &s1, "Exposure").unwrap();
    catalog.add_snapshot(&source, "One").unwrap();
    catalog.commit_edit(&source, &with(&s1, "/light/contrast", json!(-10)), "Contrast").unwrap();
    catalog.undo(&source).unwrap();

    let doc = catalog.edit_document(&source).unwrap().unwrap();
    assert_eq!((doc.format.as_str(), doc.version, doc.history.len(), doc.history_index), (EDIT_FORMAT, 1, 3, 1));
    assert_eq!(doc.settings, s1);
    let json = serde_json::to_value(&doc).unwrap();
    assert_eq!(json["historyIndex"], 1);
    let parsed: EditDocument = serde_json::from_value(json).unwrap();

    let state = catalog.put_edit_document(&target, &parsed).unwrap();
    assert_eq!(state.settings, s1);
    assert!(state.edited);
    let copied = catalog.edit_document(&target).unwrap().unwrap();
    assert_eq!(copied.history, doc.history);
    assert_eq!(copied.snapshots, doc.snapshots);
    assert_eq!(copied.photo_id, target);
    assert_eq!(catalog.redo(&target).unwrap().unwrap().settings["light"]["contrast"], -10);

    // A long history is trimmed to the newest entries; bad documents are refused.
    let mut long = doc.clone();
    long.history = (0..MAX_HISTORY + 5).map(|i| HistoryEntry { id: i.to_string(), label: format!("Step {i}"), timestamp: 0, settings: with(&s1, "/light/exposure", json!(i)) }).collect();
    long.history_index = MAX_HISTORY + 4;
    long.settings = long.history[MAX_HISTORY + 4].settings.clone();
    let state = catalog.put_edit_document(&target, &long).unwrap();
    assert_eq!((state.history.len(), state.history_index, state.history[0].label.as_str()), (MAX_HISTORY, MAX_HISTORY - 1, "Step 5"));
    for broken in [
        EditDocument { format: "other".into(), ..doc.clone() },
        EditDocument { version: 2, ..doc.clone() },
        EditDocument { history_index: 3, ..doc.clone() },
        EditDocument { history_index: 2, ..doc.clone() }, // its settings are those of entry 1
        EditDocument { settings: json!(null), ..doc.clone() },
    ] {
        assert!(matches!(catalog.put_edit_document(&target, &broken), Err(Error::InvalidInput(_))), "{broken:?}");
    }
    // A refused document changes nothing.
    assert_eq!(catalog.edit(&target).unwrap().unwrap().history.len(), MAX_HISTORY);
    // Without history, the settings become its only entry.
    let state = catalog.put_edit_document(&target, &EditDocument { history: Vec::new(), history_index: 0, ..doc.clone() }).unwrap();
    assert_eq!((state.history.len(), state.history_index, state.settings), (1, 0, s1));
}
