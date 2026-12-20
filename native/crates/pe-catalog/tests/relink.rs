//! Finding moved originals by their content.

mod common;

use std::fs;

use common::*;
use pe_catalog::{Error, Filter, ImportOptions, PhotoQuery};

#[test]
fn a_moved_file_is_found_by_its_content() {
    let dir = TempDir::new("relink");
    let old = jpeg(&dir.join("card/DCIM/a.jpg"), 1);
    jpeg(&dir.join("card/DCIM/b.jpg"), 2);
    let catalog = catalog(&dir);
    let ids = catalog.import(&[dir.join("card")], &ImportOptions::default(), &mut no_progress).unwrap().imported;
    catalog.set_rating(&ids[..1], 5).unwrap();
    assert!(catalog.check_originals().unwrap().is_empty());

    // a.jpg moves to the archive under a new name; b.jpg is deleted.
    let new = dir.join("archive/2024/renamed.jpg");
    fs::create_dir_all(new.parent().unwrap()).unwrap();
    fs::rename(&old, &new).unwrap();
    fs::remove_file(dir.join("card/DCIM/b.jpg")).unwrap();
    jpeg(&dir.join("archive/unrelated.jpg"), 3);
    let missing = catalog.check_originals().unwrap();
    assert_eq!(missing.iter().map(|m| (m.path.as_str(), m.photo_ids.clone())).collect::<Vec<_>>(), [
        (old.to_str().unwrap(), vec![ids[0].clone()]),
        (dir.join("card/DCIM/b.jpg").to_str().unwrap(), vec![ids[1].clone()]),
    ]);
    let flagged = PhotoQuery { filter: Filter::Missing { value: true }, ..PhotoQuery::default() };
    assert_eq!(catalog.count(&flagged).unwrap(), 2);

    let mut calls = 0;
    let report = catalog.relink_folder(&dir.join("archive"), &mut |_| calls += 1).unwrap();
    assert_eq!(report.relinked, [(old.to_str().unwrap().to_string(), new.to_str().unwrap().to_string())]);
    assert_eq!(report.missing, 1);
    assert!(report.failed.is_empty() && report.ambiguous.is_empty());
    assert_eq!(calls, 3);
    let photo = catalog.photo(&ids[0]).unwrap().unwrap();
    assert_eq!((photo.path.as_str(), photo.missing, photo.rating), (new.to_str().unwrap(), false, 5));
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
    assert_eq!(catalog.original_path(&ids[0]).unwrap(), dir.join("b/one.jpg"));
    assert_eq!(catalog.original_path(&ids[1]).unwrap(), dir.join("b/two.jpg"));
}

#[test]
fn relinking_by_hand_needs_the_same_content() {
    let dir = TempDir::new("relink-manual");
    let original = jpeg(&dir.join("a.jpg"), 1);
    let other = jpeg(&dir.join("other/b.jpg"), 2);
    let catalog = catalog(&dir);
    let id = catalog.add_photo(&original, &Default::default()).unwrap().id;
    let second = catalog.add_photo(&other, &Default::default()).unwrap().id;
    let moved = dir.join("moved.jpg");
    fs::rename(&original, &moved).unwrap();

    assert!(matches!(catalog.relink(&id, &other), Err(Error::InvalidInput(_))));
    assert!(matches!(catalog.relink(&id, &dir.join("nowhere.jpg")), Err(Error::Io { .. })));
    catalog.relink(&id, &moved).unwrap();
    assert_eq!(catalog.original_path(&id).unwrap(), moved);
    // A path that already belongs to another photo is refused.
    fs::copy(&other, &moved).unwrap();
    assert!(catalog.relink(&second, &moved).is_err());
    assert!(matches!(catalog.relink("unknown", &moved), Err(Error::NotFound(_))));
}
