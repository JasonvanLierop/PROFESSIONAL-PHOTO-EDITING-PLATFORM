//! Settings → numeric render parameters. Port of the relevant part of
//! `src/modules/develop/pipeline/params.ts` (`buildRenderParams`). Both renderers consume only
//! [`RenderParams`], so every slider-to-maths decision lives here.

use crate::auto::AutoAnalysis;
use crate::background::BackgroundParams;
use crate::color::{hsv_to_rgb, luma, mul_mat3, white_balance_gains, Mat3, Vec3};
use crate::creative::CreativeParams;
use crate::geometry::GeometryParams;
use crate::masks::{build_mask_params, AiPlanes, MaskParams};
use crate::profiles::resolve_effective_settings;
use crate::retouch::RetouchSpot;
use crate::settings::{BackgroundMode, Calibration, DevelopSettings, GradeWheel, PointColor};
use crate::tone_lut::build_tone_lut;
use crate::f32r;

/// At most this many Point Color swatches are rendered (MAX_POINT_COLORS in pointColor.ts).
pub const MAX_POINT_COLORS: usize = 8;
/// Maximum hue shift of a colour band at ±100, in degrees.
const BAND_HUE_REACH: f64 = 30.0;

#[derive(Clone, Debug)]
pub struct RenderContext {
    /// True for RAW sources (scene-linear data that needs a base tone rendering).
    pub is_raw: bool,
    /// Exposure offset in EV recommended by the RAW file (DNG BaselineExposure etc.).
    pub baseline_exposure: f64,
    /// Size of the rendered source image (may be a downscaled preview).
    pub src_width: u32,
    pub src_height: u32,
    /// Size of the full-resolution original; pixel sizes (grain, blur radii) are defined at this
    /// size.
    pub full_width: u32,
    pub full_height: u32,
    /// AI selection planes computed for this photo (see masks/mod.rs).
    pub ai_planes: AiPlanes,
    /// Develop preview only: the mask (by id) drawn as a coloured overlay.
    pub overlay_mask_id: Option<String>,
    /// Measurements of the source for Auto white balance and auto CA; without one, that
    /// correction is left out (as in the web app). See [`AutoAnalysis::measure_for`].
    pub auto: AutoAnalysis,
}

impl RenderContext {
    /// Context for rendering an image at its full resolution.
    pub fn new(is_raw: bool, width: u32, height: u32) -> Self {
        RenderContext {
            is_raw,
            baseline_exposure: 0.0,
            src_width: width,
            src_height: height,
            full_width: width,
            full_height: height,
            ai_planes: AiPlanes::default(),
            overlay_mask_id: None,
            auto: AutoAnalysis::default(),
        }
    }
}

/// A colour-grading wheel as an additive offset.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GradeParams {
    /// Colour offset (chroma only, luma ≈ 0).
    pub tint: Vec3,
    /// Luminance offset.
    pub lum: f64,
}

#[derive(Clone, Debug)]
pub struct RenderParams {
    /// Crop, perspective and lens corrections; also the source and output size.
    pub geometry: GeometryParams,

    /// White balance, exposure and calibration in one matrix.
    pub linear_matrix: Mat3,
    /// Noise reduction (encoded space): strengths 0..1, edge-stopping sigmas, the colour
    /// filter's spatial reach relative to the radius, and the window radius in pixels.
    pub nr_luma: f64,
    pub nr_luma_sigma: f64,
    pub nr_color: f64,
    pub nr_color_sigma: f64,
    pub nr_color_spread: f64,
    pub nr_radius: u32,

    /// -1..1: positive removes haze (dark channel prior), negative adds it.
    pub dehaze: f64,

    /// 4 × LUT_SIZE tone table, see tone_lut.rs.
    pub tone_lut: Vec<f32>,

    /// Local contrast, -1..1, and the blur sigmas (rendered pixels) it compares against.
    pub clarity: f64,
    pub texture: f64,
    pub clarity_sigma: f64,
    pub texture_sigma: f64,

    pub saturation: f64,
    pub vibrance: f64,
    /// Per colour band: hue shift (degrees), saturation and luminance factors. Like the
    /// TypeScript Float32Arrays they hold f32 values.
    pub hsl_hue: [f64; 8],
    pub hsl_sat: [f64; 8],
    pub hsl_lum: [f64; 8],
    pub hsl_active: bool,
    /// Swatches that change something (at most MAX_POINT_COLORS), in order.
    pub point_colors: Vec<PointColor>,
    pub bw_enabled: bool,
    /// Per-band grey mix (f32 values).
    pub bw_mix: [f64; 8],
    pub grade_shadows: GradeParams,
    pub grade_midtones: GradeParams,
    pub grade_highlights: GradeParams,
    pub grade_global: GradeParams,
    pub grade_pivot: f64,
    pub grade_width: f64,
    pub grade_active: bool,
    pub shadow_tint: f64,

    /// Unsharp mask on luma: strength, blur sigma (rendered pixels), halo control 0..1 and
    /// edge masking 0..1.
    pub sharpen_amount: f64,
    pub sharpen_sigma: f64,
    pub sharpen_detail: f64,
    pub sharpen_masking: f64,

