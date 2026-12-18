import {
  clamp,
  clampSettings,
  cloneSettings,
  getPath,
  leafPaths,
  RANGES,
  setPath,
  type DeepPartial,
  type DevelopSettings,
} from "./settings";

/**
 * Colour profiles.
 *
 * A profile is the *starting point* of the colour/tone rendering, kept separate from presets
 * and from the user's slider values: the sliders the user sees are never changed by a profile.
 * Internally the renderer adds the profile's adjustments (scaled by Profile Amount) on top of
 * the user's settings.
 *
 * - `rawContrast` is the base tone rendering needed for scene-linear RAW data (camera-like look);
 *   it is not applied to JPEG/PNG/TIFF, which are already display-rendered.
 * - `look` is a set of setting offsets that define the profile's character.
 */
export interface ProfileDefinition {
  id: string;
  name: string;
  kind: "basic" | "creative";
  description: string;
  rawContrast: number;
  look: DeepPartial<DevelopSettings>;
}

export const PROFILES: ProfileDefinition[] = [
  {
    id: "standard",
    name: "Standard",
    kind: "basic",
    description: "Balanced, general-purpose rendering.",
    rawContrast: 25,
    look: {},
  },
  {
    id: "neutral",
    name: "Neutral",
    kind: "basic",
    description: "Low contrast, restrained colour — a flat starting point for heavy grading.",
    rawContrast: 5,
    look: { color: { saturation: -8 } },
  },
  {
    id: "vivid",
    name: "Vivid",
    kind: "basic",
    description: "Punchy contrast and saturated colour.",
    rawContrast: 35,
    look: { color: { saturation: 15, vibrance: 10 } },
  },
  {
    id: "portrait",
    name: "Portrait",
    kind: "basic",
    description: "Gentle contrast with smooth, natural skin tones.",
    rawContrast: 15,
    look: {
      colorMixer: { orange: { hue: 0, saturation: -8, luminance: 6 }, red: { hue: 4, saturation: -5, luminance: 0 } },
    },
  },
  {
    id: "landscape",
    name: "Landscape",
    kind: "basic",
    description: "Richer greens and blues with extra depth.",
    rawContrast: 30,
    look: {
      color: { vibrance: 12 },
      colorMixer: {
        green: { hue: 0, saturation: 12, luminance: 0 },
        blue: { hue: 0, saturation: 10, luminance: -6 },
        aqua: { hue: 0, saturation: 8, luminance: 0 },
      },
    },
  },
  {
    id: "monochrome",
    name: "Monochrome",
    kind: "basic",
    description: "Black & white conversion with a neutral channel mix.",
    rawContrast: 30,
    look: { blackAndWhite: { enabled: true } },
  },
  {
    id: "matte",
    name: "Matte",
    kind: "creative",
    description: "Lifted blacks and softened highlights.",
    rawContrast: 15,
    look: {
      toneCurve: { shadows: 30, highlights: -15 },
      light: { blacks: 20 },
      color: { saturation: -10 },
    },
  },
  {
    id: "cinematic",
    name: "Cinematic",
    kind: "creative",
    description: "Teal shadows and warm highlights.",
    rawContrast: 30,
    look: {
      colorGrading: {
        shadows: { hue: 195, saturation: 25, luminance: 0 },
        highlights: { hue: 38, saturation: 22, luminance: 0 },
      },
      color: { saturation: -6 },
    },
  },
  {
    id: "vintage",
    name: "Vintage",
    kind: "creative",
    description: "Faded, warm film-like rendering.",
    rawContrast: 10,
    look: {
      toneCurve: { shadows: 25 },
      whiteBalance: { temperature: 10 },
      color: { saturation: -18 },
      colorGrading: { midtones: { hue: 40, saturation: 12, luminance: 0 } },
    },
  },
];

export function findProfile(id: string): ProfileDefinition {
  return PROFILES.find((p) => p.id === id) ?? PROFILES[0];
}

/**
 * Resolves the settings the renderer actually uses: user settings + profile look × amount.
 * Numeric look values are offsets; booleans are applied when the amount is above zero.
 * Also returns the base contrast that is folded into the tone LUT.
 */
export function resolveEffectiveSettings(
  settings: DevelopSettings,
  isRaw: boolean,
): { effective: DevelopSettings; baseContrast: number } {
  const profile = findProfile(settings.profile);
  // Clamped like every slider, so an out-of-range amount (e.g. from an old or edited sidecar)
  // cannot push the look beyond what the Amount slider allows.
  const { min, max } = RANGES.profileAmount;
  const amount = (Number.isFinite(settings.profileAmount) ? clamp(settings.profileAmount, min, max) : 0) / 100;
  const effective = cloneSettings(settings);
  for (const path of leafPaths(profile.look)) {
    const delta = getPath(profile.look, path);
    const current = getPath(effective, path);
    if (typeof delta === "number" && typeof current === "number") {
      // Hue angles of colour-grading wheels are set, not added — but never over a wheel
      // the user is already using (saturation > 0), so the user's own grading wins.
      const isWheelHue = path.startsWith("colorGrading.") && path.endsWith(".hue");
      if (isWheelHue) {
        const userSaturation = getPath(settings, path.replace(/\.hue$/, ".saturation"));
        if (userSaturation === 0) setPath(effective, path, delta);
      } else {
        setPath(effective, path, current + delta * amount);
      }
    } else if (typeof delta === "boolean" && amount > 0) {
      setPath(effective, path, delta);
    }
  }
  const baseContrast = isRaw ? profile.rawContrast * amount : 0;
  return { effective: clampSettings(effective), baseContrast };
}
