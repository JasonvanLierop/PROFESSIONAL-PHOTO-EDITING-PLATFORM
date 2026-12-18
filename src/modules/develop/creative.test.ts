import { describe, expect, it } from "vitest";
import { createEditDocument, migrateEditDocument } from "./editDocument";
import { creativeActive } from "./pipeline/creative";
import { renderCpu } from "./pipeline/cpuRenderer";
import type { FloatImage } from "./pipeline/image";
import { buildRenderParams } from "./pipeline/params";
import { defaultSettings, mergeSettings, sanitizeSettingsPatch, SETTINGS_GROUPS, type DeepPartial, type DevelopSettings } from "./settings";

const W = 160;
const H = 100;

function image(width: number, height: number, fn: (x: number, y: number) => number): FloatImage {
  const data = new Float32Array(width * height * 4);
  for (let y = 0; y < height; y++) {
    for (let x = 0; x < width; x++) {
      const v = fn(x, y);
      data.set([v, v, v, 1], (y * width + x) * 4);
    }
  }
  return { width, height, data };
}

/** Dark grey scene (linear 0.03) with a bright disc (linear 4, clipped highlights) of radius 5 at (60, 50). */
const scene = image(W, H, (x, y) => (Math.hypot(x + 0.5 - 60, y + 0.5 - 50) < 5 ? 4 : 0.03));

function render(patch: DeepPartial<DevelopSettings>, source = scene): FloatImage {
  const s = mergeSettings(defaultSettings(), patch);
  const ctx = { isRaw: false, srcWidth: source.width, srcHeight: source.height, fullWidth: source.width, fullHeight: source.height };
  return renderCpu({ source, params: buildRenderParams(s, ctx) });
}

const px = (img: FloatImage, x: number, y: number) => Array.from(img.data.subarray((y * img.width + x) * 4, (y * img.width + x) * 4 + 3));
const grey = (img: FloatImage, x: number, y: number) => px(img, x, y).reduce((a, b) => a + b, 0) / 3;