    pub vignette_amount: f64,
    pub vignette_midpoint: f64,
    pub vignette_roundness: f64,
    pub vignette_feather: f64,
    pub vignette_highlights: f64,
    pub grain_amount: f64,
    /// Grain cell size in rendered pixels.
    pub grain_size: f64,
    pub grain_roughness: f64,

    /// Creative looks (glow, halation, …), applied after the masks.
    pub creative: CreativeParams,

    /// Masks (local adjustments) that change something, in order.
    pub masks: Vec<MaskParams>,
    /// Source width and height divided by the long side (mask distances use this space).
    pub mask_aspect: [f64; 2],
    /// AI targets that active masks or the background replacement need but the context does not
    /// have; those masks, and the replacement, are left out.
    pub ai_pending: Vec<String>,

    /// Retouch spots (validated), drawn on the source before every other stage (see retouch/).
    pub retouch: Vec<RetouchSpot>,
    /// Background replacement, after every other stage; None while the background is kept.
    pub background: Option<BackgroundParams>,
}

impl RenderParams {
    /// Whether the masks need the blurred luma of the colour-stage image (a mask uses Clarity).
    pub fn mask_clarity_needed(&self) -> bool {
        self.masks.iter().any(|m| m.adjust.clarity != 0.0)
    }

    /// Width and height of the rendered image (the crop).
    pub fn output_size(&self) -> (u32, u32) {
        (self.geometry.out_width, self.geometry.out_height)
    }

    /// Panics unless the parameters were built for a non-empty image of this size.
    pub(crate) fn assert_source_size(&self, width: u32, height: u32) {
        assert!(width > 0 && height > 0, "empty source image");
        let g = &self.geometry;
        assert_eq!((g.src_width, g.src_height), (width, height), "render params were built for another image size");
    }
}

/// Rotates a colour's chroma around the grey axis and scales it, preserving its luma.
fn shift_primary(column: Vec3, hue_degrees: f64, sat_factor: f64) -> Vec3 {
    let y = luma(column[0], column[1], column[2]);
    let c = [column[0] - y, column[1] - y, column[2] - y];
    let t = hue_degrees * std::f64::consts::PI / 180.0;
    let k = 1.0 / 3f64.sqrt();
    let (sin, cos) = (t.sin(), t.cos());
    // Rodrigues rotation around the unit grey axis (k, k, k).
    let dot = k * (c[0] + c[1] + c[2]);
    let cross = [k * (c[2] - c[1]), k * (c[0] - c[2]), k * (c[1] - c[0])];
    let rotated: Vec3 = std::array::from_fn(|i| c[i] * cos + cross[i] * sin + k * dot * (1.0 - cos));
    let out = [rotated[0] * sat_factor + y, rotated[1] * sat_factor + y, rotated[2] * sat_factor + y];
    let fix = y - luma(out[0], out[1], out[2]);
    [out[0] + fix, out[1] + fix, out[2] + fix]
}

/// Camera calibration: each primary's hue (±20° at ±100) and saturation (±50 %).
pub fn calibration_matrix(cal: &Calibration) -> Mat3 {
    let primary = |column: Vec3, hue: f64, saturation: f64| shift_primary(column, (hue / 100.0) * 20.0, 1.0 + (saturation / 100.0) * 0.5);
    let cols = [
        primary([1.0, 0.0, 0.0], cal.red_hue, cal.red_saturation),
        primary([0.0, 1.0, 0.0], cal.green_hue, cal.green_saturation),
        primary([0.0, 0.0, 1.0], cal.blue_hue, cal.blue_saturation),
    ];
    [cols[0][0], cols[1][0], cols[2][0], cols[0][1], cols[1][1], cols[2][1], cols[0][2], cols[1][2], cols[2][2]]
}

fn grade_params(wheel: &GradeWheel, strength: f64) -> GradeParams {
    let dir = hsv_to_rgb(wheel.hue, 1.0, 1.0);
    let y = luma(dir[0], dir[1], dir[2]);
    let k = (wheel.saturation / 100.0) * strength;
    GradeParams { tint: [(dir[0] - y) * k, (dir[1] - y) * k, (dir[2] - y) * k], lum: (wheel.luminance / 100.0) * 0.25 }
}

