//! Library data and queries against a seeded catalogue: filters and smart collections (the
//! web app's catalog.test.ts expectations), full-text search, sorting, paging, stacks, albums,
//! virtual copies, keywords and stored values.

mod common;

use common::*;
use pe_catalog::{
    AlbumKind, Catalog, ColorLabel, Error, FileKind, Filter, NumberField, NumberOp, PhotoMetadata, PhotoQuery, PhotoRecord, PickFlag, SortKey, TextField, TextOp,
};
use serde_json::json;

/// Adds a photo backed by a synthetic file named `name` in `dir`.
fn add(catalog: &Catalog, dir: &TempDir, name: &str, record: PhotoRecord) -> String {
    let seed = name.bytes().fold(7u32, |hash, byte| hash.wrapping_mul(31).wrapping_add(u32::from(byte)));
    let path = dir.join("files").join(name);
    if name.ends_with(".cr3") || name.ends_with(".CR3") { cr3(&path, seed) } else { jpeg(&path, seed) };
    let folder = if record.folder.is_empty() { "2024/Holiday".into() } else { record.folder.clone() };
    catalog.add_photo(&path, &PhotoRecord { folder, ..record }).unwrap().id
}

fn meta(make: &str, model: &str) -> PhotoMetadata {
    PhotoMetadata { make: Some(make.into()), model: Some(model.into()), ..PhotoMetadata::default() }
}

/// File names of the photos `filter` matches, outside the trash, by name.
fn names(catalog: &Catalog, filter: Filter) -> Vec<String> {
    names_of(catalog, &PhotoQuery { filter, sort: SortKey::FileName, ..PhotoQuery::default() })
}

fn names_of(catalog: &Catalog, query: &PhotoQuery) -> Vec<String> {
    catalog.query(query).unwrap().into_iter().map(|photo| photo.file_name).collect()
}

fn number(field: NumberField, op: NumberOp, value: f64) -> Filter {
    Filter::Number { field, op, value }
}

fn text(field: TextField, op: TextOp, value: &str) -> Filter {
    Filter::Text { field, op, value: value.into() }
}

fn all(filters: Vec<Filter>) -> Filter {
    Filter::All { filters }
}

fn search(text: &str) -> Filter {
    Filter::Search { text: text.into() }
}

/// Milliseconds since the epoch of a UTC date and time (the capture-date encoding).
fn utc_ms(year: i64, month: i64, day: i64, hour: i64, minute: i64, second: i64, ms: i64) -> i64 {
    // Days from 1970-01-01 to a civil date (H. Hinnant's algorithm).
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    (((days * 24 + hour) * 60 + minute) * 60 + second) * 1000 + ms
}

const DAY_MS: i64 = 24 * 60 * 60 * 1000;

/// The four photos of the web test's "filtering and sorting" block.
fn seed_basic(catalog: &Catalog, dir: &TempDir) {
    let mut a = PhotoMetadata { iso: Some(100.0), aperture: Some(1.8), capture_date: Some(3), ..PhotoMetadata::default() };
    a.keywords = vec!["Beach".into(), "sun".into()];
    add(catalog, dir, "a.jpg", PhotoRecord { rating: 5, flag: Some(PickFlag::Pick), metadata: a, ..PhotoRecord::default() });
    let b = PhotoMetadata { iso: Some(6400.0), aperture: Some(4.0), capture_date: Some(1), ..meta("Canon", "EOS R6") };
    add(catalog, dir, "b.cr3", PhotoRecord { rating: 2, metadata: b, ..PhotoRecord::default() });
    let c = PhotoMetadata { lens: Some("FE 85mm F1.8".into()), iso: Some(800.0), capture_date: Some(2), ..meta("SONY", "ILCE-7M4") };
    add(catalog, dir, "c.cr3", PhotoRecord { rating: 3, color_label: Some(ColorLabel::Red), metadata: c, ..PhotoRecord::default() });
    add(catalog, dir, "d.jpg", PhotoRecord { deleted_at: Some(1), ..PhotoRecord::default() });
}