describe("creative looks", () => {
  const plain = render({});

  it("are off by default and change nothing", () => {
    const s = defaultSettings();
    expect(creativeActive(buildRenderParams(s, { isRaw: false, srcWidth: W, srcHeight: H, fullWidth: W, fullHeight: H }))).toBe(false);
  });

  it("glow spreads highlights into their surroundings, and only above the threshold", () => {
    const glow = render({ creative: { glow: { amount: 80, threshold: 70, size: 40 } } });
    expect(grey(glow, 70, 50) - grey(plain, 70, 50)).toBeGreaterThan(0.1); // 10 px from the disc
    expect(Math.abs(grey(glow, 150, 5) - grey(plain, 150, 5))).toBeLessThan(0.01); // far away
    // A scene without highlights does not glow.
    const dim = image(W, H, (x) => 0.02 + (x / W) * 0.1);
    const dimGlow = render({ creative: { glow: { amount: 80, threshold: 70, size: 40 } } }, dim);
    const dimPlain = render({}, dim);
    let worst = 0;
    for (let i = 0; i < dim.data.length; i += 4) worst = Math.max(worst, Math.abs(dimGlow.data[i] - dimPlain.data[i]));
    expect(worst).toBeLessThan(0.005);
  });

  it("halation is a red-orange fringe around bright areas", () => {
    const hal = render({ creative: { halation: { amount: 80, size: 80 } } });
    const [r, g, b] = px(hal, 66, 50); // just outside the disc
    const [r0, g0, b0] = px(plain, 66, 50);
    expect(r - r0).toBeGreaterThan(0.1);
    expect(r - r0).toBeGreaterThan(1.5 * (g - g0)); // 1 : 0.35 in linear light, less apart once encoded
    expect(g - g0).toBeGreaterThan(b - b0);
  });

  it("soft focus lightens the shadows next to bright areas and keeps the highlights", () => {
    const soft = render({ creative: { softFocus: { amount: 80, size: 60 } } });
    expect(grey(soft, 66, 50)).toBeGreaterThan(grey(plain, 66, 50) + 0.05);
    expect(grey(soft, 60, 50)).toBeCloseTo(grey(plain, 60, 50), 2);
  });

  it("a light leak washes in from the chosen edge in the chosen colour", () => {
    // From the right (0°), warm orange (25°).
    const leak = render({ creative: { lightLeak: { amount: 90, hue: 25, angle: 0 } } });
    const [r, g, b] = px(leak, W - 2, 80);
    expect(r - grey(plain, W - 2, 80)).toBeGreaterThan(0.25);
    expect(r).toBeGreaterThan(g);
    expect(g).toBeGreaterThan(b);
    expect(grey(leak, 2, 80)).toBeCloseTo(grey(plain, 2, 80), 3); // the far edge is untouched
    // From the top (90°): the top edge, not the right one.
    const top = render({ creative: { lightLeak: { amount: 90, hue: 25, angle: 90 } } });
    expect(grey(top, 100, 1)).toBeGreaterThan(grey(plain, 100, 1) + 0.2);
    expect(grey(top, 100, H - 2)).toBeCloseTo(grey(plain, 100, H - 2), 3);
  });

  it("a flare is brightest at its position and fades away from it", () => {
    const flare = render({ creative: { flare: { amount: 60, x: 25, y: 70 } } });
    const at = grey(flare, 40, 70) - grey(plain, 40, 70);
    const near = grey(flare, 52, 70) - grey(plain, 52, 70);
    const far = grey(flare, 150, 10) - grey(plain, 150, 10);
    expect(at).toBeGreaterThan(0.3);
    expect(near).toBeLessThan(at);
    expect(near).toBeGreaterThan(far);
    expect(far).toBeLessThan(0.03);
  });

  it("duotone tints the shadows with one hue and the highlights with another", () => {
    const ramp = image(W, H, (x) => 0.002 + (x / W) ** 2.2 * 0.9);
    const duo = render({ creative: { duotone: { amount: 100, shadowHue: 220, highlightHue: 40 } } }, ramp);
    const [rs, , bs] = px(duo, 30, 50); // shadows: blue
    const [rh, , bh] = px(duo, 130, 50); // highlights: amber
    expect(bs - rs).toBeGreaterThan(0.03);
    expect(rh - bh).toBeGreaterThan(0.03);
    // Brightness (luma) is kept: only the colour changes.
    const plainRamp = render({}, ramp);
    const luma = (img: FloatImage, x: number) => {
      const [r, g, b] = px(img, x, 50);
      return 0.2627 * r + 0.678 * g + 0.0593 * b;
    };
    for (const x of [30, 80, 130]) expect(Math.abs(luma(duo, x) - luma(plainRamp, x))).toBeLessThan(0.01);
  });

  it("tilt-shift keeps the band sharp and blurs more with distance from it, along the chosen angle", () => {
    // Vertical stripes 2 px wide: their contrast shows how blurred a row is.
    const stripes = image(W, H, (x) => (Math.floor(x / 2) % 2 ? 0.5 : 0.02));
    const contrast = (img: FloatImage, y: number, x0 = 40, x1 = 120) => {
      let sum = 0;
      for (let x = x0; x < x1; x++) sum += Math.abs(grey(img, x, y) - grey(img, x + 1, y));
      return sum / (x1 - x0);
    };
    const plainStripes = render({}, stripes);
    const tilt = render({ creative: { tiltShift: { amount: 60, position: 50, angle: 0, width: 10 } } }, stripes);
    // Band: rows within 3 % of the long side (4.8 px) of the middle stay exactly as they were.
    for (const y of [48, 50, 52]) expect(px(tilt, 60, y)).toEqual(px(plainStripes, 60, y));
    const near = contrast(tilt, 50 + 12);
    const mid = contrast(tilt, 50 + 25);
    const far = contrast(tilt, 99);
    expect(near).toBeLessThan(contrast(plainStripes, 62));
    expect(mid).toBeLessThan(near);
    expect(far).toBeLessThan(mid);
    expect(far).toBeLessThan(0.1 * contrast(plainStripes, 99));
    // Halfway along the ramp (row 75) the stripes are blurred, not a faded mix of sharp and
    // blurred stripes (blur of σ 1 px leaves about 0.3 of their contrast; a 50 % mix over 0.5).
    expect(mid).toBeLessThan(0.4 * contrast(plainStripes, 75));
    // Symmetric about the band.
    expect(Math.abs(contrast(tilt, 50 - 25) - mid)).toBeLessThan(0.15 * mid + 1e-4);
    // Turned 90°, the band is vertical: the middle column's rows all stay sharp, the left edge is blurred.
    const turned = render({ creative: { tiltShift: { amount: 60, position: 50, angle: 90, width: 10 } } }, stripes);
    for (const y of [5, 50, 95]) expect(px(turned, 80, y)).toEqual(px(plainStripes, 80, y));
    expect(contrast(turned, 50, 2, 20)).toBeLessThan(0.3 * contrast(plainStripes, 50, 2, 20));
    // The position moves a vertical band too (across itself: % of the width).
    const left = render({ creative: { tiltShift: { amount: 60, position: 20, angle: 90, width: 10 } } }, stripes);
    for (const y of [5, 50, 95]) expect(px(left, 32, y)).toEqual(px(plainStripes, 32, y));
    expect(contrast(left, 50, 100, 140)).toBeLessThan(0.3 * contrast(plainStripes, 50, 100, 140));
    // The band moves with the position.
    const high = render({ creative: { tiltShift: { amount: 60, position: 10, angle: 0, width: 10 } } }, stripes);
    expect(px(high, 60, 10)).toEqual(px(plainStripes, 60, 10));
    expect(contrast(high, 50)).toBeLessThan(contrast(tilt, 50) * 0.5);
  });

  it("look the same in a preview and at full size (sizes scale with the image)", () => {
    const big = image(W * 4, H * 4, (x, y) => (Math.hypot(x + 0.5 - 240, y + 0.5 - 200) < 20 ? 4 : 0.03));
    const s = mergeSettings(defaultSettings(), {
      creative: { glow: { amount: 80, threshold: 70, size: 40 }, halation: { amount: 50, size: 50 }, tiltShift: { amount: 50, position: 30, angle: 20, width: 5 } },
    });
    const full = renderCpu({ source: big, params: buildRenderParams(s, { isRaw: false, srcWidth: W * 4, srcHeight: H * 4, fullWidth: W * 4, fullHeight: H * 4 }) });
    const preview = renderCpu({ source: scene, params: buildRenderParams(s, { isRaw: false, srcWidth: W, srcHeight: H, fullWidth: W * 4, fullHeight: H * 4 }) });
    for (const [x, y] of [[70, 50], [80, 50], [60, 65], [100, 30]]) {
      expect(Math.abs(grey(preview, x, y) - grey(full, x * 4 + 2, y * 4 + 2))).toBeLessThan(0.03);
    }
    // Tilt-shift alone, the disc fully in the blurred part: it spreads as far in both.
    const tilt = mergeSettings(defaultSettings(), { creative: { tiltShift: { amount: 80, position: 0, angle: 0, width: 0 } } });
    const tiltFull = renderCpu({ source: big, params: buildRenderParams(tilt, { isRaw: false, srcWidth: W * 4, srcHeight: H * 4, fullWidth: W * 4, fullHeight: H * 4 }) });
    const tiltPreview = renderCpu({ source: scene, params: buildRenderParams(tilt, { isRaw: false, srcWidth: W, srcHeight: H, fullWidth: W * 4, fullHeight: H * 4 }) });
    for (const [x, y] of [[60, 50], [64, 50], [67, 50], [60, 58], [72, 50]]) {
      expect(Math.abs(grey(tiltPreview, x, y) - grey(tiltFull, x * 4 + 2, y * 4 + 2))).toBeLessThan(0.03);
    }
  }, 20_000); // four CPU renders, two at 4× size

  it("are a settings group, validated in settings files and filled in for old edit documents", () => {
    expect(SETTINGS_GROUPS.some((g) => g.id === "creative")).toBe(true);
    const patch = sanitizeSettingsPatch({ creative: { glow: { amount: 50, bogus: 1 }, flare: { x: "left" } } });
    expect(patch.creative).toEqual({ glow: { amount: 50 }, flare: {} });
    const old = createEditDocument("p1", false) as unknown as { settings: Record<string, unknown> };
    delete old.settings.creative;
    expect(migrateEditDocument(old).settings.creative).toEqual(defaultSettings().creative);
    const partial = createEditDocument("p2", false) as unknown as { settings: { creative: unknown } };
    partial.settings.creative = { glow: { amount: 30 } };
    expect(migrateEditDocument(partial).settings.creative.glow).toEqual({ amount: 30, threshold: 70, size: 50 });
  });
});
