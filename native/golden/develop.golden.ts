/**
 * Writes golden data for the Rust port of the develop pipeline: a small synthetic photo is
 * rendered by the TypeScript CPU reference renderer (the specification of the pipeline) with a
 * set of settings, and the Rust tests must reproduce every output value.
 *
 * Run: npx vitest run --config native/golden/vitest.config.mts
 */
import { writeFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { test } from "vitest";
import { analyzeImage } from "@/modules/develop/auto";
import { conversionMatrix, decode } from "@/modules/develop/color";
import { buildRenderParams } from "@/modules/develop/pipeline/params";
import { darkChannel, estimateAtmosphere, outputTransform, renderCpu } from "@/modules/develop/pipeline/cpuRenderer";
import { downscaleImage } from "@/modules/develop/pipeline/convert";
import { lightBuffer, sampleLight, Spread } from "@/modules/develop/pipeline/creative";
import { blurredLuma } from "@/modules/develop/pipeline/filters";
import { createImage, type FloatImage, type Plane } from "@/modules/develop/pipeline/image";
import { newPointColor, type PointColor } from "@/modules/develop/pointColor";
import { defaultLocalAdjustments, newComponent, type BrushStroke, type ComponentMode, type LocalAdjustments, type Mask, type MaskComponent } from "@/modules/develop/masks";
import type { AiPlaneLookup } from "@/modules/ai/segmentTypes";
import { defaultSettings, defaultSettingsFor, mergeSettings, type DevelopSettings } from "@/modules/develop/settings";

const WIDTH = 32;
const HEIGHT = 24;

/** Linear working-space test photo: hue sweep across, brightness ramp down, highlights above 1. */
function testImage(): FloatImage {
  const img = createImage(WIDTH, HEIGHT);
  for (let y = 0; y < HEIGHT; y++) {
    for (let x = 0; x < WIDTH; x++) {
      const hue = (x / WIDTH) * Math.PI * 2;
      const level = 2.5 * Math.pow(1 - y / (HEIGHT - 1), 2.2); // 2.5 … 0 (values above 1: highlight data)
      const sat = (x % 4) / 3; // greys and strong colours side by side
      const i = (y * WIDTH + x) * 4;
      for (let c = 0; c < 3; c++) {
        const wave = 0.5 + 0.5 * Math.cos(hue - (c * 2 * Math.PI) / 3);
        img.data[i + c] = level * (1 - sat + sat * wave);
      }
      img.data[i + 3] = 1;
    }
  }
  return img;
}

/** Size of the lateral-CA chart (see caChart). */
const CHART_WIDTH = 64;
const CHART_HEIGHT = 48;
/** Magnification of red and blue relative to green in the chart (lateral CA). */
const CHART_CA = { red: 0.003, blue: -0.002 };

/**
 * Test chart for Auto white balance and auto CA: concentric rings around the centre (strong radial
 * edges) under a warm colour cast, with red drawn larger and blue smaller than green, as a lens
 * with lateral chromatic aberration would. Every value stays below the clipping limit of the
 * white balance measurement.
 */
function caChart(): FloatImage {
  const img = createImage(CHART_WIDTH, CHART_HEIGHT);
  const ring = (r: number) => 0.3 + 0.25 * Math.sin((r * 2 * Math.PI) / 7);
  const cast = [1.3, 1, 0.75];
  for (let y = 0; y < CHART_HEIGHT; y++) {
    for (let x = 0; x < CHART_WIDTH; x++) {
      const r = Math.hypot(x + 0.5 - CHART_WIDTH / 2, y + 0.5 - CHART_HEIGHT / 2);
      const i = (y * CHART_WIDTH + x) * 4;
      img.data[i] = cast[0] * ring(r / (1 + CHART_CA.red));
      img.data[i + 1] = cast[1] * ring(r);
      img.data[i + 2] = cast[2] * ring(r / (1 + CHART_CA.blue));
      img.data[i + 3] = 1;
    }
  }
  return img;
}

/** Input images besides the test photo, by name (a case's `image`). */
const IMAGES = { ca_chart: caChart() };

interface Case {
  name: string;
  /** Input image (IMAGES); the test photo when absent. */
  image?: keyof typeof IMAGES;
  isRaw: boolean;
  patch: Parameters<typeof mergeSettings>[1];
  /** Starts from the web app's RAW defaults (capture sharpening, colour noise reduction). */
  rawDefaults?: boolean;
  /** Size of the full-resolution original when the test photo stands for a downscaled preview. */
  fullSize?: [number, number];
  /** Develop preview: the mask drawn as a coloured overlay. */
  overlayMaskId?: string;
  /** AI selection planes the caller supplies (see AI_PLANES). */
  aiPlanes?: Array<keyof typeof AI_PLANES>;
  /** Settings the Rust port must report as not rendered (AI selections without a plane). */
  unsupported?: string[];
}

/**
 * AI selection planes for the mask cases: smooth, deterministic coverage at a resolution of its
 * own (40 × 30 for the 32 × 24 photo), as a model's output would be.
 */
const AI_PLANES = {
  subject: aiPlane(40, 30, (u, v) => Math.min(1, Math.max(0, 1.6 - 3 * Math.hypot(u - 0.45, v - 0.5)))),
  sky: aiPlane(20, 15, (_, v) => Math.min(1, Math.max(0, 1.5 - 3 * v))),
};

function aiPlane(width: number, height: number, f: (u: number, v: number) => number): Plane {
  const data = new Float32Array(width * height);
  for (let y = 0; y < height; y++) for (let x = 0; x < width; x++) data[y * width + x] = f((x + 0.5) / width, (y + 0.5) / height);
  return { width, height, data };
}

/** Gives every mask and mask component its own id (see mask()). */
let componentCount = 0;

const CASES: Case[] = [
  { name: "default", isRaw: false, patch: {} },
  { name: "exposure_plus", isRaw: false, patch: { light: { exposure: 1.3 } } },
  { name: "exposure_minus", isRaw: false, patch: { light: { exposure: -2 } } },
  { name: "contrast_plus", isRaw: false, patch: { light: { contrast: 60 } } },
  { name: "contrast_minus", isRaw: false, patch: { light: { contrast: -70 } } },
  { name: "highlights_whites_recover", isRaw: false, patch: { light: { highlights: -80, whites: -40 } } },
  { name: "highlights_plus", isRaw: false, patch: { light: { highlights: 50 } } },
  { name: "shadows_blacks", isRaw: false, patch: { light: { shadows: 60, blacks: -40 } } },
  { name: "whites_blacks_plus", isRaw: false, patch: { light: { whites: 45, blacks: 35 } } },
  { name: "white_balance", isRaw: false, patch: { whiteBalance: { temperature: 35, tint: -25 } } },
  { name: "white_balance_cool", isRaw: false, patch: { whiteBalance: { temperature: -60, tint: 40 } } },
  { name: "vibrance_plus", isRaw: false, patch: { color: { vibrance: 70 } } },
  { name: "vibrance_minus", isRaw: false, patch: { color: { vibrance: -50 } } },
  { name: "saturation", isRaw: false, patch: { color: { saturation: -45 } } },
  {
    name: "combined",
    isRaw: false,
    patch: {
      whiteBalance: { temperature: 15, tint: 5 },
      light: { exposure: 0.4, contrast: 25, highlights: -50, shadows: 30, whites: 10, blacks: -10 },
      color: { vibrance: 30, saturation: 10 },
    },
  },
  // RAW sources get the profile's base contrast (Standard: 25).
  { name: "raw_default", isRaw: true, patch: {} },
  { name: "raw_combined", isRaw: true, patch: { light: { exposure: 0.7, highlights: -40, shadows: 20 }, color: { vibrance: 20 } } },

  // Colour mixer: every band, edge values, and combined with vibrance/saturation.
  {
    name: "mixer_hue",
    isRaw: false,
    patch: { colorMixer: { red: hsl(100, 0, 0), orange: hsl(-60, 0, 0), yellow: hsl(40, 0, 0), green: hsl(-100, 0, 0), aqua: hsl(70, 0, 0), blue: hsl(-30, 0, 0), purple: hsl(100, 0, 0), magenta: hsl(-80, 0, 0) } },
  },
  {
    name: "mixer_saturation_luminance",
    isRaw: false,
    patch: { colorMixer: { red: hsl(0, -100, 100), orange: hsl(0, 60, -40), green: hsl(0, 100, -100), aqua: hsl(0, -50, 30), blue: hsl(0, 80, 60), magenta: hsl(0, -30, -70) } },
  },
  {
    name: "mixer_with_vibrance",
    isRaw: true,
    patch: { colorMixer: { orange: hsl(20, -20, 15), blue: hsl(-40, 50, -20) }, color: { vibrance: 40, saturation: -15 } },
  },
  // Black & white: neutral mix, extreme mix; the colour mixer and saturation are ignored in B&W.
  { name: "bw_neutral", isRaw: false, patch: { blackAndWhite: { enabled: true } } },
  {
    name: "bw_mix",
    isRaw: false,
    patch: { blackAndWhite: { enabled: true, mix: { red: 100, orange: 60, yellow: -100, green: -60, aqua: 40, blue: -100, purple: 80, magenta: 100 } } },
  },
  {
    name: "bw_ignores_colour",
    isRaw: true,
    patch: { blackAndWhite: { enabled: true, mix: { blue: -50 } }, colorMixer: { blue: hsl(100, 100, 100) }, color: { saturation: 80 } },
  },
  // Point Color: ranges 0/50/100, hue wrap-around, an inactive swatch, more than eight swatches.
  {
    name: "point_colors",
    isRaw: false,
    patch: {
      pointColors: [
        swatch({ hue: 0, saturation: 0.8, value: 0.8, hueShift: 100, saturationShift: -40, luminanceShift: 30, range: 50 }),
        swatch({ hue: 120, saturation: 0.6, value: 0.9, hueShift: -100, saturationShift: 100, luminanceShift: -100, range: 0 }),
        swatch({ hue: 240, saturation: 0.5, value: 0.5, saturationShift: -100, range: 100 }),
        swatch({ hue: 60, saturation: 0.5, value: 0.5, range: 100 }), // changes nothing: left out
      ],
    },
  },
  {
    name: "point_colors_wrap",
    isRaw: false,
    patch: { pointColors: [swatch({ hue: 350, saturation: 0.7, value: 0.7, hueShift: 100, range: 80 }), swatch({ hue: 10, saturation: 0.7, value: 0.7, hueShift: -100, luminanceShift: 100, range: 60 })] },
  },
  {
    name: "point_colors_nine",
    isRaw: false,
    patch: { pointColors: Array.from({ length: 9 }, (_, i) => swatch({ hue: i * 40, saturation: 0.6, value: 0.7, hueShift: 50, saturationShift: 50, range: 70 })) },
  },
  // Colour grading: each wheel, balance and blending at their ends, with the mixer and point colour.
  {
    name: "grading_wheels",
    isRaw: false,
    patch: { colorGrading: { shadows: wheel(220, 80, -40), midtones: wheel(30, 50, 20), highlights: wheel(50, 100, 60) } },
  },
  { name: "grading_global", isRaw: false, patch: { colorGrading: { global: wheel(300, 60, -30) } } },
  {
    name: "grading_balance_blending_low",
    isRaw: false,
    patch: { colorGrading: { shadows: wheel(180, 70, 0), highlights: wheel(20, 70, 0), balance: -100, blending: 0 } },
  },
  {
    name: "grading_balance_blending_high",
    isRaw: false,
    patch: { colorGrading: { shadows: wheel(180, 70, 30), highlights: wheel(20, 70, -30), balance: 100, blending: 100 } },
  },
  { name: "grading_luminance_only", isRaw: false, patch: { colorGrading: { midtones: wheel(0, 0, 100) } } },
  // Calibration: primaries (hue and saturation) and the shadow tint, alone and with grading.
  { name: "calibration_primaries", isRaw: false, patch: { calibration: { redHue: 100, redSaturation: -100, greenHue: -60, greenSaturation: 50, blueHue: 40, blueSaturation: 100 } } },
  { name: "calibration_shadow_tint_plus", isRaw: false, patch: { calibration: { shadowTint: 100 } } },
  { name: "calibration_shadow_tint_minus", isRaw: true, patch: { calibration: { shadowTint: -100, redHue: -100, blueSaturation: -100 }, colorGrading: { global: wheel(90, 30, 0) } } },
  // Vignette: dark and light, roundness/feather/midpoint ends, highlight protection.
  { name: "vignette_dark", isRaw: false, patch: { effects: { vignette: { amount: -80 } } } },
  { name: "vignette_light_circle", isRaw: false, patch: { effects: { vignette: { amount: 60, roundness: 100, feather: 0, midpoint: 0 } } } },
  { name: "vignette_rectangle_highlights", isRaw: false, patch: { effects: { vignette: { amount: -100, roundness: -100, feather: 100, midpoint: 100, highlights: 100 } } } },
  { name: "vignette_half_round", isRaw: false, patch: { effects: { vignette: { amount: -50, roundness: 50, feather: 20, midpoint: 30, highlights: 40 } } } },
  // Grain: fine and smooth, coarse and rough.
  { name: "grain_fine", isRaw: false, patch: { effects: { grain: { amount: 100, size: 0, roughness: 0 } } } },
  { name: "grain_coarse", isRaw: false, patch: { effects: { grain: { amount: 60, size: 100, roughness: 100 } } } },
  // Profiles: every profile's look and RAW base contrast, Profile Amount, the grading hue rule.
  ...["neutral", "vivid", "portrait", "landscape", "monochrome", "matte", "cinematic", "vintage"].map((profile) => ({
    name: `profile_${profile}`,
    isRaw: true,
    patch: { profile },
  })),
  { name: "profile_vivid_amount_200", isRaw: false, patch: { profile: "vivid", profileAmount: 200 } },
  { name: "profile_cinematic_amount_50", isRaw: true, patch: { profile: "cinematic", profileAmount: 50 } },
  // The user's own shadow wheel keeps its hue; the look's saturation is still added.
  { name: "profile_cinematic_user_wheel", isRaw: true, patch: { profile: "cinematic", colorGrading: { shadows: wheel(300, 20, 0) } } },
  // Amount 0: no look (monochrome stays in colour), no base contrast.
  { name: "profile_monochrome_amount_0", isRaw: true, patch: { profile: "monochrome", profileAmount: 0, light: { exposure: 0.5 } } },
  // Profile Amount outside its range is clamped (to 200 and 0) before the look and contrast use it.
  { name: "profile_vintage_amount_out_of_range", isRaw: true, patch: { profile: "vintage", profileAmount: 260 } },
  { name: "profile_vivid_amount_negative", isRaw: true, patch: { profile: "vivid", profileAmount: -60, light: { exposure: 0.5 } } },
  {
    name: "everything",
    isRaw: true,
    patch: {
      profile: "landscape",
      profileAmount: 80,
      whiteBalance: { temperature: 10, tint: -5 },
      light: { exposure: 0.3, contrast: 15, highlights: -30, shadows: 25 },
      color: { vibrance: 25, saturation: 5 },
      colorMixer: { orange: hsl(-10, 10, 20), green: hsl(30, -20, 0) },
      pointColors: [swatch({ hue: 200, saturation: 0.6, value: 0.7, hueShift: 30, saturationShift: 20, range: 60 })],
      colorGrading: { shadows: wheel(210, 30, -10), highlights: wheel(40, 25, 10), balance: 20, blending: 60 },
      calibration: { shadowTint: 20, redHue: 15, blueSaturation: 25 },
      effects: { vignette: { amount: -35, midpoint: 40, feather: 70 }, grain: { amount: 30, size: 40, roughness: 60 } },
    },
  },

  // Noise reduction: luminance and colour, each with its detail/contrast/smoothness sliders.
  { name: "nr_luminance", isRaw: false, patch: { detail: { noiseReduction: { luminance: 80, luminanceDetail: 20, luminanceContrast: 60 } } } },
  { name: "nr_luminance_detail", isRaw: false, patch: { detail: { noiseReduction: { luminance: 100, luminanceDetail: 100, luminanceContrast: 0 } } } },
  { name: "nr_color", isRaw: false, patch: { detail: { noiseReduction: { color: 100, colorDetail: 0, colorSmoothness: 100 } } } },
  { name: "nr_color_low", isRaw: false, patch: { detail: { noiseReduction: { color: 40, colorDetail: 100, colorSmoothness: 0 } } } },
  // Dehaze: positive (dark channel), its maximum, negative (adds haze, no dark channel). The test
  // photo's highlights reach 2.5, so only a darker exposure gives an atmosphere below the 1 clamp.
  { name: "dehaze_plus", isRaw: false, patch: { effects: { dehaze: 60 } } },
  { name: "dehaze_max", isRaw: true, patch: { effects: { dehaze: 100 }, light: { exposure: -2 } } },
  { name: "dehaze_minus", isRaw: false, patch: { effects: { dehaze: -70 }, light: { exposure: -1.6 }, whiteBalance: { temperature: 40 } } },
  // Clarity (midtone local contrast) and texture (fine detail), both directions.
  { name: "clarity_plus", isRaw: false, patch: { effects: { clarity: 80 } } },
  { name: "clarity_minus", isRaw: false, patch: { effects: { clarity: -100 } } },
  { name: "texture_plus", isRaw: false, patch: { effects: { texture: 100 } } },
  { name: "texture_minus", isRaw: false, patch: { effects: { texture: -60 } } },
  { name: "clarity_texture_bw", isRaw: false, patch: { effects: { clarity: 50, texture: -40 }, blackAndWhite: { enabled: true } } },
  // Sharpening: amount/radius/detail ends and edge masking.
  { name: "sharpen_max", isRaw: false, patch: { detail: { sharpening: { amount: 150, radius: 1, detail: 25 } } } },
  { name: "sharpen_wide_detail", isRaw: false, patch: { detail: { sharpening: { amount: 80, radius: 3, detail: 100 } } } },
  { name: "sharpen_masking", isRaw: false, patch: { detail: { sharpening: { amount: 120, radius: 0.5, detail: 0, masking: 40 } } } },
  // The web app's RAW defaults: capture sharpening 40 and colour noise reduction 25.
  { name: "raw_capture_defaults", isRaw: true, rawDefaults: true, patch: {} },
  // A preview of a 2× larger original: radii (noise reduction, sharpening, clarity) scale down.
  {
    name: "preview_scaled_detail",
    isRaw: true,
    fullSize: [WIDTH * 2, HEIGHT * 2],
    patch: {
      effects: { clarity: 60, texture: 40 },
      detail: { sharpening: { amount: 100, radius: 2.5, masking: 20 }, noiseReduction: { luminance: 60, color: 60 } },
    },
  },
  {
    name: "every_blur_pass",
    isRaw: true,
    patch: {
      profile: "vivid",
      light: { exposure: 0.2, contrast: 10, shadows: 20 },
      colorMixer: { blue: hsl(-20, 30, -10) },
      effects: {
        clarity: 35,
        texture: 25,
        dehaze: 30,
        vignette: { amount: -30 },
        grain: { amount: 20 },
      },
      detail: {
        sharpening: { amount: 70, radius: 1.4, detail: 40, masking: 15 },
        noiseReduction: { luminance: 30, luminanceDetail: 60, luminanceContrast: 20, color: 50, colorDetail: 40, colorSmoothness: 70 },
      },
    },
  },

  // Crop and straighten: the output takes the crop's size (rounded to whole pixels; a fractional
  // crop is resampled), a rotation leaves black corners, a crop can shrink to one pixel.
  { name: "crop_whole_pixels", isRaw: false, patch: { crop: crop(0.25, 0.125, 0.875, 0.75) } },
  { name: "crop_fractional", isRaw: false, patch: { crop: crop(0.1, 0.07, 0.83, 0.91) } },
  { name: "crop_straightened", isRaw: false, patch: { crop: { ...crop(0.1, 0.1, 0.9, 0.9), angle: 7.5 } } },
  { name: "straighten_black_corners", isRaw: true, patch: { crop: { ...crop(0, 0, 1, 1), angle: -20 } } },
  { name: "crop_minimum_size", isRaw: false, patch: { crop: crop(0.6, 0.3, 0.4, 0.2) } },
  // Transform: keystones, rotation, scale, aspect and offsets.
  { name: "geometry_vertical", isRaw: false, patch: { geometry: { vertical: 70 } } },
  { name: "geometry_horizontal", isRaw: false, patch: { geometry: { horizontal: -60 } } },
  { name: "geometry_rotate_scale", isRaw: false, patch: { geometry: { rotate: -8, scale: 120, aspect: 40 } } },
  { name: "geometry_offset_shrink", isRaw: true, patch: { geometry: { scale: 60, aspect: -80, offsetX: 30, offsetY: -45 } } },
  // Lens corrections: distortion both ways, vignetting both ways, manual CA (red and blue).
  { name: "optics_barrel", isRaw: false, patch: { optics: { distortion: 80 } } },
  { name: "optics_pincushion", isRaw: false, patch: { optics: { distortion: -100 } } },
  { name: "optics_vignetting_plus", isRaw: false, patch: { optics: { vignetting: 100 } } },
  { name: "optics_vignetting_minus", isRaw: false, patch: { optics: { vignetting: -70 } } },
  { name: "optics_ca", isRaw: false, patch: { optics: { caRedCyan: 100, caBlueYellow: -100 } } },
  // A preview of a 2× larger original with every geometry setting, the blur passes (planes at
  // the crop's size) and the post-crop vignette and grain (relative to the crop).
  {
    name: "preview_geometry_everything",
    isRaw: true,
    fullSize: [WIDTH * 2, HEIGHT * 2],
    patch: {
      crop: { ...crop(0.15, 0.05, 0.8, 0.95), angle: 4 },
      geometry: { vertical: -30, horizontal: 20, rotate: 3, scale: 110, aspect: 10, offsetX: 5, offsetY: -5 },
      optics: { distortion: 30, vignetting: 40, caRedCyan: -50, caBlueYellow: 60, lensProfile: true },
      light: { exposure: 0.3 },
      effects: { clarity: 40, dehaze: 25, vignette: { amount: -40 }, grain: { amount: 30 } },
      detail: { sharpening: { amount: 60, masking: 10 }, noiseReduction: { luminance: 30, color: 40 } },
    },
  },

  // Masks: every component type, combination mode and local adjustment.
  { name: "mask_linear", isRaw: false, patch: { masks: [mask([linear(0.1, 0.2, 0.9, 0.8)], { exposure: 1.2 })] } },
  {
    name: "mask_linear_inverted_wb",
    isRaw: false,
    patch: { masks: [mask([{ ...linear(0.8, 0.1, 0.3, 0.9), invert: true }], { temperature: 60, tint: -40 })] },
  },
  {
    name: "mask_radial_tone",
    isRaw: false,
    patch: { masks: [mask([radial(0.4, 0.55, 0.3, 0.15, 30, 70)], { highlights: -60, shadows: 50, whites: 30, blacks: -40 })] },
  },
  {
    name: "mask_radial_hard_inverted",
    isRaw: true,
    patch: { masks: [mask([radial(0.6, 0.4, 0.2, 0.35, -50, 0)], { contrast: 80, exposure: -0.6 }, { invert: true, opacity: 60 })] },
  },
  {
    name: "mask_brush",
    isRaw: false,
    patch: {
      masks: [
        mask([brush([stroke([0.1, 0.2, 0.5, 0.3, 0.9, 0.2], 0.12, { feather: 0.7 }), stroke([0.2, 0.8, 0.7, 0.6], 0.08, { flow: 0.6, density: 0.8 }), stroke([0.45, 0.25, 0.55, 0.7], 0.05, { erase: true, flow: 0.7 }), stroke([0.85, 0.85], 0.1, { feather: 0 })])], {
          saturation: 80,
          exposure: -0.7,
        }),
      ],
    },
  },
  {
    name: "mask_color_range",
    isRaw: false,
    patch: { masks: [mask([colorRange([0.8, 0.35, 0.25], 60)], { saturation: -100, exposure: 1 })] },
  },
  { name: "mask_luminance_range", isRaw: false, patch: { masks: [mask([luminanceRange(50, 80, 40)], { exposure: -1, contrast: 30 })] } },
  {
    name: "mask_combine_add",
    isRaw: false,
    patch: { masks: [mask([radial(0.25, 0.3, 0.15, 0.15, 0, 40), linear(0.9, 0.9, 0.6, 0.6, "add"), brush([], "add")], { exposure: 1.5 })] },
  },
  {
    name: "mask_combine_subtract",
    isRaw: false,
    patch: { masks: [mask([linear(0.5, 0, 0.5, 1), radial(0.5, 0.3, 0.2, 0.12, 10, 60, "subtract")], { exposure: -1.5, saturation: 40 })] },
  },
  {
    name: "mask_combine_intersect",
    isRaw: false,
    patch: { masks: [mask([luminanceRange(20, 70, 50), { ...colorRange([0.3, 0.5, 0.8], 70, "intersect"), invert: true }], { temperature: -70, exposure: 0.8 })] },
  },
  { name: "mask_local_clarity", isRaw: false, patch: { masks: [mask([radial(0.5, 0.5, 0.4, 0.3, 0, 80)], { clarity: 100, contrast: -50 })] } },
  { name: "mask_local_clarity_negative", isRaw: true, patch: { masks: [mask([linear(0, 0.5, 1, 0.5)], { clarity: -80, shadows: 40 })] } },
  {
    name: "mask_several_in_order",
    isRaw: false,
    patch: {
      masks: [
        mask([linear(0.5, 1, 0.5, 0.3)], { exposure: 1 }),
        mask([radial(0.3, 0.4, 0.3, 0.3, 0, 50)], { temperature: 50, saturation: -60 }),
        mask([colorRange([0.6, 0.6, 0.3], 60)], { exposure: -2, whites: 80 }, { opacity: 50 }),
        // Hidden, zero opacity or without an adjustment: left out.
        mask([linear(0, 0, 1, 1)], { exposure: 3 }, { visible: false }),
        mask([linear(0, 0, 1, 1)], { exposure: 3 }, { opacity: 0 }),
        mask([linear(0, 0, 1, 1)], {}),
      ],
    },
  },
  {
    name: "mask_overlay",
    isRaw: false,
    overlayMaskId: "overlay",
    patch: { masks: [mask([radial(0.5, 0.5, 0.25, 0.2, 0, 50)], { exposure: 0.5 }, { id: "overlay" })] },
  },
  {
    name: "mask_overlay_hidden",
    isRaw: false,
    overlayMaskId: "overlay",
    patch: { masks: [mask([linear(0.2, 0.2, 0.8, 0.8)], { exposure: 2 }, { id: "overlay", visible: false })] },
  },
  // AI selections enter as planes from the caller; without its plane a mask is left out.
  {
    name: "mask_ai",
    isRaw: false,
    aiPlanes: ["subject", "sky"],
    patch: { masks: [mask([ai("subject"), { ...linear(0, 0, 1, 1, "intersect"), invert: true }], { exposure: 1.2 }), mask([ai("sky")], { temperature: -50, saturation: 50 })] },
  },
  {
    name: "mask_ai_missing",
    isRaw: false,
    aiPlanes: ["subject"],
    unsupported: ["masks.1.components.1"],
    patch: { masks: [mask([ai("subject")], { exposure: -1.5 }), mask([linear(0, 0, 1, 1), ai("sky", "add")], { exposure: 2 })] },
  },
  // A preview of a 2× larger original: positions and brush sizes are relative, clarity scales.
  {
    name: "mask_preview_scaled",
    isRaw: true,
    fullSize: [WIDTH * 2, HEIGHT * 2],
    aiPlanes: ["subject"],
    patch: {
      masks: [
        mask([brush([stroke([0.2, 0.3, 0.8, 0.7], 0.1)]), radial(0.7, 0.3, 0.15, 0.2, 20, 40, "add")], { exposure: 0.9, clarity: 70 }),
        mask([ai("subject"), luminanceRange(30, 100, 20, "intersect")], { highlights: -70, saturation: 30 }),
      ],
    },
  },
  // With crop, straighten, Transform and lens corrections the masks stay on the same content.
  {
    name: "mask_geometry",
    isRaw: true,
    rawDefaults: true,
    aiPlanes: ["subject"],
    patch: {
      crop: { ...crop(0.1, 0.05, 0.85, 0.9), angle: 6 },
      geometry: { vertical: 25, rotate: -4, scale: 105 },
      optics: { distortion: 40, vignetting: 30, caRedCyan: 40 },
      masks: [
        mask([radial(0.4, 0.5, 0.25, 0.2, 15, 60), brush([stroke([0.6, 0.2, 0.8, 0.8], 0.07, { feather: 0.3 })], "add")], { exposure: 1.1, clarity: 40 }),
        mask([ai("subject"), linear(0.1, 0.1, 0.9, 0.9, "subtract")], { temperature: 40, contrast: 40 }),
      ],
    },
  },
  {
    name: "mask_preview_geometry_everything",
    isRaw: true,
    fullSize: [WIDTH * 2, HEIGHT * 2],
    aiPlanes: ["sky"],
    patch: {
      crop: { ...crop(0.05, 0.1, 0.9, 0.95), angle: -9 },
      geometry: { horizontal: -20, offsetX: 8 },
      effects: { clarity: 30, texture: 20, vignette: { amount: -30 }, grain: { amount: 25 } },
      detail: { sharpening: { amount: 70, masking: 15 }, noiseReduction: { luminance: 20 } },
      masks: [
        mask([ai("sky"), colorRange([0.5, 0.6, 0.9], 50, "add")], { exposure: -0.8, clarity: -50, saturation: 60 }),
        mask([luminanceRange(0, 30, 30)], { shadows: 80, blacks: 50, tint: 30 }, { invert: true, opacity: 70 }),
        mask([radial(0.5, 0.5, 0.45, 0.3, -20, 90)], { exposure: 4, whites: -100 }),
      ],
    },
  },

  // Creative looks: each at both ends of its sliders.
  { name: "creative_glow_wide_low_threshold", isRaw: false, patch: { creative: { glow: { amount: 100, threshold: 0, size: 100 } } } },
  { name: "creative_glow_tight_high_threshold", isRaw: true, patch: { creative: { glow: { amount: 100, threshold: 100, size: 0 } } } },
  { name: "creative_glow_faint", isRaw: false, patch: { creative: { glow: { amount: 1, threshold: 50, size: 50 } } } },
  { name: "creative_halation_wide", isRaw: false, patch: { creative: { halation: { amount: 100, size: 100 } } } },
  { name: "creative_halation_tight", isRaw: true, patch: { creative: { halation: { amount: 100, size: 0 } }, light: { exposure: -1 } } },
  { name: "creative_soft_focus_wide", isRaw: false, patch: { creative: { softFocus: { amount: 100, size: 100 } } } },
  { name: "creative_soft_focus_tight", isRaw: false, patch: { creative: { softFocus: { amount: 100, size: 0 } }, light: { exposure: -1.5 } } },
  { name: "creative_light_leak_right_red", isRaw: false, patch: { creative: { lightLeak: { amount: 100, hue: 0, angle: 0 } } } },
  { name: "creative_light_leak_wrapped", isRaw: false, patch: { creative: { lightLeak: { amount: 100, hue: 360, angle: 360 } }, light: { exposure: -2 } } },
  { name: "creative_light_leak_corner", isRaw: true, patch: { creative: { lightLeak: { amount: 60, hue: 200, angle: 135 } } } },
  { name: "creative_flare_top_left", isRaw: false, patch: { creative: { flare: { amount: 100, x: 0, y: 0 } }, light: { exposure: -2 } } },
  { name: "creative_flare_bottom_right", isRaw: false, patch: { creative: { flare: { amount: 100, x: 100, y: 100 } }, light: { exposure: -2 } } },
  { name: "creative_flare_centre_ring", isRaw: false, patch: { creative: { flare: { amount: 40, x: 50, y: 50 } }, light: { exposure: -1 } } },
  { name: "creative_duotone_red_full", isRaw: false, patch: { creative: { duotone: { amount: 100, shadowHue: 0, highlightHue: 360 } } } },
  { name: "creative_duotone_blue_gold", isRaw: true, patch: { creative: { duotone: { amount: 100, shadowHue: 220, highlightHue: 40 } } } },
  { name: "creative_tilt_shift_top_thin", isRaw: false, patch: { creative: { tiltShift: { amount: 100, position: 0, angle: 0, width: 0 } } } },
  { name: "creative_tilt_shift_wide_turned", isRaw: false, patch: { creative: { tiltShift: { amount: 100, position: 100, angle: 180, width: 100 } } } },
  { name: "creative_tilt_shift_diagonal", isRaw: false, patch: { creative: { tiltShift: { amount: 50, position: 30, angle: 45, width: 20 } } } },
  // Every look at once, at preview scale, after the blur passes and before sharpening.
  {
    name: "creative_everything_preview",
    isRaw: true,
    rawDefaults: true,
    fullSize: [WIDTH * 4, HEIGHT * 4],
    patch: {
      effects: { clarity: 30, texture: 20, dehaze: 20, vignette: { amount: -30 }, grain: { amount: 20 } },
      detail: { sharpening: { amount: 80, masking: 10 } },
      creative: {
        glow: { amount: 60, threshold: 40, size: 70 },
        halation: { amount: 50, size: 60 },
        softFocus: { amount: 40, size: 30 },
        lightLeak: { amount: 50, hue: 30, angle: 300 },
        flare: { amount: 30, x: 20, y: 70 },
        duotone: { amount: 30, shadowHue: 200, highlightHue: 50 },
        tiltShift: { amount: 80, position: 60, angle: 20, width: 15 },
      },
    },
  },
  // With crop, straighten and masks: the looks follow the crop (output frame), after the masks.
  {
    name: "creative_crop_masks_preview",
    isRaw: true,
    fullSize: [WIDTH * 2, HEIGHT * 2],
    aiPlanes: ["subject"],
    patch: {
      crop: { ...crop(0.1, 0.05, 0.85, 0.9), angle: 8 },
      geometry: { vertical: 20 },
      masks: [
        mask([radial(0.4, 0.5, 0.25, 0.2, 15, 60)], { exposure: 1.2, clarity: 40 }),
        mask([ai("subject"), linear(0.1, 0.1, 0.9, 0.9, "subtract")], { temperature: 40, saturation: -50 }),
      ],
      creative: {
        glow: { amount: 80, threshold: 30, size: 100 },
        lightLeak: { amount: 70, hue: 330, angle: 90 },
        flare: { amount: 50, x: 30, y: 40 },
        tiltShift: { amount: 100, position: 40, angle: 160, width: 10 },
      },
    },
  },

  // Auto white balance and auto CA, measured from the input (as Develop does) and applied.
  { name: "auto_white_balance_chart", image: "ca_chart", isRaw: false, patch: { whiteBalance: { mode: "auto" } } },
  { name: "auto_white_balance_photo", isRaw: true, patch: { whiteBalance: { mode: "auto", temperature: 25, tint: -15 } } },
  { name: "auto_ca_chart", image: "ca_chart", isRaw: false, patch: { optics: { chromaticAberration: 100 } } },
  {
    name: "auto_ca_wb_crop_chart",
    image: "ca_chart",
    isRaw: true,
    patch: { whiteBalance: { mode: "auto" }, optics: { chromaticAberration: 40, caRedCyan: 30 }, crop: { ...crop(0.05, 0.1, 0.9, 0.95), angle: -5 } },
  },
];

/** A mask with unique component ids (the web app's brush cache is keyed by component id). */
function mask(components: MaskComponent[], adjust: Partial<LocalAdjustments>, extra: Partial<Mask> = {}): Mask {
  return { id: `mask-${++componentCount}`, name: "Mask", visible: true, invert: false, opacity: 100, components, adjust: { ...defaultLocalAdjustments(), ...adjust }, ...extra };
}

function component<T extends MaskComponent["type"]>(type: T, mode: ComponentMode, fields: object): MaskComponent {
  return { ...newComponent(type, `component-${++componentCount}`, mode), ...fields } as MaskComponent;
}

function linear(x0: number, y0: number, x1: number, y1: number, mode: ComponentMode = "add") {
  return component("linear", mode, { x0, y0, x1, y1 });
}

function radial(cx: number, cy: number, rx: number, ry: number, angle: number, feather: number, mode: ComponentMode = "add") {
  return component("radial", mode, { cx, cy, rx, ry, angle, feather });
}

function brush(strokes: BrushStroke[], mode: ComponentMode = "add") {
  return component("brush", mode, { strokes });
}

function stroke(points: number[], size: number, options: Partial<BrushStroke> = {}): BrushStroke {
  return { size, feather: 0.5, flow: 1, density: 1, erase: false, points, ...options };
}

function colorRange(sample: [number, number, number], range: number, mode: ComponentMode = "add") {
  return component("color", mode, { sample, range });
}

function luminanceRange(low: number, high: number, smoothness: number, mode: ComponentMode = "add") {
  return component("luminance", mode, { low, high, smoothness });
}

function ai(target: "subject" | "sky", mode: ComponentMode = "add") {
  return component("ai", mode, { target });
}

function crop(left: number, top: number, right: number, bottom: number) {
  return { left, top, right, bottom };
}

function hsl(hue: number, saturation: number, luminance: number) {
  return { hue, saturation, luminance };
}

function wheel(hue: number, saturation: number, luminance: number) {
  return { hue, saturation, luminance };
}

function swatch(values: Partial<PointColor> & { hue: number }): PointColor {
  return { ...newPointColor(`swatch-${values.hue}`, [0, 0.5, 0.5]), ...values };
}

/** RGB of an RGBA float image, at the precision of its Float32Array (9 significant digits). */
function compact(data: Float32Array): number[] {
  return Array.from(data)
    .filter((_, i) => i % 4 !== 3)
    .map((v) => Number(v.toPrecision(9)));
}

/** Plane values at Float32Array precision. */
function planeValues(plane: Plane): number[] {
  return Array.from(plane.data).map((v) => Number(v.toPrecision(9)));
}

/**
 * A larger image made of shuffled test-photo pixels (pure integer indexing, so the Rust test
 * builds the same image). Large enough for the reduced-resolution paths of the blur filters
 * (downsample factor > 1), which the full renders of the small test photo never reach.
 */
const FILTER_WIDTH = 130;
const FILTER_HEIGHT = 100;

function filterImage(source: FloatImage): FloatImage {
  const img = createImage(FILTER_WIDTH, FILTER_HEIGHT);
  for (let y = 0; y < FILTER_HEIGHT; y++) {
    for (let x = 0; x < FILTER_WIDTH; x++) {
      const sx = (x * 5 + y) % WIDTH;
      const sy = (y * 7) % HEIGHT;
      img.data.set(source.data.subarray((sy * WIDTH + sx) * 4, (sy * WIDTH + sx) * 4 + 4), (y * FILTER_WIDTH + x) * 4);
    }
  }
  return img;
}

/** The blur building blocks on their own: blurred luma, dark channel, atmosphere, stats proxy. */
function filterGolden(source: FloatImage) {
  const img = filterImage(source);
  const blurred = [3, 12, 30].map((sigma) => {
    const { plane, factor } = blurredLuma(img, sigma);
    return { sigma, factor, width: plane.width, height: plane.height, plane: planeValues(plane) };
  });
  const atmosphere: [number, number, number] = [0.9, 0.8, 0.7];
  const dark = darkChannel(img, atmosphere);
  const matrix: [number, number, number, number, number, number, number, number, number] = [0.36, 0.03, -0.015, 0.006, 0.27, 0.009, -0.03, 0.015, 0.42];
  const proxy = downscaleImage(img, 64);
  // Light buffers of the creative looks at reduced resolution (factors 2, 3 and 4), with a few
  // reads at full-resolution pixels.
  const lights = ([[Spread.Glow, 12], [Spread.Halation, 30], [Spread.All, 20]] as const).map(([spread, sigma]) => {
    const threshold = decode(0.35 + 0.7 * 0.6);
    const buffer = lightBuffer(img, spread, sigma, threshold);
    const samples = [[0, 0], [7, 3], [64, 50], [129, 99], [33, 81]].map(([x, y]) => [x, y, ...sampleLight(buffer, x, y)]);
    return { spread, sigma, threshold, factor: buffer.factor, width: buffer.image.width, height: buffer.image.height, rgb: compact(buffer.image.data), samples };
  });
  return {
    width: FILTER_WIDTH,
    height: FILTER_HEIGHT,
    blurredLuma: blurred,
    darkChannel: { atmosphere, factor: dark.factor, width: dark.plane.width, height: dark.plane.height, plane: planeValues(dark.plane) },
    atmosphere: { matrix, result: estimateAtmosphere(img, matrix) },
    proxy: { maxSize: 64, width: proxy.width, height: proxy.height, rgb: compact(proxy.data) },
    lightBuffers: lights,
  };
}

test("write golden data", () => {
  const source = testImage();
  const toSrgb = conversionMatrix("rec2020", "srgb");
  // Develop measures every photo once (Auto white balance, auto CA) and passes the results along.
  const analyses = new Map<FloatImage, ReturnType<typeof analyzeImage>>();
  const analysis = (img: FloatImage) => analyses.get(img) ?? analyses.set(img, analyzeImage(img)).get(img)!;
  const cases = CASES.map(({ name, image, isRaw, patch, rawDefaults, fullSize, overlayMaskId, aiPlanes = [], unsupported = [] }) => {
    const settings: DevelopSettings = mergeSettings(rawDefaults ? defaultSettingsFor(true) : defaultSettings(), patch);
    const input = image ? IMAGES[image] : source;
    const [fullWidth, fullHeight] = fullSize ?? [input.width, input.height];
    const ai: AiPlaneLookup = (target) => (aiPlanes.includes(target as keyof typeof AI_PLANES) ? { plane: AI_PLANES[target as keyof typeof AI_PLANES], version: target } : null);
    const { whiteBalance: autoWhiteBalance, lateralCa: autoCa } = analysis(input);
    const params = buildRenderParams(settings, { isRaw, srcWidth: input.width, srcHeight: input.height, fullWidth, fullHeight, overlayMaskId, ai, autoWhiteBalance, autoCa });
    const encoded = renderCpu({ source: input, params });
    const srgb = outputTransform(encoded, toSrgb);
    const rgb = (img: FloatImage) => compact(img.data);
    const { width, height } = encoded;
    const planes = Object.fromEntries(aiPlanes.map((t) => [t, { width: AI_PLANES[t].width, height: AI_PLANES[t].height, data: planeValues(AI_PLANES[t]) }]));
    return { name, image, isRaw, fullWidth, fullHeight, overlayMaskId, aiPlanes: planes, unsupported, settings, width, height, encoded: rgb(encoded), srgb: rgb(srgb) };
  });
  // The measurements on their own, for every input image.
  const inputs: Array<[string, FloatImage]> = [["photo", source], ...Object.entries(IMAGES)];
  const auto = inputs.map(([image, img]) => ({ image, whiteBalance: analysis(img).whiteBalance, lateralCa: analysis(img).lateralCa }));
  const out = {
    note: "Generated by native/golden/develop.golden.ts from the TypeScript CPU reference renderer. Do not edit.",
    width: WIDTH,
    height: HEIGHT,
    input: compact(source.data),
    images: Object.fromEntries(Object.entries(IMAGES).map(([name, img]) => [name, { width: img.width, height: img.height, rgb: compact(img.data) }])),
    cases,
    auto,
    filters: filterGolden(source),
  };
  const path = fileURLToPath(new URL("../crates/pe-develop/tests/golden/develop.json", import.meta.url));
  writeFileSync(path, JSON.stringify(out));
  // The web app's defaults: the Rust port reports every setting that differs from them and that it
  // cannot render yet.
  const defaultsPath = fileURLToPath(new URL("../crates/pe-develop/tests/golden/default-settings.json", import.meta.url));
  writeFileSync(defaultsPath, JSON.stringify(defaultSettings(), null, 2) + "\n");
});
