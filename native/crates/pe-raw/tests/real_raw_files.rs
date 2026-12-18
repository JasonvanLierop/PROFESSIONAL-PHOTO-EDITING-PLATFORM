//! Decodes the real RAW samples of the web app's test suite (downloaded by `npm run fixtures`
//! into tests/fixtures/raw). Without them the test fails, unless PE_ALLOW_NO_FIXTURES=1 is set.

use std::path::PathBuf;

use pe_raw::{open_file, OpenOptions};

fn fixtures() -> Option<PathBuf> {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../tests/fixtures/raw");
    if dir.join("canon-5d-mark-ii.cr2").exists() {
        return Some(dir);
    }
    if std::env::var("PE_ALLOW_NO_FIXTURES").as_deref() == Ok("1") {
        eprintln!("RAW test NOT RUN: run `npm run fixtures` in the repository root first");
        return None;
    }
    panic!("RAW samples missing: run `npm run fixtures` in the repository root (or set PE_ALLOW_NO_FIXTURES=1)");
}

#[test]
fn decodes_every_sample_to_a_plausible_linear_image() {
    let Some(dir) = fixtures() else { return };
    for (file, make) in [
        ("canon-5d-mark-ii.cr2", "Canon"),
        ("nikon-iss030.nef", "Nikon"),
        ("sony.arw", "Sony"),
        ("canon-eos-m50.cr3", "Canon"),
        ("canon-eos-m50-craw.cr3", "Canon"),
    ] {
        let photo = open_file(&dir.join(file), OpenOptions::default()).unwrap_or_else(|e| panic!("{file}: {e}"));
        let img = &photo.image;
        let n = (img.width * img.height) as usize;
        assert!(photo.is_raw && img.width > 1000 && img.height > 500, "{file}: {}×{}", img.width, img.height);
        assert_eq!(img.data.len(), n * 4);
        assert!(photo.info.make.contains(make), "{file}: make {:?}", photo.info.make);
        // Linear, not auto-brightened: the mean is low but not black, nothing is negative.
        let mean: f64 = img.data.chunks_exact(4).map(|p| (p[0] + p[1] + p[2]) as f64 / 3.0).sum::<f64>() / n as f64;
        assert!(mean > 0.003 && mean < 0.6, "{file}: mean {mean}");
        assert!(img.data.iter().all(|v| *v >= 0.0 && v.is_finite()));
        println!("{file:<26} {} × {}  {} {}  ISO {}  mean {mean:.4}  {:.0} ms", img.width, img.height, photo.info.make, photo.info.model, photo.info.iso, photo.decode_ms);
    }
}

#[test]
fn half_size_halves_the_image() {
    let Some(dir) = fixtures() else { return };
    let path = dir.join("canon-5d-mark-ii.cr2");
    let full = open_file(&path, OpenOptions::default()).unwrap();
    let half = open_file(&path, OpenOptions { half_size: true, ..OpenOptions::default() }).unwrap();
    assert_eq!(half.image.width, full.image.width.div_ceil(2));
    assert!(half.decode_ms < full.decode_ms);
}
