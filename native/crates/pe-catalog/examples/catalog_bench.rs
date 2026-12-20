//! Timings for a large library: imports synthetic files (20,000 by default), then runs a smart
//! collection, a full-text search and the other queries the library view makes.
//!
//! cargo run --release -p pe-catalog --example catalog_bench [-- <files>]

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use pe_catalog::{
    AlbumKind, Catalog, FileInfo, FileKind, FileType, Filter, ImportOptions, NumberField, NumberOp, PhotoMetadata, PhotoQuery, PickFlag, SortKey, TextField, TextOp,
};

const CAMERAS: [(&str, &str); 3] = [("Canon", "Canon EOS R5"), ("SONY", "ILCE-7M4"), ("NIKON CORPORATION", "NIKON Z 8")];
const KEYWORDS: [&str; 6] = ["beach", "city", "family", "mountain", "night", "wedding"];
/// 2024-01-01T00:00:00Z in the capture-date encoding.
const START: i64 = 1_704_067_200_000;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let count: u32 = std::env::args().nth(1).map(|n| n.parse()).transpose()?.unwrap_or(20_000);
    let root = std::env::temp_dir().join(format!("pe-catalog-bench-{}", std::process::id()));
    let result = run(&root, count);
    let _ = fs::remove_dir_all(&root);
    result
}

fn run(root: &Path, count: u32) -> Result<(), Box<dyn std::error::Error>> {
    let photos = root.join("Photos");
    let started = Instant::now();
    for i in 0..count {
        let folder = photos.join(format!("{}/{:02}", 2024 + i / 10_000, i / 500 % 12 + 1));
        fs::create_dir_all(&folder)?;
        // Every fourth file a CR3, the rest JPEGs; contents differ in their first bytes.
        let (name, mut bytes) = if i % 4 == 0 { (format!("IMG_{i:05}.CR3"), b"\x00\x00\x00\x18ftypcrx ".to_vec()) } else { (format!("IMG_{i:05}.JPG"), vec![0xff, 0xd8, 0xff, 0xe0]) };
        bytes.extend(i.to_le_bytes());
        bytes.resize(4096, 0);
        fs::write(folder.join(name), bytes)?;
    }
    println!("{count} synthetic files written in {:.1?}", started.elapsed());

    let catalog = Catalog::open(root.join("bench.pecatalog"))?;
    catalog.set_develop_defaults(&serde_json::json!({ "exposure": 0 }), &serde_json::json!({ "exposure": 0, "sharpening": 0 }))?;
    let reader = |path: &Path, _: &FileType| -> Result<FileInfo, String> { Ok(synthetic_metadata(path)) };
    let options = ImportOptions { metadata_reader: Some(&reader), ..ImportOptions::default() };

    let (report, import) = timed(|| catalog.import(std::slice::from_ref(&photos), &options, &mut |_| {}))?;
    assert_eq!(report.imported.len(), count as usize, "{:?}", report.failed.first());
    let (again, reimport) = timed(|| catalog.import(std::slice::from_ref(&photos), &options, &mut |_| {}))?;
    assert_eq!(again.unchanged, count as usize);
    // Some library work: ratings and picks on a third of the photos.
    let (_, rate) = timed(|| {
        let some: Vec<String> = report.imported.iter().step_by(3).cloned().collect();
        catalog.set_rating(&some, 4)?;
        catalog.set_flag(&some[..some.len() / 2], Some(PickFlag::Pick))
    })?;

    let smart = Filter::All {
        filters: vec![
            Filter::Kind { value: FileKind::Raw },
            Filter::Number { field: NumberField::Rating, op: NumberOp::Gte, value: 3.0 },
            Filter::Number { field: NumberField::Iso, op: NumberOp::Gte, value: 800.0 },
            Filter::Text { field: TextField::Camera, op: TextOp::Eq, value: "canon eos r5".into() },
            Filter::Not { filter: Box::new(Filter::Flag { value: Some(PickFlag::Reject) }) },
        ],
    };
    let album = catalog.create_album("Good Canon RAW", AlbumKind::Smart, None, Some(smart))?;
    let in_album = Filter::Album { id: album.id };
    let first_page = |filter: Filter| PhotoQuery { filter, sort: SortKey::CaptureDate, descending: true, limit: Some(200), ..PhotoQuery::default() };
    let search = Filter::Search { text: "wedding img_1".into() };

    let (smart_count, smart_count_time) = timed(|| catalog.count(&PhotoQuery { filter: in_album.clone(), ..PhotoQuery::default() }))?;
    let (smart_page, smart_page_time) = timed(|| catalog.query(&first_page(in_album.clone())))?;
    let (search_count, search_count_time) = timed(|| catalog.count(&PhotoQuery { filter: search.clone(), ..PhotoQuery::default() }))?;
    let (search_page, search_page_time) = timed(|| catalog.query(&first_page(search.clone())))?;
    let (library_page, library_page_time) = timed(|| catalog.query(&PhotoQuery { limit: Some(200), collapse_stacks: true, ..PhotoQuery::default() }))?;
    let (all_ids, all_ids_time) = timed(|| catalog.query_ids(&PhotoQuery::default()))?;
    let (keywords, keywords_time) = timed(|| catalog.keywords())?;
    let (folders, folders_time) = timed(|| catalog.folders())?;
    drop(catalog);
    let size = fs::metadata(root.join("bench.pecatalog"))?.len();

    println!("import {count} files            {:>9.1?}  ({:.0} files/s)", import, f64::from(count) / import.as_secs_f64());
    println!("import again (unchanged)        {reimport:>9.1?}");
    println!("rate and pick {} photos        {rate:>9.1?}", count.div_ceil(3));
    println!("smart collection: count {smart_count:>6}  {smart_count_time:>9.1?}");
    println!("smart collection: first {:>4}    {smart_page_time:>9.1?}", smart_page.len());
    println!("search: count {search_count:>6}            {search_count_time:>9.1?}");
    println!("search: first {:>4}              {search_page_time:>9.1?}", search_page.len());
    println!("library: first {:>4} (stacks)    {library_page_time:>9.1?}", library_page.len());
    println!("library: all {} ids          {all_ids_time:>9.1?}", all_ids.len());
    println!("keyword list ({})              {keywords_time:>9.1?}", keywords.len());
    println!("folder list ({})              {folders_time:>9.1?}", folders.len());
    println!("catalogue file                  {:>6.1} MiB", size as f64 / 1_048_576.0);
    Ok(())
}