#[test]
fn filters_by_rating_flag_kind_camera_iso_lens_and_text() {
    let dir = TempDir::new("filters");
    let catalog = catalog(&dir);
    seed_basic(&catalog, &dir);

    assert_eq!(names(&catalog, Filter::everything()), ["a.jpg", "b.cr3", "c.cr3"]);
    assert_eq!(names(&catalog, number(NumberField::Rating, NumberOp::Gte, 3.0)), ["a.jpg", "c.cr3"]);
    assert_eq!(names(&catalog, Filter::Flag { value: Some(PickFlag::Pick) }), ["a.jpg"]);
    assert_eq!(names(&catalog, Filter::Flag { value: None }), ["b.cr3", "c.cr3"]);
    assert_eq!(names(&catalog, Filter::Kind { value: FileKind::Raw }), ["b.cr3", "c.cr3"]);
    assert_eq!(names(&catalog, text(TextField::Camera, TextOp::Eq, "sony ilce-7m4")), ["c.cr3"]);
    assert!(names(&catalog, text(TextField::Camera, TextOp::Eq, "ilce-7m4")).is_empty()); // the whole name
    assert_eq!(names(&catalog, text(TextField::Camera, TextOp::Contains, "ilce")), ["c.cr3"]);
    let iso = all(vec![number(NumberField::Iso, NumberOp::Gte, 500.0), number(NumberField::Iso, NumberOp::Lte, 1000.0)]);
    assert_eq!(names(&catalog, iso), ["c.cr3"]);
    assert_eq!(names(&catalog, search("85mm sony")), ["c.cr3"]);
    assert_eq!(names(&catalog, Filter::ColorLabel { value: Some(ColorLabel::Red) }), ["c.cr3"]);
    assert_eq!(names_of(&catalog, &PhotoQuery { trash: true, ..PhotoQuery::default() }), ["d.jpg"]);

    // Keywords match whole, any case; negations include photos without any.
    assert_eq!(names(&catalog, text(TextField::Keyword, TextOp::Eq, "beach")), ["a.jpg"]);
    assert!(names(&catalog, text(TextField::Keyword, TextOp::Eq, "bea")).is_empty());
    assert_eq!(names(&catalog, text(TextField::Keyword, TextOp::Neq, "beach")), ["b.cr3", "c.cr3"]);
    assert_eq!(names(&catalog, text(TextField::Lens, TextOp::NotContains, "85")), ["a.jpg", "b.cr3"]);
    // A photo without the value matches `neq` only.
    assert_eq!(names(&catalog, number(NumberField::Aperture, NumberOp::Neq, 4.0)), ["a.jpg", "c.cr3"]);
    assert_eq!(names(&catalog, Filter::Not { filter: Box::new(number(NumberField::Aperture, NumberOp::Gte, 2.0)) }), ["a.jpg", "c.cr3"]);
}

#[test]
fn sorts_by_capture_date_and_rating() {
    let dir = TempDir::new("sorting");
    let catalog = catalog(&dir);
    seed_basic(&catalog, &dir);
    assert_eq!(names_of(&catalog, &PhotoQuery::default()), ["b.cr3", "c.cr3", "a.jpg"]);
    assert_eq!(names_of(&catalog, &PhotoQuery { sort: SortKey::Rating, descending: true, ..PhotoQuery::default() }), ["a.jpg", "c.cr3", "b.cr3"]);
    assert_eq!(names_of(&catalog, &PhotoQuery { sort: SortKey::FileName, descending: true, ..PhotoQuery::default() }), ["c.cr3", "b.cr3", "a.jpg"]);
    // CR3 files are 5000 bytes here, JPEGs 3000; ties fall back to the name.
    assert_eq!(names_of(&catalog, &PhotoQuery { sort: SortKey::FileSize, ..PhotoQuery::default() }), ["a.jpg", "b.cr3", "c.cr3"]);
}

