//! Folder import: idempotence, progress, per-file failures, duplicates, changed and moved files.

mod common;

use std::fs;
use std::path::{Path, PathBuf};

use common::*;
use pe_catalog::{AlbumKind, FileInfo, FileKind, FileType, Filter, ImportOptions, ImportProgress, PhotoMetadata, PhotoQuery, RawFormat, SortKey};
use serde_json::json;

fn by_name() -> PhotoQuery {
    PhotoQuery { sort: SortKey::FileName, ..PhotoQuery::default() }
}

#[test]
fn importing_a_folder_twice_adds_nothing_the_second_time() {
    let dir = TempDir::new("import-twice");
    let shoot = dir.join("Shoots");
    jpeg(&shoot.join("2024/Wedding/a.jpg"), 1);
    cr3(&shoot.join("2024/Wedding/b.CR3"), 2);
    jpeg(&shoot.join("2023/c.jpeg"), 3);
    write(&shoot.join("notes.txt"), b"not a photo");
    let catalog = catalog(&dir);

    let mut seen = Vec::new();
    let first = catalog.import(std::slice::from_ref(&shoot), &ImportOptions::default(), &mut |p: &ImportProgress| seen.push(p.clone())).unwrap();
    assert_eq!(first.imported.len(), 3);
    assert!(first.failed.is_empty(), "{:?}", first.failed);
    // One call per file, then a final one at 100 %.
    assert_eq!(seen.iter().map(|p| (p.done, p.total)).collect::<Vec<_>>(), [(0, 3), (1, 3), (2, 3), (3, 3)]);
    assert_eq!(seen[0].current, "c.jpeg"); // path order: 2023 before 2024

    let second = catalog.import(std::slice::from_ref(&shoot), &ImportOptions::default(), &mut no_progress).unwrap();
    assert!(second.imported.is_empty());
    assert_eq!(second.unchanged, 3);
    assert_eq!(catalog.count(&PhotoQuery::default()).unwrap(), 3);

    let photos = catalog.query(&by_name()).unwrap();
    let summary: Vec<_> = photos.iter().map(|p| (p.file_name.as_str(), p.folder.as_str(), p.kind, p.raw_format)).collect();
    assert_eq!(
        summary,
        [
            ("a.jpg", "Shoots/2024/Wedding", FileKind::Jpeg, None),
            ("b.CR3", "Shoots/2024/Wedding", FileKind::Raw, Some(RawFormat::Cr3)),
            ("c.jpeg", "Shoots/2023", FileKind::Jpeg, None),
        ]
    );
    assert_eq!(catalog.folders().unwrap(), ["Shoots", "Shoots/2023", "Shoots/2024", "Shoots/2024/Wedding"]);
    assert_eq!(catalog.original_path(&photos[0].id).unwrap(), shoot.join("2024/Wedding/a.jpg"));
}

#[test]
fn a_bad_file_is_reported_and_the_rest_imported() {
    let dir = TempDir::new("import-failures");
    let shoot = dir.join("shoot");
    jpeg(&shoot.join("good.jpg"), 1);
    write(&shoot.join("empty.jpg"), b"");
    write(&shoot.join("text.jpg"), b"plain text that only claims to be a JPEG");
    write(&shoot.join("tiny.nef"), b"too small for a RAW file");
    jpeg(&shoot.join("._good.jpg"), 2); // macOS resource fork: hidden, skipped
    jpeg(&shoot.join(".cache/hidden.jpg"), 3);
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(shoot.join("nowhere.jpg"), shoot.join("broken.jpg")).unwrap();
        std::os::unix::fs::symlink(&shoot, shoot.join("loop")).unwrap();
    }
    let catalog = catalog(&dir);

    let report = catalog.import(&[shoot.clone(), dir.join("does-not-exist")], &ImportOptions::default(), &mut no_progress).unwrap();
    assert_eq!(report.imported.len(), 1);
    let mut failed: Vec<_> = report.failed.iter().map(|f| f.path.file_name().unwrap().to_string_lossy().into_owned()).collect();
    failed.sort();
    let mut expected = vec!["does-not-exist", "empty.jpg", "text.jpg", "tiny.nef"];
    if cfg!(unix) {
        expected.insert(0, "broken.jpg");
    }
    assert_eq!(failed, expected);
    assert!(report.failed.iter().all(|f| !f.error.is_empty() && !f.retryable));
}

