//! Opening, damaged catalogues, hostile input and use from several threads.

mod common;

use std::fs;
use std::sync::Arc;
use std::thread;

use common::*;
use pe_catalog::{Catalog, Error, Filter, ImportOptions, NumberField, NumberOp, PhotoQuery, PhotoRecord};
use serde_json::json;

#[test]
fn a_catalogue_keeps_its_data_when_reopened() {
    let dir = TempDir::new("reopen");
    let path = dir.join("catalog.pecatalog");
    let id = {
        let catalog = catalog(&dir);
        assert_eq!(catalog.path(), path);
        assert_eq!(catalog.schema_version().unwrap(), 1);
        let id = catalog.add_photo(&jpeg(&dir.join("a.jpg"), 1), &PhotoRecord { rating: 3, ..PhotoRecord::default() }).unwrap().id;
        catalog.commit_edit(&id, &with(&default_settings(false), "/light/exposure", json!(2)), "Exposure").unwrap();
        id
    };
    let catalog = Catalog::open(&path).unwrap();
    assert_eq!(catalog.photo(&id).unwrap().unwrap().rating, 3);
    assert_eq!(catalog.edit(&id).unwrap().unwrap().settings["light"]["exposure"], 2);
    // Opened twice at once (two windows): both see each other's writes.
    let other = Catalog::open(&path).unwrap();
    other.set_rating(std::slice::from_ref(&id), 1).unwrap();
    assert_eq!(catalog.photo(&id).unwrap().unwrap().rating, 1);
}

#[test]
fn damaged_or_foreign_files_are_errors_not_panics() {
    let dir = TempDir::new("corrupt");
    let garbage = write(&dir.join("garbage.pecatalog"), &[0x5a; 8192]);
    assert!(matches!(Catalog::open(&garbage), Err(Error::Corrupt(_))), "{:?}", Catalog::open(&garbage).err());
    let text = write(&dir.join("notes.pecatalog"), b"just some text, not a database");
    assert!(matches!(Catalog::open(&text), Err(Error::Corrupt(_))));
    assert!(Catalog::open(dir.path()).is_err(), "a folder is not a catalogue");
    assert!(Catalog::open(dir.join("no/such/folder/catalog.pecatalog")).is_err());

    // A catalogue whose pages were overwritten in the middle: opening or reading reports it.
    let path = dir.join("damaged.pecatalog");
    {
        let catalog = Catalog::open(&path).unwrap();
        catalog.set_develop_defaults(&default_settings(true), &default_settings(false)).unwrap();
        for i in 0..200 {
            catalog.add_photo(&jpeg(&dir.join(format!("files/{i}.jpg")), i), &PhotoRecord::default()).unwrap();
        }
    }
    let mut bytes = fs::read(&path).unwrap();
    assert!(bytes.len() > 16 * 4096);
    let end = bytes.len() - 4096;
    bytes[4096..end].fill(0xa5);
    fs::write(&path, bytes).unwrap();
    let result = Catalog::open(&path).and_then(|catalog| catalog.query(&PhotoQuery::default()).map(|_| ()));
    assert!(matches!(result, Err(Error::Corrupt(_))), "{result:?}");
}