#[test]
fn evaluates_smart_collection_rules_and_nested_collections() {
    let dir = TempDir::new("smart");
    let catalog = catalog(&dir);
    seed_basic(&catalog, &dir);
    let rules = vec![number(NumberField::Rating, NumberOp::Gte, 3.0), Filter::Kind { value: FileKind::Raw }];
    assert_eq!(names(&catalog, all(rules.clone())), ["c.cr3"]);
    assert_eq!(names(&catalog, Filter::Any { filters: rules }), ["a.jpg", "b.cr3", "c.cr3"]);
    assert!(names(&catalog, Filter::Any { filters: Vec::new() }).is_empty());

    let good = catalog.create_album("Good", AlbumKind::Smart, None, Some(number(NumberField::Rating, NumberOp::Gte, 3.0))).unwrap();
    let good_raw = catalog.create_album("Good RAW", AlbumKind::Smart, None, Some(all(vec![Filter::Album { id: good.id.clone() }, Filter::Kind { value: FileKind::Raw }]))).unwrap();
    assert_eq!(names(&catalog, Filter::Album { id: good.id.clone() }), ["a.jpg", "c.cr3"]);
    assert_eq!(names(&catalog, Filter::Album { id: good_raw.id.clone() }), ["c.cr3"]);
    // The saved filter is read when queried: changes to photos show at once.
    let ids = catalog.query_ids(&PhotoQuery { filter: search("b.cr3"), ..PhotoQuery::default() }).unwrap();
    catalog.set_rating(&ids, 4).unwrap();
    assert_eq!(names(&catalog, Filter::Album { id: good_raw.id.clone() }), ["b.cr3", "c.cr3"]);

    // A collection that contains itself, directly or through another, is refused.
    let mut looped = good.clone();
    looped.filter = Some(Filter::Any { filters: vec![Filter::Album { id: good_raw.id.clone() }] });
    assert!(matches!(catalog.save_album(&looped), Err(Error::InvalidInput(_))));
    assert_eq!(catalog.album(&good.id).unwrap().unwrap().filter, good.filter);
    // A deleted collection matches nothing.
    catalog.delete_album(&good.id).unwrap();
    assert!(names(&catalog, Filter::Album { id: good_raw.id }).is_empty());
    // A smart collection needs a filter; an album must not have one.
    assert!(matches!(catalog.create_album("No rules", AlbumKind::Smart, None, None), Err(Error::InvalidInput(_))));
    assert!(matches!(catalog.create_album("Odd", AlbumKind::Album, None, Some(Filter::everything())), Err(Error::InvalidInput(_))));
}

#[test]
fn filters_lens_exactly_and_exposure_ranges_with_their_ends() {
    let dir = TempDir::new("ranges");
    let catalog = catalog(&dir);
    let shot = |lens: Option<&str>, iso: f64, aperture: f64, shutter: f64, focal: Option<f64>| PhotoMetadata {
        lens: lens.map(str::to_string),
        iso: Some(iso),
        aperture: Some(aperture),
        shutter: Some(shutter),
        focal_length: focal,
        ..PhotoMetadata::default()
    };
    add(&catalog, &dir, "wide.jpg", PhotoRecord { metadata: shot(Some("Wide 16-35mm"), 100.0, 8.0, 1.0 / 500.0, Some(16.0)), ..PhotoRecord::default() });
    // 1/3 s as some tools store it: a rounded decimal.
    add(&catalog, &dir, "wide2.jpg", PhotoRecord { metadata: shot(Some("Wide 16-35mm II"), 400.0, 4.0, 0.333_333_3, Some(35.0)), ..PhotoRecord::default() });
    add(&catalog, &dir, "tele.jpg", PhotoRecord { metadata: shot(Some("tele 70-200MM"), 3200.0, 2.8, 1.0 / 60.0, Some(200.0)), ..PhotoRecord::default() });
    add(&catalog, &dir, "night.jpg", PhotoRecord { metadata: shot(None, 12800.0, 1.4, 2.0, None), ..PhotoRecord::default() });
    let gone = PhotoMetadata { lens: Some("Fisheye 8mm".into()), ..PhotoMetadata::default() };
    add(&catalog, &dir, "gone.jpg", PhotoRecord { metadata: gone, deleted_at: Some(1), ..PhotoRecord::default() });

    assert_eq!(catalog.lens_names().unwrap(), ["tele 70-200MM", "Wide 16-35mm", "Wide 16-35mm II"]);
    assert_eq!(names(&catalog, text(TextField::Lens, TextOp::Eq, "wide 16-35mm")), ["wide.jpg"]);
    assert_eq!(names(&catalog, text(TextField::Lens, TextOp::Eq, "Tele 70-200mm")), ["tele.jpg"]);
    let range = |field, min: Option<f64>, max: Option<f64>| {
        let mut filters = Vec::new();
        filters.extend(min.map(|v| number(field, NumberOp::Gte, v)));
        filters.extend(max.map(|v| number(field, NumberOp::Lte, v)));
        all(filters)
    };
    assert_eq!(names(&catalog, range(NumberField::Iso, Some(400.0), Some(3200.0))), ["tele.jpg", "wide2.jpg"]);
    assert_eq!(names(&catalog, range(NumberField::Aperture, None, Some(2.8))), ["night.jpg", "tele.jpg"]);
    // Typed shutter speeds match stored fractions at the ends.
    assert_eq!(names(&catalog, range(NumberField::Shutter, Some(1.0 / 500.0), Some(1.0 / 3.0))), ["tele.jpg", "wide.jpg", "wide2.jpg"]);
    assert_eq!(names(&catalog, range(NumberField::Shutter, Some(1.0 / 60.0), None)), ["night.jpg", "tele.jpg", "wide2.jpg"]);
    assert_eq!(names(&catalog, range(NumberField::Shutter, Some(1.0 / 3.0), None)), ["night.jpg", "wide2.jpg"]);
    assert_eq!(names(&catalog, number(NumberField::Shutter, NumberOp::Eq, 1.0 / 3.0)), ["wide2.jpg"]);
    assert_eq!(names(&catalog, number(NumberField::Shutter, NumberOp::Neq, 1.0 / 3.0)), ["night.jpg", "tele.jpg", "wide.jpg"]);
    // Photos without the value are left out of a range.
    assert_eq!(names(&catalog, range(NumberField::FocalLength, Some(30.0), None)), ["tele.jpg", "wide2.jpg"]);
    assert_eq!(names(&catalog, range(NumberField::FocalLength, None, Some(1000.0))), ["tele.jpg", "wide.jpg", "wide2.jpg"]);
}

