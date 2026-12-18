//! Develop settings: the part of `DevelopSettings` (src/modules/develop/settings.ts) that the Rust
//! port renders so far. The JSON shape is the same as in `.pepedit` files, so a settings object
//! written by the web app deserialises here; fields this port does not know are ignored by serde
//! and reported by [`unsupported_settings`], never silently dropped.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::masks::settings::{sanitize_masks, ComponentShape, Mask};
use crate::masks::{missing_ai_planes, AiPlanes};
use crate::profiles::is_known_profile;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct CurvePoint {
    pub x: f64,
    pub y: f64,
}

pub fn identity_curve() -> Vec<CurvePoint> {
    vec![CurvePoint { x: 0.0, y: 0.0 }, CurvePoint { x: 255.0, y: 255.0 }]
}

/// True when the point curve is the identity line.
pub fn is_identity_curve(points: &[CurvePoint]) -> bool {
    points.iter().all(|p| (p.x - p.y).abs() < 1e-6)
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct WhiteBalance {
    pub mode: String,
    pub temperature: f64,
    pub tint: f64,
}

impl Default for WhiteBalance {
    fn default() -> Self {
        WhiteBalance { mode: "asShot".into(), temperature: 0.0, tint: 0.0 }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Light {
    pub exposure: f64,
    pub contrast: f64,
    pub highlights: f64,
    pub shadows: f64,
    pub whites: f64,
    pub blacks: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ToneCurve {
    pub highlights: f64,
    pub lights: f64,
    pub darks: f64,
    pub shadows: f64,
    pub shadow_split: f64,
    pub midtone_split: f64,
    pub highlight_split: f64,
    pub master: Vec<CurvePoint>,
    pub red: Vec<CurvePoint>,
    pub green: Vec<CurvePoint>,
    pub blue: Vec<CurvePoint>,
}

impl Default for ToneCurve {
    fn default() -> Self {
        ToneCurve {
            highlights: 0.0,
            lights: 0.0,
            darks: 0.0,
            shadows: 0.0,
            shadow_split: 25.0,
            midtone_split: 50.0,
            highlight_split: 75.0,
            master: identity_curve(),
            red: identity_curve(),
            green: identity_curve(),
            blue: identity_curve(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Color {
    pub vibrance: f64,
    pub saturation: f64,
}

/// One value per colour band, serialised as `{ "red": …, "orange": …, … }` like the web app's
/// `Record<ColorBand, T>`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Bands<T> {
    pub red: T,
    pub orange: T,
    pub yellow: T,
    pub green: T,
    pub aqua: T,
    pub blue: T,
    pub purple: T,
    pub magenta: T,
}

impl<T> Bands<T> {
    /// The bands in pipeline order (COLOR_BANDS in settings.ts, BAND_HUES in params.ts).
    pub fn as_array(&self) -> [&T; 8] {
        [&self.red, &self.orange, &self.yellow, &self.green, &self.aqua, &self.blue, &self.purple, &self.magenta]
    }

    pub fn as_array_mut(&mut self) -> [&mut T; 8] {
        [&mut self.red, &mut self.orange, &mut self.yellow, &mut self.green, &mut self.aqua, &mut self.blue, &mut self.purple, &mut self.magenta]
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HslAdjustment {
    pub hue: f64,
    pub saturation: f64,
    pub luminance: f64,
}

/// A Point Color swatch (src/modules/develop/pointColor.ts): the picked colour as HSV in the
/// encoded working space and the shifts applied to colours close to it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct PointColor {
    pub id: String,
    /// Degrees, 0..360.
    pub hue: f64,
    pub saturation: f64,
    pub value: f64,
    /// -100..100 each.
    pub hue_shift: f64,
    pub saturation_shift: f64,
    pub luminance_shift: f64,
    /// 0..100: how far from the picked colour still counts.
    pub range: f64,
}

impl Default for PointColor {
    /// The fallbacks of `sanitizePointColors`.
    fn default() -> Self {
        PointColor { id: String::new(), hue: 0.0, saturation: 0.5, value: 0.5, hue_shift: 0.0, saturation_shift: 0.0, luminance_shift: 0.0, range: 50.0 }
    }
}

impl PointColor {
    /// True when the swatch changes something (`pointColorActive`).
    pub fn is_active(&self) -> bool {
        self.hue_shift != 0.0 || self.saturation_shift != 0.0 || self.luminance_shift != 0.0
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BlackAndWhite {
    pub enabled: bool,
    /// Per-band grey mix, -100..100.
    pub mix: Bands<f64>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GradeWheel {
    /// Degrees, 0..360.
    pub hue: f64,
    /// 0..100
    pub saturation: f64,
    /// -100..100
    pub luminance: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ColorGrading {
    pub shadows: GradeWheel,
    pub midtones: GradeWheel,
    pub highlights: GradeWheel,
    pub global: GradeWheel,
    /// 0..100, overlap of the three tonal ranges.
    pub blending: f64,
    /// -100..100, shifts the split between shadows and highlights.
    pub balance: f64,
}

impl Default for ColorGrading {
    fn default() -> Self {
        let wheel = GradeWheel::default();
        ColorGrading { shadows: wheel, midtones: wheel, highlights: wheel, global: wheel, blending: 50.0, balance: 0.0 }
    }
}

/// Post-crop vignette.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Vignette {
    /// -100..100 (negative darkens).
    pub amount: f64,
    /// 0..100
    pub midpoint: f64,
    /// -100..100
    pub roundness: f64,
    /// 0..100
    pub feather: f64,
    /// 0..100, protects highlights inside a dark vignette.
    pub highlights: f64,
}

impl Default for Vignette {
    fn default() -> Self {
        Vignette { amount: 0.0, midpoint: 50.0, roundness: 0.0, feather: 50.0, highlights: 0.0 }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Grain {
    /// 0..100 each.
    pub amount: f64,
    pub size: f64,
    pub roughness: f64,
}

impl Default for Grain {
    fn default() -> Self {
        Grain { amount: 0.0, size: 25.0, roughness: 50.0 }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Effects {
    /// -100..100 each.
    pub texture: f64,
    pub clarity: f64,
    pub dehaze: f64,
    pub vignette: Vignette,
    pub grain: Grain,
}

/// Bloom: highlights spread a soft glow. 0..100 each.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Glow {
    pub amount: f64,
    pub threshold: f64,
    pub size: f64,
}

impl Default for Glow {
    fn default() -> Self {
        Glow { amount: 0.0, threshold: 70.0, size: 50.0 }
    }
}

/// Red-orange fringe around bright areas, as from film without an anti-halation layer. 0..100.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Halation {
    pub amount: f64,
    pub size: f64,
}

impl Default for Halation {
    fn default() -> Self {
        Halation { amount: 0.0, size: 40.0 }
    }
}

/// Diffusion: a blurred copy lightens the image (dreamy, lower micro-contrast). 0..100.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SoftFocus {
    pub amount: f64,
    pub size: f64,
}

impl Default for SoftFocus {
    fn default() -> Self {
        SoftFocus { amount: 0.0, size: 50.0 }
    }
}

/// Coloured light washing in from one edge. Amount 0..100, hue 0..360°, angle 0..360°
/// (0: from the right).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LightLeak {
    pub amount: f64,
    pub hue: f64,
    pub angle: f64,
}

impl Default for LightLeak {
    fn default() -> Self {
        LightLeak { amount: 0.0, hue: 25.0, angle: 0.0 }
    }
}

/// Lens flare: a bright core, halo and ring at (x, y), 0..100 % of the frame. Amount 0..100.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Flare {
    pub amount: f64,
    pub x: f64,
    pub y: f64,
}

impl Default for Flare {
    fn default() -> Self {
        Flare { amount: 0.0, x: 75.0, y: 25.0 }
    }
}

/// Two-colour toning: shadows toward one hue, highlights toward another. Amount 0..100, hues
/// 0..360°.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Duotone {
    pub amount: f64,
    pub shadow_hue: f64,
    pub highlight_hue: f64,
}

impl Default for Duotone {
    fn default() -> Self {
        Duotone { amount: 0.0, shadow_hue: 220.0, highlight_hue: 40.0 }
    }
}

/// Tilt-shift (miniature look): a sharp band at `angle`° (0: horizontal, 0..180) that blurs
/// more with distance. `position`: where the band crosses the frame, across the band; `amount`:
/// the strongest blur; `width`: the band's thickness. 0..100 each.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TiltShift {
    pub amount: f64,
    pub position: f64,
    pub angle: f64,
    pub width: f64,
}

impl Default for TiltShift {
    fn default() -> Self {
        TiltShift { amount: 0.0, position: 55.0, angle: 0.0, width: 20.0 }
    }
}

/// Creative Studio looks, applied after the masks and before sharpening, vignette and grain.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Creative {
    pub glow: Glow,
    pub halation: Halation,
    pub soft_focus: SoftFocus,
    pub light_leak: LightLeak,
    pub flare: Flare,
    pub duotone: Duotone,
    pub tilt_shift: TiltShift,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Sharpening {
    /// 0..150
    pub amount: f64,
    /// 0.5..3 pixels (at full resolution).
    pub radius: f64,
    /// 0..100: low values suppress halos.
    pub detail: f64,
    /// 0..100: restricts sharpening to edges.
    pub masking: f64,
}

impl Default for Sharpening {
    fn default() -> Self {
        Sharpening { amount: 0.0, radius: 1.0, detail: 25.0, masking: 0.0 }
    }
}

/// All 0..100.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct NoiseReduction {
    pub luminance: f64,
    pub luminance_detail: f64,
    pub luminance_contrast: f64,
    pub color: f64,
    pub color_detail: f64,
    pub color_smoothness: f64,
}

impl Default for NoiseReduction {
    fn default() -> Self {
        NoiseReduction { luminance: 0.0, luminance_detail: 50.0, luminance_contrast: 0.0, color: 0.0, color_detail: 50.0, color_smoothness: 50.0 }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Detail {
    pub sharpening: Sharpening,
    pub noise_reduction: NoiseReduction,
}

/// Camera calibration: shifts the primaries of the colour pipeline. All -100..100.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Calibration {
    pub shadow_tint: f64,
    pub red_hue: f64,
    pub red_saturation: f64,
    pub green_hue: f64,
    pub green_saturation: f64,
    pub blue_hue: f64,
    pub blue_saturation: f64,
}

/// Lens corrections. All -100..100 except `chromatic_aberration` (0..100).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Optics {
    /// Set by the preset importer; the renderer does not read it.
    pub lens_profile: bool,
    /// Positive corrects barrel distortion.
    pub distortion: f64,
    /// Positive brightens the corners (lens vignetting correction).
    pub vignetting: f64,
    /// Amount of the automatic lateral CA correction (needs a measurement of the image).
    pub chromatic_aberration: f64,
    /// Manual red/cyan and blue/yellow fringe correction.
    pub ca_red_cyan: f64,
    pub ca_blue_yellow: f64,
}

/// Perspective (Transform panel).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Geometry {
    /// -100..100 keystone corrections.
    pub vertical: f64,
    pub horizontal: f64,
    /// -10..10 degrees.
    pub rotate: f64,
    /// 50..150 %.
    pub scale: f64,
    /// -100..100.
    pub aspect: f64,
    /// -100..100 % of the half frame.
    pub offset_x: f64,
    pub offset_y: f64,
}

impl Default for Geometry {
    fn default() -> Self {
        Geometry { vertical: 0.0, horizontal: 0.0, rotate: 0.0, scale: 100.0, aspect: 0.0, offset_x: 0.0, offset_y: 0.0 }
    }
}

/// Crop rectangle (fractions 0..1 of the transformed image) and straighten angle.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Crop {
    pub left: f64,
    pub top: f64,
    pub right: f64,
    pub bottom: f64,
    /// Straighten angle in degrees, -45..45.
    pub angle: f64,
    /// The crop tool's aspect lock ("original", "free", "3:2", …). The rectangle already obeys
    /// it, so the renderer does not read it.
    pub aspect: String,
}

impl Default for Crop {
    fn default() -> Self {
        Crop { left: 0.0, top: 0.0, right: 1.0, bottom: 1.0, angle: 0.0, aspect: "original".into() }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct DevelopSettings {
    pub profile: String,
    pub profile_amount: f64,
    pub white_balance: WhiteBalance,
    pub light: Light,
    pub tone_curve: ToneCurve,
    pub color: Color,
    pub color_mixer: Bands<HslAdjustment>,
    pub point_colors: Vec<PointColor>,
    pub black_and_white: BlackAndWhite,
    pub color_grading: ColorGrading,
    pub effects: Effects,
    pub creative: Creative,
    pub detail: Detail,
    pub optics: Optics,
    pub calibration: Calibration,
    pub geometry: Geometry,
    pub crop: Crop,
    /// Local adjustments, applied in order (see masks/).
    pub masks: Vec<Mask>,
}

impl Default for DevelopSettings {
    fn default() -> Self {
        DevelopSettings {
            profile: "standard".into(),
            profile_amount: 100.0,
            white_balance: WhiteBalance::default(),
            light: Light::default(),
            tone_curve: ToneCurve::default(),
            color: Color::default(),
            color_mixer: Bands::default(),
            point_colors: Vec::new(),
            black_and_white: BlackAndWhite::default(),
            color_grading: ColorGrading::default(),
            effects: Effects::default(),
            creative: Creative::default(),
            detail: Detail::default(),
            optics: Optics::default(),
            calibration: Calibration::default(),
            geometry: Geometry::default(),
            crop: Crop::default(),
            masks: Vec::new(),
        }
    }
}

pub(crate) fn clamp_or_zero(v: f64, min: f64, max: f64) -> f64 {
    if v.is_finite() {
        v.clamp(min, max)
    } else {
        0.0
    }
}

fn clamp_all<'a>(values: impl IntoIterator<Item = &'a mut f64>, min: f64, max: f64) {
    for v in values {
        *v = clamp_or_zero(*v, min, max);
    }
}

impl DevelopSettings {
    /// Clamps every slider into its valid range (the RANGES table in settings.ts; non-finite
    /// values become 0, as in `clampSettings`). Point colours are not sliders and stay as they are.
    /// Masks are validated like the web app validates them on load (`sanitizeMasks`): settings can
    /// come from untrusted files, and the brush budget bounds the rasterisation work.
    pub fn clamped(&self) -> DevelopSettings {
        let mut s = self.clone();
        s.profile_amount = clamp_or_zero(s.profile_amount, 0.0, 200.0);
        clamp_all([&mut s.white_balance.temperature, &mut s.white_balance.tint], -100.0, 100.0);
        s.light.exposure = clamp_or_zero(s.light.exposure, -5.0, 5.0);
        let l = &mut s.light;
        clamp_all([&mut l.contrast, &mut l.highlights, &mut l.shadows, &mut l.whites, &mut l.blacks], -100.0, 100.0);
        let tc = &mut s.tone_curve;
        clamp_all([&mut tc.highlights, &mut tc.lights, &mut tc.darks, &mut tc.shadows], -100.0, 100.0);
        tc.shadow_split = clamp_or_zero(tc.shadow_split, 10.0, 70.0);
        tc.midtone_split = clamp_or_zero(tc.midtone_split, 20.0, 80.0);
        tc.highlight_split = clamp_or_zero(tc.highlight_split, 30.0, 90.0);
        clamp_all([&mut s.color.vibrance, &mut s.color.saturation], -100.0, 100.0);

        for band in s.color_mixer.as_array_mut() {
            clamp_all([&mut band.hue, &mut band.saturation, &mut band.luminance], -100.0, 100.0);
        }
        clamp_all(s.black_and_white.mix.as_array_mut(), -100.0, 100.0);

        let g = &mut s.color_grading;
        for wheel in [&mut g.shadows, &mut g.midtones, &mut g.highlights, &mut g.global] {
            wheel.hue = clamp_or_zero(wheel.hue, 0.0, 360.0);
            wheel.saturation = clamp_or_zero(wheel.saturation, 0.0, 100.0);
            wheel.luminance = clamp_or_zero(wheel.luminance, -100.0, 100.0);
        }
        g.blending = clamp_or_zero(g.blending, 0.0, 100.0);
        g.balance = clamp_or_zero(g.balance, -100.0, 100.0);

        let fx = &mut s.effects;
        clamp_all([&mut fx.texture, &mut fx.clarity, &mut fx.dehaze], -100.0, 100.0);
        let sh = &mut s.detail.sharpening;
        sh.amount = clamp_or_zero(sh.amount, 0.0, 150.0);
        sh.radius = clamp_or_zero(sh.radius, 0.5, 3.0);
        clamp_all([&mut sh.detail, &mut sh.masking], 0.0, 100.0);
        let nr = &mut s.detail.noise_reduction;
        clamp_all(
            [&mut nr.luminance, &mut nr.luminance_detail, &mut nr.luminance_contrast, &mut nr.color, &mut nr.color_detail, &mut nr.color_smoothness],
            0.0,
            100.0,
        );

        let v = &mut s.effects.vignette;
        clamp_all([&mut v.amount, &mut v.roundness], -100.0, 100.0);
        clamp_all([&mut v.midpoint, &mut v.feather, &mut v.highlights], 0.0, 100.0);
        let gr = &mut s.effects.grain;
        clamp_all([&mut gr.amount, &mut gr.size, &mut gr.roughness], 0.0, 100.0);

        let cr = &mut s.creative;
        let (glow, halation, soft) = (&mut cr.glow, &mut cr.halation, &mut cr.soft_focus);
        clamp_all([&mut glow.amount, &mut glow.threshold, &mut glow.size, &mut halation.amount, &mut halation.size, &mut soft.amount, &mut soft.size], 0.0, 100.0);
        let (leak, flare, duo, tilt) = (&mut cr.light_leak, &mut cr.flare, &mut cr.duotone, &mut cr.tilt_shift);
        clamp_all([&mut leak.amount, &mut flare.amount, &mut flare.x, &mut flare.y, &mut duo.amount, &mut tilt.amount, &mut tilt.position, &mut tilt.width], 0.0, 100.0);
        clamp_all([&mut leak.hue, &mut leak.angle, &mut duo.shadow_hue, &mut duo.highlight_hue], 0.0, 360.0);
        tilt.angle = clamp_or_zero(tilt.angle, 0.0, 180.0);

        let c = &mut s.calibration;
        clamp_all(
            [&mut c.shadow_tint, &mut c.red_hue, &mut c.red_saturation, &mut c.green_hue, &mut c.green_saturation, &mut c.blue_hue, &mut c.blue_saturation],
            -100.0,
            100.0,
        );

        let o = &mut s.optics;
        clamp_all([&mut o.distortion, &mut o.vignetting, &mut o.ca_red_cyan, &mut o.ca_blue_yellow], -100.0, 100.0);
        o.chromatic_aberration = clamp_or_zero(o.chromatic_aberration, 0.0, 100.0);
        let g = &mut s.geometry;
        clamp_all([&mut g.vertical, &mut g.horizontal, &mut g.aspect, &mut g.offset_x, &mut g.offset_y], -100.0, 100.0);
        g.rotate = clamp_or_zero(g.rotate, -10.0, 10.0);
        // As in the web app a non-finite scale becomes 0, which leaves the perspective untouched
        // (see params.rs: a singular homography is replaced by the identity).
        g.scale = clamp_or_zero(g.scale, 50.0, 150.0);
        let c = &mut s.crop;
        clamp_all([&mut c.left, &mut c.top, &mut c.right, &mut c.bottom], 0.0, 1.0);
        c.angle = clamp_or_zero(c.angle, -45.0, 45.0);
        s.masks = sanitize_masks(&s.masks);
        s
    }
}

/// The web app's default settings (written by native/golden/develop.golden.ts).
const WEB_DEFAULTS: &str = include_str!("../tests/golden/default-settings.json");

/// Settings (dotted paths) this port renders completely. Everything else must be at its
/// default value; `profile` and `masks` are checked separately below.
const SUPPORTED_PATHS: [&str; 18] = [
    "profile",
    "profileAmount",
    // Automatic white balance and auto CA use measurements of the source (see auto.rs).
    "whiteBalance",
    "light",
    "toneCurve",
    "color",
    "colorMixer",
    "pointColors",
    "blackAndWhite",
    "colorGrading",
    "effects",
    "creative",
    "detail",
    "optics",
    "calibration",
    "geometry",
    "crop",
    // Except AI selections without a plane and unknown component types (checked below).
    "masks",
];

/// Dotted paths of settings that differ from the web app's defaults but are not rendered by
/// this port yet (for example `retouch`), plus settings it renders only in part: a profile it
/// does not know, mask components of an unknown type, and AI mask components
/// (`masks.2.components.0`) whose selection plane is not in `ai_planes` (the render leaves those
/// masks out).
pub fn unsupported_settings(settings: &Value, ai_planes: &AiPlanes) -> Vec<String> {
    let defaults: Value = serde_json::from_str(WEB_DEFAULTS).expect("embedded defaults are valid JSON");
    let mut out = Vec::new();
    if let (Some(obj), Some(def)) = (settings.as_object(), defaults.as_object()) {
        for (key, value) in obj {
            match def.get(key) {
                Some(d) => diff(key, value, d, &mut out),
                None => out.push(key.clone()),
            }
        }
    }
    // The web app renders an unknown profile as Standard; a newer web app may know it, though.
    if settings.get("profile").and_then(Value::as_str).is_some_and(|p| !is_known_profile(p)) {
        out.push("profile".into());
    }
    if let Some(masks) = settings.get("masks") {
        match serde_json::from_value::<Vec<Mask>>(masks.clone()) {
            Ok(masks) => {
                for (i, m) in masks.iter().enumerate() {
                    for (j, c) in m.components.iter().enumerate() {
                        if c.shape == ComponentShape::Unknown {
                            out.push(format!("masks.{i}.components.{j}"));
                        }
                    }
                }
                out.extend(missing_ai_planes(&masks, ai_planes));
            }
            Err(_) => out.push("masks".into()),
        }
    }
    out
}

fn diff(path: &str, value: &Value, default: &Value, out: &mut Vec<String>) {
    if SUPPORTED_PATHS.contains(&path) {
        return;
    }
    match (value, default) {
        (Value::Object(v), Value::Object(d)) => {
            for (k, child) in v {
                let p = format!("{path}.{k}");
                match d.get(k) {
                    Some(dc) => diff(&p, child, dc, out),
                    None => out.push(p),
                }
            }
        }
        (Value::Number(a), Value::Number(b)) => {
            if (a.as_f64().unwrap_or(f64::NAN) - b.as_f64().unwrap_or(f64::NAN)).abs() > 1e-9 {
                out.push(path.to_string());
            }
        }
        _ => {
            if value != default {
                out.push(path.to_string());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn web_defaults_deserialise_to_rust_defaults() {
        let v: Value = serde_json::from_str(WEB_DEFAULTS).unwrap();
        let s: DevelopSettings = serde_json::from_value(v.clone()).unwrap();
        assert_eq!(s, DevelopSettings::default());
        assert!(unsupported_settings(&v, &AiPlanes::default()).is_empty());
    }

    #[test]
    fn reports_settings_it_cannot_render() {
        let mut v: Value = serde_json::from_str(WEB_DEFAULTS).unwrap();
        v["effects"]["clarity"] = 30.into();
        v["effects"]["vignette"]["amount"] = (-40).into();
        v["detail"]["sharpening"]["amount"] = 40.into();
        v["optics"]["distortion"] = 20.into();
        v["optics"]["chromaticAberration"] = 50.into();
        v["crop"]["angle"] = 3.into();
        v["geometry"]["vertical"] = 30.into();
        v["creative"]["glow"]["amount"] = 40.into();
        v["creative"]["tiltShift"]["angle"] = 90.into();
        v["retouch"] = serde_json::json!([{ "x": 0.5 }]);
        v["background"]["mode"] = "blur".into();
        v["profile"] = "my-own-profile".into();
        v["whiteBalance"]["mode"] = "auto".into();
        v["light"]["exposure"] = 1.into();
        v["colorGrading"]["global"]["saturation"] = 20.into();
        v["masks"] = serde_json::json!([
            { "id": "a", "components": [{ "type": "radial" }, { "type": "ai", "target": "sky" }], "adjust": { "exposure": 1 } },
            { "id": "b", "components": [{ "type": "hologram" }], "adjust": { "exposure": 1 } },
            { "id": "c", "components": [{ "type": "ai", "target": "person" }], "adjust": { "exposure": 0 } },
        ]);
        let mut list = unsupported_settings(&v, &AiPlanes::default());
        list.sort();
        assert_eq!(list, ["background.mode", "masks.0.components.1", "masks.1.components.0", "profile", "retouch"]);
        let mut ai = AiPlanes::default();
        ai.insert("sky", std::sync::Arc::new(crate::masks::MaskPlane::new(1, 1, vec![1.0]).unwrap()));
        assert!(!unsupported_settings(&v, &ai).contains(&"masks.0.components.1".to_string()));
        v["masks"] = serde_json::json!({ "not": "a list" });
        assert!(unsupported_settings(&v, &ai).contains(&"masks".to_string()));
    }

    #[test]
    fn every_web_profile_is_supported() {
        let mut v: Value = serde_json::from_str(WEB_DEFAULTS).unwrap();
        for id in ["standard", "neutral", "vivid", "portrait", "landscape", "monochrome", "matte", "cinematic", "vintage"] {
            v["profile"] = id.into();
            assert!(unsupported_settings(&v, &AiPlanes::default()).is_empty(), "{id}");
        }
    }

    #[test]
    fn clamping_follows_the_web_ranges() {
        let mut s = DevelopSettings::default();
        s.color_grading.shadows.hue = 400.0;
        s.color_grading.shadows.saturation = -5.0;
        s.color_mixer.aqua.hue = 250.0;
        s.effects.grain.size = f64::NAN;
        s.calibration.shadow_tint = -300.0;
        let c = s.clamped();
        assert_eq!((c.color_grading.shadows.hue, c.color_grading.shadows.saturation), (360.0, 0.0));
        assert_eq!(c.color_mixer.aqua.hue, 100.0);
        assert_eq!(c.effects.grain.size, 0.0);
        assert_eq!(c.calibration.shadow_tint, -100.0);
    }
}
