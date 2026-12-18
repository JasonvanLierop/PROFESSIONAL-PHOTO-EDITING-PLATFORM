//! Auto white balance and the lateral CA measurement must give the TypeScript results
//! (`measureAutoWhiteBalance`, `measureLateralCa` in auto.ts) on every golden input image.

mod common;

use pe_develop::auto::{measure_auto_white_balance, measure_lateral_ca, LateralCa};

#[test]
fn measurements_match() {
    let golden = common::load();
    assert!(golden.auto.iter().any(|a| a.lateral_ca.red != 0.0 && a.lateral_ca.blue != 0.0), "covers a non-trivial CA measurement");
    for want in &golden.auto {
        let image = golden.named_image(&want.image);
        let gains = measure_auto_white_balance(&image);
        let ca = measure_lateral_ca(&image);
        println!("{:<10} white balance {gains:?}  lateral CA {ca:?}", want.image);
        // The same f64 operations in the same order: equal to the last bit.
        assert_eq!(gains, want.white_balance, "{}: white balance", want.image);
        assert_eq!(ca, LateralCa::from(&want.lateral_ca), "{}: lateral CA", want.image);
    }
}