#[test]
fn matches_capture_date_rules_by_calendar_day() {
    let dir = TempDir::new("days");
    let catalog = catalog(&dir);
    let at = |name: &str, ms: i64| add(&catalog, &dir, name, PhotoRecord { metadata: PhotoMetadata { capture_date: Some(ms), ..PhotoMetadata::default() }, ..PhotoRecord::default() });
    at("1-before.jpg", utc_ms(2024, 6, 15, 23, 59, 59, 0));
    at("2-start.jpg", utc_ms(2024, 6, 16, 0, 0, 0, 0));
    at("3-end.jpg", utc_ms(2024, 6, 16, 23, 59, 59, 999));
    at("4-after.jpg", utc_ms(2024, 6, 17, 0, 0, 0, 0));
    // `dateRuleValue`: the day's first millisecond for `gte`, its last for `lte`.
    let day = utc_ms(2024, 6, 16, 0, 0, 0, 0);
    assert_eq!(names(&catalog, number(NumberField::CaptureDate, NumberOp::Gte, day as f64)), ["2-start.jpg", "3-end.jpg", "4-after.jpg"]);
    assert_eq!(names(&catalog, number(NumberField::CaptureDate, NumberOp::Lte, (day + DAY_MS - 1) as f64)), ["1-before.jpg", "2-start.jpg", "3-end.jpg"]);
}

