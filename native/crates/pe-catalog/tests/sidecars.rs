//! Sidecars: written atomically next to the originals, read back into a new catalogue,
//! never replacing a file the catalogue did not write.

mod common;

use std::fs;
use std::path::{Path, PathBuf};

use common::*;
use pe_catalog::{sidecar_path, Catalog, ColorLabel, ImportOptions, MetadataPatch, PhotoQuery, PickFlag, SidecarOutcome, SidecarStatus, SortKey, SIDECAR_FORMAT};
use serde_json::{json, Value};

fn import(catalog: &Catalog, folder: &Path) -> pe_catalog::ImportReport {
    catalog.import(&[folder.to_path_buf()], &ImportOptions::default(), &mut no_progress).unwrap()
}

/// Every file name in `folder`, sorted.
fn listing(folder: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(folder).unwrap().map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    names
}

fn written(outcomes: &[SidecarOutcome]) -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = outcomes.iter().filter_map(|outcome| if let SidecarOutcome::Written { path } = outcome { Some(path.clone()) } else { None }).collect();
    paths.sort();
    paths
}

#[test]
fn a_lost_catalogue_is_rebuilt_from_the_sidecars() {
    let dir = TempDir::new("sidecar-round-trip");
    let shoot = dir.join("shoot");
    let raw = cr3(&shoot.join("IMG_0001.CR3"), 1);
    jpeg(&shoot.join("IMG_0001.JPG"), 2);
    jpeg(&shoot.join("IMG_0002.JPG"), 3);
    let first = Catalog::open(dir.join("first.pecatalog")).unwrap();
    first.set_develop_defaults(&default_settings(true), &default_settings(false)).unwrap();
    let ids = import(&first, &shoot).imported;
    let master = ids[0].clone(); // IMG_0001.CR3 sorts first
    assert_eq!(first.original_path(&master).unwrap(), raw);

    first.set_rating(std::slice::from_ref(&master), 4).unwrap();
    first.set_flag(std::slice::from_ref(&master), Some(PickFlag::Pick)).unwrap();
    first.set_color_label(std::slice::from_ref(&master), Some(ColorLabel::Green)).unwrap();
    first.set_favorite(std::slice::from_ref(&master), true).unwrap();
    first.set_keywords(&master, &["harbour".into(), "boats".into()]).unwrap();
    let patch: MetadataPatch = serde_json::from_value(json!({ "title": "Morning", "copyright": "© 2024" })).unwrap();
    first.update_metadata(std::slice::from_ref(&master), &patch).unwrap();
    let settings = with(&default_settings(true), "/light/exposure", json!(0.3));
    first.commit_edit(&master, &settings, "Exposure").unwrap();
    first.add_snapshot(&master, "Bright").unwrap();
    let copy = first.create_virtual_copy(&master).unwrap();
    let mono = with(&settings, "/color/vibrance", json!(-100));
    first.commit_edit(&copy.id, &mono, "Vibrance").unwrap();
    first.set_rating(std::slice::from_ref(&copy.id), 2).unwrap();

    // Every changed original gets a sidecar named after its full file name; IMG_0002 was
    // never changed.
    let outcomes = first.write_sidecars().unwrap();
    assert_eq!(written(&outcomes), [shoot.join("IMG_0001.CR3.pepedit")]);
    assert!(first.write_sidecars().unwrap().is_empty(), "nothing left to write");
    assert_eq!(first.sidecar_status(&master).unwrap(), SidecarStatus::Known);
    assert_eq!(first.sidecar_status(&ids[2]).unwrap(), SidecarStatus::Missing);
    let sidecar: Value = serde_json::from_slice(&fs::read(sidecar_path(&raw)).unwrap()).unwrap();
    assert_eq!((sidecar["format"].as_str(), sidecar["version"].as_u64()), (Some(SIDECAR_FORMAT), Some(1)));
    assert_eq!(sidecar["original"]["fileName"], "IMG_0001.CR3");
    assert_eq!(sidecar["photos"].as_array().unwrap().len(), 2);
    assert_eq!(sidecar["photos"][1]["copyName"], "Copy 1");
    assert_eq!(listing(&shoot), ["IMG_0001.CR3", "IMG_0001.CR3.pepedit", "IMG_0001.JPG", "IMG_0002.JPG"]);
    drop(first);

    // A new catalogue reads them while importing.
    let second = Catalog::open(dir.join("second.pecatalog")).unwrap();
    second.set_develop_defaults(&default_settings(true), &default_settings(false)).unwrap();
    let report = import(&second, &shoot);
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    assert_eq!(report.imported.len(), 3);
    let photos = second.query(&PhotoQuery { sort: SortKey::FileName, ..PhotoQuery::default() }).unwrap();
    let restored = photos.iter().find(|p| p.path.ends_with("IMG_0001.CR3") && p.copy_name.is_none()).unwrap();
    assert_eq!((restored.rating, restored.flag, restored.color_label, restored.favorite), (4, Some(PickFlag::Pick), Some(ColorLabel::Green), true));
    assert_eq!(restored.metadata.keywords, ["harbour", "boats"]);
    assert_eq!((restored.metadata.title.as_deref(), restored.metadata.copyright.as_deref()), (Some("Morning"), Some("© 2024")));
    let edit = second.edit(&restored.id).unwrap().unwrap();
    assert_eq!(edit.settings, settings);
    assert!(edit.edited);
    assert_eq!(edit.snapshots.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), ["Bright"]);
    let restored_copy = photos.iter().find(|p| p.copy_name.as_deref() == Some("Copy 1")).unwrap();
    assert_eq!(restored_copy.virtual_copy_of.as_deref(), Some(restored.id.as_str()));
    assert_eq!(restored_copy.rating, 2);
    assert_eq!(second.edit(&restored_copy.id).unwrap().unwrap().settings, mono);
    // The new catalogue owns the sidecar it read: no rewrite needed, and a change is written.
    assert_eq!(second.sidecar_status(&restored.id).unwrap(), SidecarStatus::Known);
    assert!(second.write_sidecars().unwrap().is_empty());
    second.set_rating(std::slice::from_ref(&restored.id), 5).unwrap();
    assert_eq!(written(&second.write_sidecars().unwrap()), [shoot.join("IMG_0001.CR3.pepedit")]);
}

