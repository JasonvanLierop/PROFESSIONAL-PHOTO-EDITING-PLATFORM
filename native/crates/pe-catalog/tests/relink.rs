//! Finding moved originals by their content.

mod common;

use std::fs;
use std::path::PathBuf;

use common::*;
use pe_catalog::{Error, Filter, ImportOptions, PhotoQuery, PhotoRecord};

#[test]
fn a_moved_file_is_found_by_its_content() {
    let dir = TempDir::new("relink");
    let old = jpeg(&dir.join("card/DCIM/a.jpg"), 1);
    jpeg(&dir.join("card/DCIM/b.jpg"), 2);
    let catalog = catalog(&dir);
    let ids = catalog.import(&[dir.join("card")], &ImportOptions::default(), &mut no_progress).unwrap().imported;
    catalog.set_rating(&ids[..1], 5).unwrap();
    let copy = catalog.create_virtual_copy(&ids[0]).unwrap().id;
    assert!(catalog.check_originals().unwrap().is_empty());

    // a.jpg moves to the archive under a new name; b.jpg is deleted.
    let new = dir.join("archive/2024/renamed.jpg");
    fs::create_dir_all(new.parent().unwrap()).unwrap();
    fs::rename(&old, &new).unwrap();
    fs::remove_file(dir.join("card/DCIM/b.jpg")).unwrap();
    jpeg(&dir.join("archive/unrelated.jpg"), 3);
    let missing: Vec<_> = catalog.check_originals().unwrap().into_iter().map(|m| (PathBuf::from(m.path), m.photo_ids)).collect();
    assert_eq!(missing, [(old.clone(), vec![ids[0].clone(), copy.clone()]), (dir.join("card/DCIM/b.jpg"), vec![ids[1].clone()])]);
    let flagged = PhotoQuery { filter: Filter::Missing { value: true }, ..PhotoQuery::default() };
    assert_eq!(catalog.count(&flagged).unwrap(), 3);

    let mut calls = 0;
    let report = catalog.relink_folder(&dir.join("archive"), &mut |_| calls += 1).unwrap();
    let relinked: Vec<_> = report.relinked.iter().map(|(from, to)| (PathBuf::from(from), PathBuf::from(to))).collect();
    assert_eq!(relinked, [(old.clone(), new.clone())]);
    assert_eq!(report.missing, 1);
    assert!(report.failed.is_empty() && report.ambiguous.is_empty());
    assert_eq!(calls, 3);
    // The photo and its copy, in the folder that importing the archive gives the file.
    for id in [&ids[0], &copy] {
        let photo = catalog.photo(id).unwrap().unwrap();
        assert_eq!((PathBuf::from(&photo.path), photo.folder.as_str(), photo.missing, photo.rating), (new.clone(), "archive/2024", false, 5));
    }
    assert_eq!(catalog.folders().unwrap(), ["archive", "archive/2024", "card", "card/DCIM"]);
    let search = PhotoQuery { filter: Filter::Search { text: "archive".into() }, ..PhotoQuery::default() };
    assert_eq!(catalog.query_ids(&search).unwrap(), [ids[0].clone(), copy]);
    assert_eq!(catalog.count(&flagged).unwrap(), 1);

    // A file that comes back where it was is no longer missing.
    jpeg(&dir.join("card/DCIM/b.jpg"), 2);
    assert!(catalog.check_originals().unwrap().is_empty());
    assert_eq!(catalog.count(&flagged).unwrap(), 0);
}

#[test]
fn same_content_in_several_places_is_matched_by_name() {
    let dir = TempDir::new("relink-names");
    // Two originals with equal bytes (duplicates kept on import).
    jpeg(&dir.join("a/one.jpg"), 7);
    jpeg(&dir.join("a/two.jpg"), 7);
    let catalog = catalog(&dir);
    let options = ImportOptions { skip_duplicates: false, ..ImportOptions::default() };
    let ids = catalog.import(&[dir.join("a")], &options, &mut no_progress).unwrap().imported;
    assert_eq!(ids.len(), 2);
    fs::rename(dir.join("a"), dir.join("b")).unwrap();
    jpeg(&dir.join("b/three.jpg"), 7);

    let report = catalog.relink_folder(&dir.join("b"), &mut no_progress).unwrap();
    assert_eq!(report.relinked.len(), 2);
    assert_eq!(report.ambiguous, [dir.join("b/three.jpg")]);
    let photos: Vec<_> = catalog.photos(&ids).unwrap().into_iter().map(|p| (PathBuf::from(p.path), p.folder)).collect();
    assert_eq!(photos, [(dir.join("b/one.jpg"), "b".to_string()), (dir.join("b/two.jpg"), "b".to_string())]);
}

#[test]
fn relinking_by_hand_needs_the_same_content() {
    let dir = TempDir::new("relink-manual");
    let original = jpeg(&dir.join("a.jpg"), 1);
    let other = jpeg(&dir.join("other/b.jpg"), 2);
    let catalog = catalog(&dir);
    let id = catalog.add_photo(&original, &PhotoRecord { folder: "Shoot".into(), ..PhotoRecord::default() }).unwrap().id;
    let copy = catalog.create_virtual_copy(&id).unwrap().id;
    let second = catalog.add_photo(&other, &Default::default()).unwrap().id;
    let moved = dir.join("archive/moved.jpg");
    fs::create_dir_all(moved.parent().unwrap()).unwrap();
    fs::rename(&original, &moved).unwrap();

    assert!(matches!(catalog.relink(&id, &other), Err(Error::InvalidInput(_))));
    assert!(matches!(catalog.relink(&id, &dir.join("nowhere.jpg")), Err(Error::Io { .. })));
    assert_eq!(catalog.photo(&id).unwrap().unwrap().folder, "Shoot", "a refused relink changes nothing");
    catalog.relink(&id, &moved).unwrap();
    // The photo and its copy move to the folder that importing moved.jpg on its own gives.
    let photos: Vec<_> = catalog.photos(&[id.clone(), copy]).unwrap().into_iter().map(|p| (PathBuf::from(p.path), p.folder)).collect();
    assert_eq!(photos, [(moved.clone(), "archive".to_string()), (moved.clone(), "archive".to_string())]);
    // A path that already belongs to another photo is refused.
    fs::copy(&other, &moved).unwrap();
    assert!(catalog.relink(&second, &moved).is_err());
    assert!(matches!(catalog.relink("unknown", &moved), Err(Error::NotFound(_))));
}
