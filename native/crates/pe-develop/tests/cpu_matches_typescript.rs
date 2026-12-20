//! The Rust CPU renderer must give the same values as the TypeScript CPU reference renderer
//! (the specification of the pipeline) for every golden case.

mod common;

use pe_develop::color::ColorSpace;
use pe_develop::cpu::render_cpu;
use pe_develop::params::build_render_params;

/// f32 storage between stages and f64 maths on both sides: differences are rounding only.
const TOLERANCE: f32 = 2e-6;

#[test]
fn every_golden_case_matches() {
    let golden = common::load();
    assert!(golden.cases.len() >= 15);
    for case in &golden.cases {
        let common::Prepared { image, context, settings } = case.prepare(&golden);
        let params = build_render_params(&settings, &context);
        let out = render_cpu(&image, &params, ColorSpace::Srgb);
        assert_eq!((out.width, out.height), (case.width, case.height), "{}: output size", case.name);
        let (de, ie) = common::max_diff(&out.encoded, &case.encoded);
        let (ds, is) = common::max_diff(&out.output, &case.srgb);
        println!("{:<28} encoded max diff {de:.2e}  sRGB max diff {ds:.2e}", case.name);
        assert!(de <= TOLERANCE, "{}: encoded value {ie} differs by {de} (rust {} vs ts {})", case.name, out.encoded[ie], case.encoded[ie]);
        assert!(ds <= TOLERANCE, "{}: sRGB value {is} differs by {ds} (rust {} vs ts {})", case.name, out.output[is], case.srgb[is]);
        match (&out.alpha, &case.alpha) {
            (Some(got), Some(want)) => {
                let (da, ia) = common::max_diff(got, want);
                println!("{:<28} alpha max diff {da:.2e}", "");
                assert!(da <= TOLERANCE, "{}: alpha {ia} differs by {da}", case.name);
            }
            (None, None) => {}
            _ => panic!("{}: alpha {} in Rust, {} in TypeScript", case.name, out.alpha.is_some(), case.alpha.is_some()),
        }
    }
}

#[test]
fn the_cases_actually_change_the_photo() {
    // Guards against a golden file where every case renders the same picture.
    let golden = common::load();
    let default = &golden.cases.iter().find(|c| c.name == "default").unwrap().srgb;
    // A crop changes the size, which the CPU test checks; compare the cases of the same size.
    let same_photo = |c: &&common::GoldenCase| c.image.is_none() && (c.width, c.height) == (golden.width, golden.height);
    for case in golden.cases.iter().filter(same_photo).filter(|c| c.name != "default") {
        let (d, _) = common::max_diff(default, &case.srgb);
        assert!(d > 0.02, "{} looks like the default render", case.name);
    }
}