#[test]
fn a_sidecar_changed_elsewhere_is_never_overwritten_silently() {
    let dir = TempDir::new("sidecar-conflict");
    let shoot = dir.join("shoot");
    let original = jpeg(&shoot.join("a.jpg"), 1);
    let catalog = catalog(&dir);
    let id = import(&catalog, &shoot).imported.remove(0);
    catalog.set_rating(std::slice::from_ref(&id), 3).unwrap();
    let path = catalog.write_sidecar(&id, false).unwrap();
    assert_eq!(path, sidecar_path(&original));

    // Another device rates it 1 and syncs the sidecar back.
    let mut theirs: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    theirs["photos"][0]["rating"] = json!(1);
    theirs["photos"][0]["keywords"] = json!(["from the laptop"]);
    let theirs = serde_json::to_vec_pretty(&theirs).unwrap();
    fs::write(&path, &theirs).unwrap();
    assert_eq!(catalog.sidecar_status(&id).unwrap(), SidecarStatus::Changed);

    catalog.set_rating(std::slice::from_ref(&id), 5).unwrap();
    assert_eq!(catalog.write_sidecars().unwrap(), [SidecarOutcome::Conflict { path: path.clone() }]);
    assert!(matches!(catalog.write_sidecar(&id, false), Err(pe_catalog::Error::SidecarConflict(_))));
    assert_eq!(fs::read(&path).unwrap(), theirs, "left as it was");

    // Loading takes their version, and the catalogue owns the file again.
    assert!(catalog.load_sidecar(&id).unwrap().is_empty());
    let photo = catalog.photo(&id).unwrap().unwrap();
    assert_eq!((photo.rating, photo.metadata.keywords.as_slice()), (1, ["from the laptop".to_string()].as_slice()));
    assert_eq!(catalog.sidecar_status(&id).unwrap(), SidecarStatus::Known);
    catalog.set_rating(std::slice::from_ref(&id), 2).unwrap();
    assert_eq!(written(&catalog.write_sidecars().unwrap()), [path.as_path()]);

    // Or the user keeps this catalogue's version: forced, it replaces theirs.
    fs::write(&path, b"{ not even JSON").unwrap();
    assert_eq!(catalog.sidecar_status(&id).unwrap(), SidecarStatus::Changed);
    catalog.write_sidecar(&id, true).unwrap();
    assert_eq!(catalog.sidecar_status(&id).unwrap(), SidecarStatus::Known);
    assert_eq!(listing(&shoot), ["a.jpg", "a.jpg.pepedit"], "no temporary files left");
}

