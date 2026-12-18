//! ICC profiles of the output spaces, built and encoded by moxcms (replaces the web app's own
//! profile writer, `src/modules/export/icc.ts`). Every exported file embeds one: without it the
//! colours of a wide-gamut file are undefined.

use std::sync::OnceLock;

use moxcms::{ColorDateTime, ColorProfile, LocalizableString, ProfileText};

use crate::settings::OutputSpace;
use crate::ExportError;

fn build(space: OutputSpace) -> Result<Vec<u8>, String> {
    let mut profile = match space {
        OutputSpace::Srgb => ColorProfile::new_srgb(),
        OutputSpace::DisplayP3 => ColorProfile::new_display_p3(),
        OutputSpace::AdobeRgb => {
            // "Adobe RGB" is a trademark: same primaries, white and gamma, neutral name (as the web app).
            let mut p = ColorProfile::new_adobe_rgb();
            p.description = Some(ProfileText::Localizable(vec![LocalizableString::new("en".into(), "US".into(), "Compatible with Adobe RGB (1998)".into())]));
            p
        }
    };
    // A fixed creation date keeps exports deterministic (moxcms would write the current time).
    profile.creation_date_time = ColorDateTime { year: 2024, month: 1, day_of_the_month: 1, hours: 0, minutes: 0, seconds: 0 };
    profile.encode().map_err(|e| format!("{e:?}"))
}

/// The encoded ICC profile for an output space (built once per space).
pub fn icc_profile(space: OutputSpace) -> Result<&'static [u8], ExportError> {
    static CACHE: [OnceLock<Result<Vec<u8>, String>>; 3] = [OnceLock::new(), OnceLock::new(), OnceLock::new()];
    let slot = &CACHE[space as usize];
    match slot.get_or_init(|| build(space)) {
        Ok(bytes) => Ok(bytes),
        Err(e) => Err(ExportError::Encode(format!("ICC profile: {e}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pe_develop::color::{apply_mat3, mul_mat3, Mat3};

    const SPACES: [OutputSpace; 3] = [OutputSpace::Srgb, OutputSpace::DisplayP3, OutputSpace::AdobeRgb];

    /// Bradford adaptation from D65 to the D50 profile connection space (ICC.1 Annex E).
    fn d65_to_d50() -> Mat3 {
        [1.0478112, 0.0228866, -0.0501270, 0.0295424, 0.9904844, -0.0170491, -0.0092345, 0.0150436, 0.7521316]
    }

    #[test]
    fn profiles_match_the_colour_maths_of_the_output_stage() {
        for space in SPACES {
            let profile = ColorProfile::new_from_slice(icc_profile(space).unwrap()).unwrap();
            // Colorants: our RGB → XYZ matrix, adapted to D50 (the ICC 4-digit fixed-point precision).
            let ours = mul_mat3(&d65_to_d50(), &space.color_space().xyz_from());
            let theirs = profile.colorant_matrix();
            for r in 0..3 {
                for c in 0..3 {
                    let t = theirs.v[r][c];
                    assert!((ours[r * 3 + c] - t).abs() < 2e-3, "{space:?} colorant [{r}][{c}]: {} vs {t}", ours[r * 3 + c]);
                }
            }
            // The profile's white is D50.
            let white = apply_mat3(&ours, [1.0, 1.0, 1.0]);
            assert!((white[0] - 0.9642).abs() < 1e-3 && (white[1] - 1.0).abs() < 1e-3 && (white[2] - 0.8249).abs() < 1e-3);
            // Transfer curve: the profile linearises what the output stage encoded.
            let trc = profile.red_trc.as_ref().unwrap();
            for v in [0.001, 0.02, 0.18, 0.5, 0.9] {
                let encoded = space.encode(v);
                let back = trc_eval(trc, encoded);
                assert!((back - v).abs() < 1e-4, "{space:?} curve at {v}: {back}");
            }
        }
    }

    #[test]
    fn adobe_rgb_profile_has_a_neutral_name() {
        let profile = ColorProfile::new_from_slice(icc_profile(OutputSpace::AdobeRgb).unwrap()).unwrap();
        let Some(ProfileText::Localizable(texts)) = profile.description else { panic!("no description") };
        assert_eq!(texts[0].value, "Compatible with Adobe RGB (1998)");
    }

    /// Encoded → linear through an ICC tone curve (parametric or gamma, as moxcms writes them).
    fn trc_eval(trc: &moxcms::ToneReprCurve, x: f64) -> f64 {
        match trc {
            moxcms::ToneReprCurve::Parametric(p) => {
                let p: Vec<f64> = p.iter().map(|&v| v as f64).collect();
                match p.len() {
                    1 => x.powf(p[0]),
                    5 => if x >= p[4] { (p[1] * x + p[2]).powf(p[0]) } else { p[3] * x },
                    n => panic!("unexpected parametric curve with {n} parameters"),
                }
            }
            moxcms::ToneReprCurve::Lut(t) if t.len() == 1 => x.powf(t[0] as f64 / 256.0),
            moxcms::ToneReprCurve::Lut(t) => {
                let pos = x * (t.len() - 1) as f64;
                let i = (pos.floor() as usize).min(t.len() - 2);
                let f = pos - i as f64;
                (t[i] as f64 * (1.0 - f) + t[i + 1] as f64 * f) / 65535.0
            }
        }
    }
}