pub fn build_render_params(settings: &DevelopSettings, ctx: &RenderContext) -> RenderParams {
    let (s, base_contrast) = resolve_effective_settings(settings, ctx.is_raw);
    let scale = (ctx.src_width as f64 / ctx.full_width.max(1) as f64).min(1.0);
    let min_full = ctx.full_width.min(ctx.full_height) as f64;

    let mut gains = white_balance_gains(s.white_balance.temperature, s.white_balance.tint);
    if s.white_balance.mode == "auto" {
        if let Some(auto) = ctx.auto.white_balance {
            gains = [gains[0] * auto[0], gains[1] * auto[1], gains[2] * auto[2]];
        }
    }
    let exposure = 2f64.powf(s.light.exposure + if ctx.is_raw { ctx.baseline_exposure } else { 0.0 });
    let diag: Mat3 = [gains[0] * exposure, 0.0, 0.0, 0.0, gains[1] * exposure, 0.0, 0.0, 0.0, gains[2] * exposure];
    let linear_matrix = mul_mat3(&calibration_matrix(&s.calibration), &diag);

    let bands = s.color_mixer.as_array();
    let hsl_hue = bands.map(|b| f32r((b.hue / 100.0) * BAND_HUE_REACH));
    let hsl_sat = bands.map(|b| f32r(b.saturation / 100.0));
    let hsl_lum = bands.map(|b| f32r(b.luminance / 100.0));
    let hsl_active = bands.iter().any(|b| b.hue != 0.0 || b.saturation != 0.0 || b.luminance != 0.0);
    let bw_mix = s.black_and_white.mix.as_array().map(|m| f32r(m / 100.0));

    let g = &s.color_grading;
    let grade_active = [&g.shadows, &g.midtones, &g.highlights, &g.global].iter().any(|w| w.saturation > 0.0 || w.luminance != 0.0);
    let fx = &s.effects;
    let vignette = &fx.vignette;
    let grain = &fx.grain;
    let nr = &s.detail.noise_reduction;
    let sharpening = &s.detail.sharpening;
    let long_side = ctx.full_width.max(ctx.full_height).max(1) as f64;
    let mask_aspect = [ctx.full_width as f64 / long_side, ctx.full_height as f64 / long_side];
    let mask_set = build_mask_params(&s.masks, mask_aspect, ctx.overlay_mask_id.as_deref(), &ctx.ai_planes);
    let geometry = GeometryParams::new(&s, ctx.src_width, ctx.src_height, ctx.auto.lateral_ca.unwrap_or_default());
    let creative = CreativeParams::new(&s.creative, long_side, scale, geometry.crop_size);
    // The background replacement waits for its AI plane like a mask does.
    let background = BackgroundParams::new(&s.background, &ctx.ai_planes, long_side, scale);
    let mut ai_pending = mask_set.ai_pending;
    if background.is_none() && s.background.mode != BackgroundMode::Keep && !ai_pending.contains(&s.background.subject) {
        ai_pending.push(s.background.subject.clone());
    }

    RenderParams {
        geometry,
        linear_matrix,

        nr_luma: nr.luminance / 100.0,
        nr_luma_sigma: 0.01 + (nr.luminance / 100.0) * 0.1 * (1.2 - nr.luminance_detail / 100.0) * (1.0 - nr.luminance_contrast / 250.0),
        nr_color: nr.color / 100.0,
        nr_color_sigma: 0.02 + (nr.color / 100.0) * 0.25 * (1.2 - nr.color_detail / 100.0),
        nr_color_spread: 0.3 + (nr.color_smoothness / 100.0) * 0.6,
        nr_radius: ((1.0 + (nr.luminance.max(nr.color) / 100.0) * 3.0) * scale.max(0.5)).round().clamp(1.0, 4.0) as u32,

        dehaze: fx.dehaze / 100.0,

        tone_lut: build_tone_lut(&s.light, &s.tone_curve, base_contrast),

        clarity: fx.clarity / 100.0,
        texture: fx.texture / 100.0,
        clarity_sigma: (min_full * scale * 0.012).max(1.0),
        texture_sigma: (min_full * scale * 0.0025).max(1.0),

        saturation: s.color.saturation / 100.0,
        vibrance: s.color.vibrance / 100.0,
        hsl_hue,
        hsl_sat,
        hsl_lum,
        hsl_active,
        point_colors: s.point_colors.iter().filter(|p| p.is_active()).take(MAX_POINT_COLORS).cloned().collect(),
        bw_enabled: s.black_and_white.enabled,
        bw_mix,
        grade_shadows: grade_params(&g.shadows, 0.3),
        grade_midtones: grade_params(&g.midtones, 0.25),
        grade_highlights: grade_params(&g.highlights, 0.3),
        grade_global: grade_params(&g.global, 0.2),
        grade_pivot: 0.5 - (g.balance / 100.0) * 0.3,
        grade_width: 0.12 + (g.blending / 100.0) * 0.38,
        grade_active,
        shadow_tint: s.calibration.shadow_tint / 100.0,

        sharpen_amount: (sharpening.amount / 100.0) * 1.2,
        sharpen_sigma: (sharpening.radius * scale).max(0.3),
        sharpen_detail: sharpening.detail / 100.0,
        sharpen_masking: sharpening.masking / 100.0,

        vignette_amount: vignette.amount / 100.0,
        vignette_midpoint: vignette.midpoint / 100.0,
        vignette_roundness: vignette.roundness / 100.0,
        vignette_feather: vignette.feather / 100.0,
        vignette_highlights: vignette.highlights / 100.0,
        grain_amount: grain.amount / 100.0,
        grain_size: ((1.0 + (grain.size / 100.0) * 4.0) * scale.max(0.25)).max(1.0),
        grain_roughness: grain.roughness / 100.0,

        creative,

        masks: mask_set.masks,
        mask_aspect,
        ai_pending,

        retouch: s.retouch,
        background,
    }
}
