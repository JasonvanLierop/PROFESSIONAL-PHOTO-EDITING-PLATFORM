//! Colour profiles. Port of `src/modules/develop/profiles.ts`; keep the two in step.
//!
//! A profile is the starting point of the colour/tone rendering. The user's sliders are never
//! changed by it: the renderer adds the profile's look (scaled by Profile Amount) on top of them.
//! - `raw_contrast` is the base tone rendering for scene-linear RAW data; display-rendered images
//!   (JPEG/PNG/TIFF) do not get it.
//! - The look is a set of setting offsets that define the profile's character.

use crate::settings::{clamp_or_zero, DevelopSettings, GradeWheel};

pub struct Profile {
    pub id: &'static str,
    pub raw_contrast: f64,
    /// Adds the look to `effective`, scaled by `amount` (Profile Amount / 100). `user` is the
    /// user's own settings, for the colour-grading hue rule (see [`grade_wheel`]).
    look: fn(effective: &mut DevelopSettings, user: &DevelopSettings, amount: f64),
}

pub const PROFILES: [Profile; 9] = [
    Profile { id: "standard", raw_contrast: 25.0, look: |_, _, _| {} },
    Profile { id: "neutral", raw_contrast: 5.0, look: |s, _, a| s.color.saturation += -8.0 * a },
    Profile {
        id: "vivid",
        raw_contrast: 35.0,
        look: |s, _, a| {
            s.color.saturation += 15.0 * a;
            s.color.vibrance += 10.0 * a;
        },
    },
    Profile {
        id: "portrait",
        raw_contrast: 15.0,
        look: |s, _, a| {
            let m = &mut s.color_mixer;
            m.orange.saturation += -8.0 * a;
            m.orange.luminance += 6.0 * a;
            m.red.hue += 4.0 * a;
            m.red.saturation += -5.0 * a;
        },
    },
    Profile {
        id: "landscape",
        raw_contrast: 30.0,
        look: |s, _, a| {
            s.color.vibrance += 12.0 * a;
            let m = &mut s.color_mixer;
            m.green.saturation += 12.0 * a;
            m.blue.saturation += 10.0 * a;
            m.blue.luminance += -6.0 * a;
            m.aqua.saturation += 8.0 * a;
        },
    },
    Profile {
        id: "monochrome",
        raw_contrast: 30.0,
        look: |s, _, a| {
            // Booleans of a look apply as soon as the amount is above zero.
            if a > 0.0 {
                s.black_and_white.enabled = true;
            }
        },
    },
    Profile {
        id: "matte",
        raw_contrast: 15.0,
        look: |s, _, a| {
            s.tone_curve.shadows += 30.0 * a;
            s.tone_curve.highlights += -15.0 * a;
            s.light.blacks += 20.0 * a;
            s.color.saturation += -10.0 * a;
        },
    },
    Profile {
        id: "cinematic",
        raw_contrast: 30.0,
        look: |s, user, a| {
            grade_wheel(&mut s.color_grading.shadows, &user.color_grading.shadows, 195.0, 25.0, a);
            grade_wheel(&mut s.color_grading.highlights, &user.color_grading.highlights, 38.0, 22.0, a);
            s.color.saturation += -6.0 * a;
        },
    },
    Profile {
        id: "vintage",
        raw_contrast: 10.0,
        look: |s, user, a| {
            s.tone_curve.shadows += 25.0 * a;
            s.white_balance.temperature += 10.0 * a;
            s.color.saturation += -18.0 * a;
            grade_wheel(&mut s.color_grading.midtones, &user.color_grading.midtones, 40.0, 12.0, a);
        },
    },
];

/// A colour-grading wheel of a look. Its hue is set, not added, but never over a wheel the user
/// is already using (saturation above zero), so the user's own grading wins. The saturation is
/// an offset like every other look value.
fn grade_wheel(wheel: &mut GradeWheel, user: &GradeWheel, hue: f64, saturation: f64, amount: f64) {
    if user.saturation == 0.0 {
        wheel.hue = hue;
    }
    wheel.saturation += saturation * amount;
}

pub fn is_known_profile(id: &str) -> bool {
    PROFILES.iter().any(|p| p.id == id)
}

/// The profile with this id; Standard for an unknown id (as in the web app).
pub fn find_profile(id: &str) -> &'static Profile {
    PROFILES.iter().find(|p| p.id == id).unwrap_or(&PROFILES[0])
}

/// The settings the renderer actually uses: the user's settings plus the profile's look, then
/// clamped. Also returns the base contrast that is folded into the tone LUT.
pub fn resolve_effective_settings(settings: &DevelopSettings, is_raw: bool) -> (DevelopSettings, f64) {
    let profile = find_profile(&settings.profile);
    // Clamped like the Amount slider, so an out-of-range amount cannot overdrive the look.
    let amount = clamp_or_zero(settings.profile_amount, 0.0, 200.0) / 100.0;
    let mut effective = settings.clone();
    (profile.look)(&mut effective, settings, amount);
    let base_contrast = if is_raw { profile.raw_contrast * amount } else { 0.0 };
    (effective.clamped(), base_contrast)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_user_grading_wins_over_the_look_hue() {
        let mut user = DevelopSettings { profile: "cinematic".into(), ..Default::default() };
        user.color_grading.shadows = GradeWheel { hue: 300.0, saturation: 10.0, luminance: 0.0 };
        let (s, _) = resolve_effective_settings(&user, false);
        assert_eq!((s.color_grading.shadows.hue, s.color_grading.shadows.saturation), (300.0, 35.0));
        assert_eq!((s.color_grading.highlights.hue, s.color_grading.highlights.saturation), (38.0, 22.0));
    }

    #[test]
    fn the_amount_is_clamped_to_its_slider_range() {
        let vintage = |profile_amount| DevelopSettings { profile: "vintage".into(), profile_amount, ..Default::default() };
        assert_eq!(resolve_effective_settings(&vintage(260.0), true), resolve_effective_settings(&vintage(200.0), true));
        assert_eq!(resolve_effective_settings(&vintage(-50.0), true), resolve_effective_settings(&vintage(0.0), true));
        assert_eq!(resolve_effective_settings(&vintage(f64::NAN), true), resolve_effective_settings(&vintage(0.0), true));
    }

    #[test]
    fn unknown_profiles_render_as_standard() {
        let user = DevelopSettings { profile: "does-not-exist".into(), ..Default::default() };
        let (s, contrast) = resolve_effective_settings(&user, true);
        assert_eq!(contrast, 25.0);
        assert_eq!(s.color, DevelopSettings::default().color);
    }
}