#[test]
fn searches_names_keywords_labels_titles_and_captions() {
    let dir = TempDir::new("search");
    let catalog = catalog(&dir);
    let wedding = add(&catalog, &dir, "IMG_0001.jpg", PhotoRecord { folder: "2024/Wedding Zürich".into(), ..PhotoRecord::default() });
    let beach = add(&catalog, &dir, "IMG_0002.jpg", PhotoRecord::default());
    let other = add(&catalog, &dir, "DSC_9000.jpg", PhotoRecord::default());
    catalog.set_keywords(&beach, &["Sunset".into(), "Côte d'Azur".into()]).unwrap();
    catalog.set_ai_labels(&other, &["dog".into(), "grass".into()], 3).unwrap();
    let patch: pe_catalog::MetadataPatch = serde_json::from_value(json!({ "title": "First dance", "caption": "The couple at the Hôtel Baur" })).unwrap();
    catalog.update_metadata(std::slice::from_ref(&wedding), &patch).unwrap();

    let found = |text: &str| -> Vec<String> {
        let mut found = catalog.query_ids(&PhotoQuery { filter: search(text), ..PhotoQuery::default() }).unwrap();
        found.sort();
        found
    };
    let sorted = |ids: &[&String]| -> Vec<String> {
        let mut ids: Vec<String> = ids.iter().map(|id| id.to_string()).collect();
        ids.sort();
        ids
    };
    assert_eq!(found("zurich"), [wedding.as_str()]); // accents ignored
    assert_eq!(found("ZÜRICH wed"), [wedding.as_str()]); // any case, prefixes
    assert_eq!(found("hotel"), [wedding.as_str()]);
    assert_eq!(found("dance"), [wedding.as_str()]);
    assert_eq!(found("cote"), [beach.as_str()]);
    assert_eq!(found("sun"), [beach.as_str()]);
    assert_eq!(found("dog"), [other.as_str()]); // AI labels
    assert_eq!(found("img"), sorted(&[&wedding, &beach]));
    assert_eq!(found("img_0002"), [beach.as_str()]);
    assert!(found("img dog").is_empty()); // every word must match
    assert_eq!(found("   ").len(), 3); // nothing to search for

    // The index follows changes.
    catalog.rename(&[(other.clone(), "Rex.jpg".into())]).unwrap();
    assert_eq!(found("rex"), [other.as_str()]);
    assert!(found("dsc").is_empty());
    catalog.change_keywords(std::slice::from_ref(&beach), &["Vacation".into()], &["Sunset".into()]).unwrap();
    assert!(found("sunset").is_empty());
    assert_eq!(found("vacation"), [beach.as_str()]);
    catalog.trash(std::slice::from_ref(&beach)).unwrap();
    assert!(found("vacation").is_empty());
    let trash = PhotoQuery { filter: search("vacation"), trash: true, ..PhotoQuery::default() };
    assert_eq!(catalog.query_ids(&trash).unwrap(), [beach.as_str()]);

    // FTS syntax, SQL and odd characters are searched for as text, never an error.
    for hostile in [
        "\"", "\"\"", "*", "-", "^", "a:b", "file_name:img", "NEAR(a b)", "AND", "OR NOT", "(", ")", "'; DROP TABLE photos; --", "\0", "\u{345}", "²",
        "a\"b", "🦀", "\u{202e}gnp", "x*y", "{a b}", "+", "%", "_",
    ] {
        catalog.query(&PhotoQuery { filter: search(hostile), ..PhotoQuery::default() }).unwrap_or_else(|e| panic!("{hostile:?}: {e}"));
        catalog.count(&PhotoQuery { filter: text(TextField::Title, TextOp::Contains, hostile), ..PhotoQuery::default() }).unwrap();
    }
    assert_eq!(catalog.count(&PhotoQuery::default()).unwrap(), 2);
}

#[test]
fn pages_counts_and_collapses_stacks() {
    let dir = TempDir::new("paging");
    let catalog = catalog(&dir);
    let ids: Vec<String> = (0..10)
        .map(|i| add(&catalog, &dir, &format!("{i:02}.jpg"), PhotoRecord { rating: (i % 3) as u8, ..PhotoRecord::default() }))
        .collect();
    let page = |offset, limit| names_of(&catalog, &PhotoQuery { sort: SortKey::FileName, offset, limit: Some(limit), ..PhotoQuery::default() });
    assert_eq!(page(0, 3), ["00.jpg", "01.jpg", "02.jpg"]);
    assert_eq!(page(8, 3), ["08.jpg", "09.jpg"]);
    assert!(page(20, 3).is_empty());
    assert_eq!(catalog.count(&PhotoQuery { filter: number(NumberField::Rating, NumberOp::Eq, 1.0), ..PhotoQuery::default() }).unwrap(), 3);

    // Stack 03, 04, 05 with 04 as its cover: only the cover shows, where the cover sorts.
    let stack = catalog.stack(&[ids[4].clone(), ids[3].clone(), ids[5].clone()]).unwrap();
    let collapsed = PhotoQuery { sort: SortKey::FileName, collapse_stacks: true, ..PhotoQuery::default() };
    assert_eq!(names_of(&catalog, &collapsed), ["00.jpg", "01.jpg", "02.jpg", "04.jpg", "06.jpg", "07.jpg", "08.jpg", "09.jpg"]);
    assert_eq!(catalog.count(&collapsed).unwrap(), 8);
    let stacked = catalog.photos(&ids[3..6]).unwrap();
    assert!(stacked.iter().all(|p| p.stack_id.as_deref() == Some(stack.as_str())));
    assert_eq!(stacked.iter().map(|p| p.stack_top).collect::<Vec<_>>(), [false, true, false]);
    // When the cover does not match, the first match of the stack stands for it.
    let rated = PhotoQuery { filter: number(NumberField::Rating, NumberOp::Neq, 1.0), ..collapsed.clone() };
    assert_eq!(names_of(&catalog, &rated), ["00.jpg", "02.jpg", "03.jpg", "06.jpg", "08.jpg", "09.jpg"]);
    // The web test: stacking b before a shows b.
    catalog.unstack(&ids[3..6]).unwrap();
    catalog.stack(&[ids[1].clone(), ids[0].clone()]).unwrap();
    assert_eq!(page_of(&catalog, &collapsed, 2), ["01.jpg", "02.jpg"]);
    // `photos` keeps the order it was asked in and skips unknown ids.
    let asked = vec![ids[2].clone(), "no such id".into(), ids[0].clone()];
    assert_eq!(catalog.photos(&asked).unwrap().into_iter().map(|p| p.file_name).collect::<Vec<_>>(), ["02.jpg", "00.jpg"]);
}