#[test]
fn a_changed_file_is_updated_and_keeps_its_edit() {
    let dir = TempDir::new("import-changed");
    let shoot = dir.join("shoot");
    let file = jpeg(&shoot.join("a.jpg"), 1);
    let catalog = catalog(&dir);
    let id = catalog.import(std::slice::from_ref(&shoot), &ImportOptions::default(), &mut no_progress).unwrap().imported.remove(0);
    let settings = with(&default_settings(false), "/light/exposure", json!(1.5));
    catalog.commit_edit(&id, &settings, "Exposure").unwrap();
    catalog.set_rating(std::slice::from_ref(&id), 4).unwrap();
    let hash = catalog.photo(&id).unwrap().unwrap().hash;

    let mut bytes = fs::read(&file).unwrap();
    bytes.extend_from_slice(b"edited elsewhere");
    fs::write(&file, bytes).unwrap();
    let report = catalog.import(&[shoot], &ImportOptions::default(), &mut no_progress).unwrap();
    assert_eq!(report.updated, [file.as_path()]);
    assert!(report.imported.is_empty());

    let photo = catalog.photo(&id).unwrap().unwrap();
    assert_ne!(photo.hash, hash);
    assert_eq!(photo.file_size, 3016);
    assert_eq!(photo.rating, 4);
    assert_eq!(catalog.edit(&id).unwrap().unwrap().settings, settings);
}

#[test]
fn the_same_content_under_another_name_is_a_duplicate() {
    let dir = TempDir::new("import-duplicates");
    jpeg(&dir.join("a/one.jpg"), 7);
    jpeg(&dir.join("a/copy-of-one.jpg"), 7);
    jpeg(&dir.join("b/one-again.jpg"), 7);
    let catalog = catalog(&dir);

    let report = catalog.import(&[dir.join("a")], &ImportOptions::default(), &mut no_progress).unwrap();
    assert_eq!((report.imported.len(), report.duplicates.len()), (1, 1));
    let report = catalog.import(&[dir.join("b")], &ImportOptions::default(), &mut no_progress).unwrap();
    assert_eq!(report.duplicates, [dir.join("b/one-again.jpg")]);

    // Asked to keep duplicates, each file is its own photo.
    let options = ImportOptions { skip_duplicates: false, ..ImportOptions::default() };
    let report = catalog.import(&[dir.join("a"), dir.join("b")], &options, &mut no_progress).unwrap();
    assert_eq!(report.imported.len(), 2);
    assert_eq!(catalog.count(&PhotoQuery::default()).unwrap(), 3);
}

#[test]
fn a_moved_folder_is_followed_when_imported_again() {
    let dir = TempDir::new("import-moved");
    jpeg(&dir.join("old/a.jpg"), 1);
    jpeg(&dir.join("old/b.jpg"), 2);
    let catalog = catalog(&dir);
    let mut ids = catalog.import(&[dir.join("old")], &ImportOptions::default(), &mut no_progress).unwrap().imported;
    catalog.set_rating(&ids, 5).unwrap();
    ids.push(catalog.create_virtual_copy(&ids[0]).unwrap().id);

    fs::rename(dir.join("old"), dir.join("new")).unwrap();
    let report = catalog.import(&[dir.join("new")], &ImportOptions::default(), &mut no_progress).unwrap();
    assert_eq!(report.relinked, [dir.join("new/a.jpg"), dir.join("new/b.jpg")]);
    assert!(report.imported.is_empty());

    // The photos and the copy keep their data and move to the new folder, everywhere.
    let photos: Vec<_> = catalog.photos(&ids).unwrap().into_iter().map(|p| (PathBuf::from(p.path), p.folder, p.rating, p.missing)).collect();
    let moved = |name: &str| (dir.join("new").join(name), "new".to_string(), 5, false);
    assert_eq!(photos, [moved("a.jpg"), moved("b.jpg"), moved("a.jpg")]);
    assert_eq!(catalog.folders().unwrap(), ["new"]);
    let count = |filter: Filter| catalog.count(&PhotoQuery { filter, ..PhotoQuery::default() }).unwrap();
    assert_eq!((count(Filter::Folder { path: "new".into() }), count(Filter::Folder { path: "old".into() })), (3, 0));
    assert_eq!((count(Filter::Search { text: "new".into() }), count(Filter::Search { text: "old".into() })), (3, 0));
}