#[test]
fn hostile_input_is_refused_with_errors() {
    let dir = TempDir::new("hostile");
    let catalog = catalog(&dir);
    let id = catalog.add_photo(&jpeg(&dir.join("a.jpg"), 1), &PhotoRecord::default()).unwrap().id;
    let query = |filter: Filter| catalog.query(&PhotoQuery { filter, ..PhotoQuery::default() });

    assert!(matches!(query(Filter::Number { field: NumberField::Iso, op: NumberOp::Gte, value: f64::NAN }), Err(Error::InvalidInput(_))));
    let mut deep = Filter::everything();
    for _ in 0..100 {
        deep = Filter::Not { filter: Box::new(deep) };
    }
    assert!(matches!(query(deep), Err(Error::InvalidInput(_))));
    // Deeply nested JSON from the app stops at serde's limit; a sane depth works.
    let nested = format!("{}{}{}", r#"{"type":"not","filter":"#.repeat(500), r#"{"type":"all","filters":[]}"#, "}".repeat(500));
    assert!(serde_json::from_str::<Filter>(&nested).is_err());
    let unknown: Result<Filter, _> = serde_json::from_value(json!({ "type": "sql", "value": "1=1" }));
    assert!(unknown.is_err());
    let ids = Filter::Ids { ids: vec![id.clone(), "' OR 1=1 --".into()] };
    assert_eq!(query(ids).unwrap().len(), 1);
    assert!(query(Filter::Album { id: "no such album".into() }).unwrap().is_empty());
    assert_eq!(query(Filter::Folder { path: "/".into() }).unwrap().len(), 1);

    assert!(matches!(catalog.add_photo(&dir.join("missing.jpg"), &PhotoRecord::default()), Err(Error::Io { .. })));
    let text = write(&dir.join("text.jpg"), b"not a photo");
    assert!(matches!(catalog.add_photo(&text, &PhotoRecord::default()), Err(Error::InvalidInput(_))));
    let bad = PhotoRecord { rating: 9, ..PhotoRecord::default() };
    assert!(matches!(catalog.add_photo(&jpeg(&dir.join("b.jpg"), 2), &bad), Err(Error::InvalidInput(_))));
    let taken = PhotoRecord { id: Some(id.clone()), ..PhotoRecord::default() };
    assert!(matches!(catalog.add_photo(&jpeg(&dir.join("c.jpg"), 3), &taken), Err(Error::InvalidInput(_))));
    let unknown_album = PhotoRecord { album_ids: vec!["nope".into()], ..PhotoRecord::default() };
    assert!(matches!(catalog.add_photo(&jpeg(&dir.join("d.jpg"), 4), &unknown_album), Err(Error::NotFound(_))));
    assert!(matches!(catalog.rename(&[(id.clone(), "  ".into())]), Err(Error::InvalidInput(_))));
    assert!(matches!(catalog.stack(&[]), Err(Error::InvalidInput(_))));
    assert!(matches!(catalog.edit("unknown"), Err(Error::NotFound(_))));
    // None of it changed the catalogue.
    assert_eq!(catalog.count(&PhotoQuery::default()).unwrap(), 1);
    assert!(catalog.import(&[dir.join("nothing here")], &ImportOptions::default(), &mut no_progress).unwrap().failed.len() == 1);
}

#[test]
fn reads_run_while_another_thread_writes() {
    fn shareable<T: Send + Sync>(_: &T) {}
    let dir = TempDir::new("threads");
    let catalog = Arc::new(catalog(&dir));
    shareable(&*catalog);
    for i in 0..50 {
        jpeg(&dir.join(format!("shoot/{i:03}.jpg")), i);
    }
    let ids = catalog.import(&[dir.join("shoot")], &ImportOptions::default(), &mut no_progress).unwrap().imported;
    let rated = PhotoQuery { filter: Filter::Number { field: NumberField::Rating, op: NumberOp::Eq, value: 5.0 }, ..PhotoQuery::default() };

    let writer = {
        let catalog = Arc::clone(&catalog);
        let ids = ids.clone();
        thread::spawn(move || {
            for id in &ids {
                catalog.set_rating(std::slice::from_ref(id), 5).unwrap();
                catalog.commit_edit(id, &with(&default_settings(false), "/light/exposure", json!(1)), "Exposure").unwrap();
            }
        })
    };
    let readers: Vec<_> = (0..4)
        .map(|_| {
            let catalog = Arc::clone(&catalog);
            let rated = rated.clone();
            thread::spawn(move || {
                let mut last = 0;
                for _ in 0..100 {
                    // Each read is a consistent snapshot, and committed ratings never go back.
                    let count = catalog.count(&rated).unwrap();
                    let listed = catalog.query_ids(&rated).unwrap().len() as u64;
                    assert!(count >= last && listed >= count, "{last} {count} {listed}");
                    last = count;
                }
            })
        })
        .collect();
    writer.join().unwrap();
    for reader in readers {
        reader.join().unwrap();
    }
    assert_eq!(catalog.count(&rated).unwrap(), 50);
    assert_eq!(catalog.count(&PhotoQuery { filter: Filter::Edited { value: true }, ..PhotoQuery::default() }).unwrap(), 50);
}