fn page_of(catalog: &Catalog, query: &PhotoQuery, limit: u64) -> Vec<String> {
    names_of(catalog, &PhotoQuery { limit: Some(limit), ..query.clone() })
}

#[test]
fn albums_collections_and_membership() {
    let dir = TempDir::new("albums");
    let catalog = catalog(&dir);
    let a = add(&catalog, &dir, "a.jpg", PhotoRecord::default());
    let b = add(&catalog, &dir, "b.jpg", PhotoRecord::default());
    let trips = catalog.create_album("Trips", AlbumKind::Collection, None, None).unwrap();
    let best = catalog.create_album("Best", AlbumKind::Album, Some(&trips.id), None).unwrap();
    assert_eq!(catalog.add_to_album(&best.id, &[a.clone(), b.clone(), "unknown".into()]).unwrap(), 2);
    assert_eq!(catalog.add_to_album(&best.id, std::slice::from_ref(&a)).unwrap(), 0); // already there
    assert_eq!(catalog.photo(&a).unwrap().unwrap().album_ids, [best.id.as_str()]);
    assert!(catalog.add_to_album(&trips.id, std::slice::from_ref(&a)).is_err()); // collections hold albums
    assert_eq!(catalog.remove_from_album(&best.id, std::slice::from_ref(&b)).unwrap(), 1);
    assert_eq!(names(&catalog, Filter::Album { id: best.id.clone() }), ["a.jpg"]);

    let mut renamed = best.clone();
    renamed.name = "Best of".into();
    catalog.save_album(&renamed).unwrap();
    let albums = catalog.albums().unwrap();
    assert_eq!(albums.iter().map(|album| (album.name.as_str(), album.parent_id.as_deref())).collect::<Vec<_>>(), [("Best of", Some(trips.id.as_str())), ("Trips", None)]);

    // Deleting a collection keeps its albums; deleting an album removes only the membership.
    catalog.delete_album(&trips.id).unwrap();
    assert_eq!(catalog.album(&best.id).unwrap().unwrap().parent_id, None);
    catalog.delete_album(&best.id).unwrap();
    assert!(catalog.photo(&a).unwrap().unwrap().album_ids.is_empty());
    assert_eq!(catalog.count(&PhotoQuery::default()).unwrap(), 2);
    assert!(matches!(catalog.add_to_album(&best.id, &[a]), Err(Error::NotFound(_))));
}