#[test]
fn import_options_and_the_metadata_reader_fill_the_new_photos() {
    let dir = TempDir::new("import-options");
    jpeg(&dir.join("shoot/a.jpg"), 1);
    jpeg(&dir.join("shoot/b.jpg"), 2);
    let catalog = catalog(&dir);
    let album = catalog.create_album("Trip", AlbumKind::Album, None, None).unwrap();
    let reader = |path: &Path, file_type: &FileType| -> Result<FileInfo, String> {
        if path.ends_with("b.jpg") {
            return Err("broken EXIF".into());
        }
        assert_eq!(file_type.kind, FileKind::Jpeg);
        Ok(FileInfo {
            metadata: PhotoMetadata { make: Some("FUJIFILM".into()), model: Some("X-T5".into()), iso: Some(200.0), keywords: vec!["beach".into()], ..PhotoMetadata::default() },
            width: 6240,
            height: 4160,
            scene_linear: false,
        })
    };
    let options = ImportOptions {
        album_id: Some(album.id.clone()),
        keywords: vec!["trip".into(), "beach".into()],
        artist: Some("A. Photographer".into()),
        metadata_reader: Some(&reader),
        ..ImportOptions::default()
    };
    let report = catalog.import(&[dir.join("shoot")], &options, &mut no_progress).unwrap();
    assert_eq!(report.failed.len(), 1);
    assert!(report.failed[0].error.contains("broken EXIF"), "{:?}", report.failed);

    let photo = catalog.photo(&report.imported[0]).unwrap().unwrap();
    assert_eq!(photo.metadata.camera_name().as_deref(), Some("FUJIFILM X-T5"));
    assert_eq!(photo.metadata.keywords, ["beach", "trip"]);
    assert_eq!(photo.metadata.artist.as_deref(), Some("A. Photographer"));
    assert_eq!((photo.width, photo.height), (6240, 4160));
    assert_eq!(photo.album_ids, [album.id.as_str()]);
    assert_eq!(catalog.camera_names().unwrap(), ["FUJIFILM X-T5"]);
    let in_album = PhotoQuery { filter: Filter::Album { id: album.id }, ..PhotoQuery::default() };
    assert_eq!(catalog.query_ids(&in_album).unwrap(), report.imported);
}

#[test]
fn odd_file_names_import_and_search_like_any_other() {
    let dir = TempDir::new("import-odd-names");
    let mut names = vec![
        "quote's 'single'.jpg".to_string(),
        "x'); DROP TABLE photos; --.jpg".into(),
        "émoji 📷 Ünïcödé.jpg".into(),
        "%_wildcards_%.jpg".into(),
        format!("{}.jpg", "long".repeat(60)),
    ];
    // Windows refuses double quotes and control characters in file names; Unix takes them.
    if cfg!(unix) {
        names.extend(["quote's \"double\".jpg".into(), "line\nbreak.jpg".into()]);
    }
    for (seed, name) in names.iter().enumerate() {
        jpeg(&dir.join("odd").join(name), seed as u32);
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::ffi::OsStrExt;
        // Not valid UTF-8: refused (the catalogue stores paths as text), never a panic.
        jpeg(&dir.join("odd").join(std::ffi::OsStr::from_bytes(b"bad\xff.jpg")), 99);
    }
    let catalog = catalog(&dir);
    let report = catalog.import(&[dir.join("odd")], &ImportOptions::default(), &mut no_progress).unwrap();
    assert_eq!(report.imported.len(), names.len());
    assert_eq!(report.failed.len(), usize::from(cfg!(target_os = "linux")));

    for name in &names {
        let photos = catalog.query(&PhotoQuery { filter: Filter::Search { text: name.clone() }, ..PhotoQuery::default() }).unwrap();
        assert!(photos.iter().any(|p| p.file_name == *name), "search for {name:?} found {:?}", ids(&photos));
    }
    let wildcard = Filter::Text { field: pe_catalog::TextField::FileName, op: pe_catalog::TextOp::Contains, value: "%".into() };
    let found = catalog.query(&PhotoQuery { filter: wildcard, ..PhotoQuery::default() }).unwrap();
    assert_eq!(found.iter().map(|p| p.file_name.as_str()).collect::<Vec<_>>(), ["%_wildcards_%.jpg"]);
}

#[cfg(unix)]
#[test]
fn unreadable_files_and_fifos_fail_without_blocking() {
    use std::os::unix::fs::PermissionsExt;
    let dir = TempDir::new("import-unreadable");
    let locked = jpeg(&dir.join("shoot/locked.jpg"), 1);
    jpeg(&dir.join("shoot/fine.jpg"), 2);
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
    let fifo = dir.join("shoot/pipe.jpg");
    let made = std::process::Command::new("mkfifo").arg(&fifo).status().is_ok_and(|status| status.success());
    // Root reads any file, so there the locked file imports.
    let readable = fs::read(&locked).is_ok();
    let catalog = catalog(&dir);

    let report = catalog.import(&[dir.join("shoot")], &ImportOptions::default(), &mut no_progress).unwrap();
    assert_eq!(report.imported.len(), 1 + usize::from(readable));
    let failed: Vec<_> = report.failed.iter().map(|f| f.path.file_name().unwrap().to_string_lossy().into_owned()).collect();
    let mut expected = Vec::new();
    if !readable {
        expected.push("locked.jpg");
    }
    if made {
        expected.push("pipe.jpg");
    }
    assert_eq!(failed.len(), expected.len(), "{:?}", report.failed);
    for name in expected {
        assert!(failed.iter().any(|f| f == name), "{name} not in {failed:?}");
    }
}
