//! Retouching (heal, clone, content-aware removal, red eye) must give the same pixels as the
//! TypeScript reference, on images large enough for every path of the removal fill. The full
//! renders with retouch spots are in cpu_matches_typescript.rs.

mod common;

use pe_develop::retouch::{apply_retouch, RetouchPatcher};

#[test]
fn spots_draw_the_same_pixels() {
    let golden = common::load();
    assert!(golden.retouch.len() >= 6);
    for case in &golden.retouch {
        let image = golden.retouch_image(case.width, case.height);
        let out = apply_retouch(&image, &case.spots);
        let mut worst = 0f32;
        for (k, region) in case.regions.iter().enumerate() {
            let width = (region.x1 - region.x0) as usize;
            let got: Vec<f32> = (region.y0..region.y1)
                .flat_map(|y| {
                    let start = (y * case.width + region.x0) as usize * 4;
                    out.data[start..start + width * 4].chunks_exact(4).flat_map(|px| [px[0], px[1], px[2]]).collect::<Vec<_>>()
                })
                .collect();
            let (d, i) = common::max_diff(&got, &region.rgb);
            assert!(d == 0.0, "{} spot {k}: value {i} differs by {d} (rust {} vs ts {})", case.name, got[i], region.rgb[i]);
            worst = worst.max(d);
        }
        println!("{:<24} {} × {}: max diff {worst:.2e}", case.name, case.width, case.height);

        // A patcher drawing the spots one by one ends with the same image.
        let mut patcher = RetouchPatcher::default();
        let mut copy = image.clone();
        for n in 1..=case.spots.len() {
            for patch in patcher.update(&image, &case.spots[..n]) {
                patch.write_into(&mut copy);
            }
        }
        assert!(copy.data == out.data, "{}: patched one spot at a time", case.name);
    }
}