fn timed<T, E>(work: impl FnOnce() -> Result<T, E>) -> Result<(T, Duration), E> {
    let started = Instant::now();
    let value = work()?;
    Ok((value, started.elapsed()))
}

/// What a metadata reader could find in file number `i`.
fn synthetic_metadata(path: &Path) -> FileInfo {
    let name = path.file_stem().and_then(|stem| stem.to_str()).unwrap_or_default();
    let i: i64 = name.trim_start_matches("IMG_").parse().unwrap_or(0);
    let (make, model) = CAMERAS[(i % 3) as usize];
    let at = |n: i64| KEYWORDS[(n % KEYWORDS.len() as i64) as usize].to_string();
    FileInfo {
        metadata: PhotoMetadata {
            make: Some(make.into()),
            model: Some(model.into()),
            lens: Some(format!("{} mm", [24, 35, 50, 85][(i % 4) as usize])),
            iso: Some([100.0, 400.0, 800.0, 3200.0, 6400.0][(i % 5) as usize]),
            aperture: Some(2.8),
            shutter: Some(1.0 / 250.0),
            capture_date: Some(START + i * 90_000),
            keywords: vec![at(i), at(i / 7)],
            ..PhotoMetadata::default()
        },
        width: 6000,
        height: 4000,
        scene_linear: false,
    }
}
