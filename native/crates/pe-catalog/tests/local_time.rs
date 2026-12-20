//! Photos without a capture date sort and filter by their import time as local wall-clock
//! time (`captureTime` in query.ts). A test binary of its own, with one test, because it sets
//! the time zone of the process before anything reads it.

mod common;

use common::*;
use pe_catalog::{Filter, NumberField, NumberOp, PhotoMetadata, PhotoQuery, PhotoRecord, SortKey, TextField, TextOp};

const HOUR_MS: i64 = 60 * 60 * 1000;
const DAY_MS: i64 = 24 * HOUR_MS;
/// 2024-06-15T00:00:00Z.
const JUNE_15: i64 = 1_718_409_600_000;

#[test]
fn filters_by_camera_name_and_capture_day_with_the_import_time_as_local_time() {
    // UTC+14 (POSIX sign rules): far from UTC, so the instant and the wall clock differ in date.
    std::env::set_var("TZ", "KIR-14");
    let dir = TempDir::new("local-time");
    let catalog = catalog(&dir);
    let add = |name: &str, metadata: PhotoMetadata, imported_at: Option<i64>, deleted_at: Option<i64>| {
        let path = jpeg(&dir.join(name), name.len() as u32 + name.as_bytes()[0] as u32);
        catalog.add_photo(&path, &PhotoRecord { metadata, imported_at, deleted_at, ..PhotoRecord::default() }).unwrap();
    };
    let canon = |model: &str, capture_date: i64| PhotoMetadata {
        make: Some("Canon".into()),
        model: Some(model.into()),
        capture_date: Some(capture_date),
        ..PhotoMetadata::default()
    };
    add("1.jpg", canon("Canon EOS 5D", JUNE_15 + 23 * HOUR_MS), None, None);
    add("2.jpg", canon("Canon EOS 5D Mark II", JUNE_15 + DAY_MS), None, None);
    add("3.jpg", canon("Canon EOS 5D", JUNE_15 + 3 * DAY_MS - 60_000), None, None);
    add("4.jpg", canon("Canon EOS 5D", JUNE_15 + 3 * DAY_MS), None, None);
    // Imported at 00:30 on the 16th local time, which is still the 15th in UTC.
    add("5.jpg", PhotoMetadata::default(), Some(JUNE_15 + DAY_MS + 30 * 60_000 - 14 * HOUR_MS), None);
    add("6.jpg", PhotoMetadata { make: Some("NIKON CORPORATION".into()), model: Some("NIKON D850".into()), ..PhotoMetadata::default() }, None, Some(1));

    let names = |filters: Vec<Filter>| -> Vec<String> {
        let query = PhotoQuery { filter: Filter::All { filters }, sort: SortKey::FileName, ..PhotoQuery::default() };
        catalog.query(&query).unwrap().into_iter().map(|photo| photo.file_name).collect()
    };
    let camera = |name: &str| Filter::Text { field: TextField::Camera, op: TextOp::Eq, value: name.into() };
    let from = Filter::Number { field: NumberField::CaptureDate, op: NumberOp::Gte, value: (JUNE_15 + DAY_MS) as f64 };
    let to = Filter::Number { field: NumberField::CaptureDate, op: NumberOp::Lte, value: (JUNE_15 + 3 * DAY_MS - 1) as f64 };

    assert_eq!(catalog.camera_names().unwrap(), ["Canon EOS 5D", "Canon EOS 5D Mark II"]);
    assert_eq!(names(vec![camera("Canon EOS 5D")]), ["1.jpg", "3.jpg", "4.jpg"]);
    assert_eq!(names(vec![from.clone(), to.clone()]), ["2.jpg", "3.jpg", "5.jpg"]);
    assert_eq!(names(vec![from]), ["2.jpg", "3.jpg", "4.jpg", "5.jpg"]);
    assert_eq!(names(vec![to, camera("canon eos 5d")]), ["1.jpg", "3.jpg"]);
    // Sorting by capture date uses the same time.
    let by_date: Vec<String> = catalog.query(&PhotoQuery::default()).unwrap().into_iter().map(|photo| photo.file_name).collect();
    assert_eq!(by_date, ["1.jpg", "2.jpg", "5.jpg", "3.jpg", "4.jpg"]);
}