#[test]
fn virtual_copies_share_the_original_until_the_last_is_removed() {
    let dir = TempDir::new("copies");
    let catalog = catalog(&dir);
    let master = add(&catalog, &dir, "IMG_0001.CR3", PhotoRecord { deleted_at: Some(123), ..PhotoRecord::default() });
    let settings = with(&default_settings(true), "/light/exposure", json!(0.7));
    catalog.commit_edit(&master, &settings, "Exposure").unwrap();
    catalog.set_keywords(&master, &["kept".into()]).unwrap();

    let copy = catalog.create_virtual_copy(&master).unwrap();
    assert_eq!(copy.virtual_copy_of.as_deref(), Some(master.as_str()));
    assert_eq!(copy.copy_name.as_deref(), Some("Copy 1"));
    assert_eq!(copy.deleted_at, None); // a copy of a trashed photo is outside the trash
    assert_eq!(copy.metadata.keywords, ["kept"]);
    assert!(copy.edited);
    assert_eq!(catalog.edit(&copy.id).unwrap().unwrap().settings, settings);
    let second = catalog.create_virtual_copy(&copy.id).unwrap();
    assert_eq!((second.virtual_copy_of.as_deref(), second.copy_name.as_deref()), (Some(master.as_str()), Some("Copy 2")));

    // The copies keep the shared original; the last one removed takes the file record along.
    let path = catalog.original_path(&master).unwrap();
    assert_eq!(catalog.remove(std::slice::from_ref(&master)).unwrap(), 1);
    assert_eq!(catalog.original_path(&copy.id).unwrap(), path);
    assert_eq!(catalog.photo(&copy.id).unwrap().unwrap().virtual_copy_of, None);
    catalog.remove(&[copy.id, second.id]).unwrap();
    assert_eq!(catalog.count(&PhotoQuery::default()).unwrap(), 0);
    assert!(path.exists(), "remove never touches the disk");
    // The file can come back as a new photo.
    let report = catalog.import(&[path], &pe_catalog::ImportOptions::default(), &mut no_progress).unwrap();
    assert_eq!(report.imported.len(), 1);
}

#[test]
fn trash_restore_flags_and_keyword_counts() {
    let dir = TempDir::new("trash");
    let catalog = catalog(&dir);
    let a = add(&catalog, &dir, "a.jpg", PhotoRecord::default());
    let b = add(&catalog, &dir, "b.jpg", PhotoRecord::default());
    let both = [a.clone(), b.clone()];
    catalog.trash(std::slice::from_ref(&a)).unwrap();
    assert!(catalog.photo(&a).unwrap().unwrap().deleted_at.is_some());
    assert_eq!(names(&catalog, Filter::everything()), ["b.jpg"]);
    catalog.restore(std::slice::from_ref(&a)).unwrap();
    assert_eq!(catalog.photo(&a).unwrap().unwrap().deleted_at, None);

    assert_eq!(catalog.set_flag(&both, Some(PickFlag::Reject)).unwrap(), 2);
    catalog.set_color_label(std::slice::from_ref(&a), Some(ColorLabel::Purple)).unwrap();
    catalog.set_favorite(std::slice::from_ref(&b), true).unwrap();
    assert!(matches!(catalog.set_rating(&both, 9), Err(Error::InvalidInput(_))));
    assert_eq!(names(&catalog, Filter::Favorite { value: true }), ["b.jpg"]);
    assert_eq!(names(&catalog, Filter::ColorLabel { value: None }), ["b.jpg"]);

    // The web app's keyword change rules.
    catalog.set_keywords(&a, &[" beach".into(), "sun ".into(), "".into(), "beach".into()]).unwrap();
    catalog.set_keywords(&b, &["a".into(), "b".into(), "c".into()]).unwrap();
    catalog.change_keywords(&both, &["d".into()], &["b".into()]).unwrap();
    assert_eq!(catalog.photo(&a).unwrap().unwrap().metadata.keywords, ["beach", "sun", "d"]);
    assert_eq!(catalog.photo(&b).unwrap().unwrap().metadata.keywords, ["a", "c", "d"]);
    catalog.trash(std::slice::from_ref(&b)).unwrap();
    let counts: Vec<_> = catalog.keywords().unwrap().into_iter().map(|k| (k.name, k.photos)).collect();
    assert_eq!(counts, [("beach".to_string(), 1), ("d".into(), 1), ("sun".into(), 1)]);
    assert!(catalog.set_keywords(&a, &["x".repeat(501)]).is_err());
}

#[test]
fn stores_app_values() {
    let dir = TempDir::new("values");
    let catalog = catalog(&dir);
    assert_eq!(catalog.value("library.view").unwrap(), None);
    catalog.set_value("library.view", &json!({ "sort": "rating" })).unwrap();
    assert_eq!(catalog.value("library.view").unwrap(), Some(json!({ "sort": "rating" })));
    let next = catalog.update_value("counter", |old| json!(old.and_then(|v| v.as_i64()).unwrap_or(0) + 1)).unwrap();
    assert_eq!(next, json!(1));
    assert_eq!(catalog.update_value("counter", |old| json!(old.unwrap().as_i64().unwrap() + 1)).unwrap(), json!(2));
}