#[test]
fn a_failed_write_leaves_no_temporary_file_and_keeps_the_others_going() {
    let dir = TempDir::new("sidecar-failure");
    let shoot = dir.join("shoot");
    let a = jpeg(&shoot.join("a.jpg"), 1);
    jpeg(&shoot.join("b.jpg"), 2);
    let catalog = catalog(&dir);
    let ids = import(&catalog, &shoot).imported;
    catalog.set_rating(&ids, 3).unwrap();
    // Something that is not a file stands where a.jpg's sidecar goes.
    fs::create_dir(sidecar_path(&a)).unwrap();

    let outcomes = catalog.write_sidecars().unwrap();
    assert!(outcomes.contains(&SidecarOutcome::Conflict { path: sidecar_path(&a) }), "{outcomes:?}");
    assert_eq!(written(&outcomes), [shoot.join("b.jpg.pepedit")]);
    // Forced, the rename fails: an error, and the folder is as it was.
    assert!(catalog.write_sidecar(&ids[0], true).is_err());
    assert_eq!(listing(&shoot), ["a.jpg", "a.jpg.pepedit", "b.jpg", "b.jpg.pepedit"]);
    assert!(sidecar_path(&a).is_dir());
    // Still pending: written once the way is clear.
    fs::remove_dir(sidecar_path(&a)).unwrap();
    assert_eq!(written(&catalog.write_sidecars().unwrap()), [sidecar_path(&a)]);
}

#[test]
fn unusable_sidecars_are_reported_and_the_photos_imported() {
    let dir = TempDir::new("sidecar-bad");
    let shoot = dir.join("shoot");
    let garbage = jpeg(&shoot.join("garbage.jpg"), 1);
    let newer = jpeg(&shoot.join("newer.jpg"), 2);
    let other = jpeg(&shoot.join("other.jpg"), 3);
    let odd = jpeg(&shoot.join("odd.jpg"), 4);
    fs::write(sidecar_path(&garbage), [0xff, 0xfe, 0x00, 0x42]).unwrap();
    fs::write(sidecar_path(&newer), json!({ "format": SIDECAR_FORMAT, "version": 99, "original": {}, "photos": [] }).to_string()).unwrap();
    let entry = |rating: u32| json!({ "fileName": "x.jpg", "rating": rating, "keywords": ["kept"] });
    let sidecar = |photos: Vec<Value>| json!({ "format": SIDECAR_FORMAT, "version": 1, "original": { "fileName": "x.jpg", "size": 1, "quickHash": "0" }, "photos": photos });
    // Written for another file (the hash differs): used, with a warning.
    fs::write(sidecar_path(&other), sidecar(vec![entry(4)]).to_string()).unwrap();
    // A bad entry is skipped; the rest applies.
    fs::write(sidecar_path(&odd), sidecar(vec![entry(9), json!({ "copyName": "Copy 1", "fileName": "odd.jpg", "rating": 1, "settings": "not settings" })]).to_string()).unwrap();
    let catalog = catalog(&dir);

    let report = import(&catalog, &shoot);
    assert_eq!(report.imported.len(), 4);
    assert!(report.failed.is_empty());
    let warned: Vec<String> = report.warnings.iter().map(|w| format!("{}: {}", w.path.file_name().unwrap().to_string_lossy(), w.message)).collect();
    let count = |name: &str| warned.iter().filter(|w| w.starts_with(name)).count();
    assert_eq!((count("garbage.jpg"), count("newer.jpg"), count("other.jpg")), (1, 1, 1), "{warned:?}");
    assert_eq!(count("odd.jpg"), 3, "{warned:?}");
    assert!(warned.iter().any(|w| w.contains("version 99")), "{warned:?}");
    let by_name = |name: &str| catalog.query(&PhotoQuery::default()).unwrap().into_iter().find(|p| p.file_name == name && p.copy_name.is_none()).unwrap();
    assert_eq!(by_name("x.jpg").rating, 4); // other.jpg, renamed as its sidecar says
    assert_eq!(by_name("odd.jpg").rating, 0);
}
