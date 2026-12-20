import { describe, expect, it } from "vitest";
import { decode, encode, luma, whiteBalanceGains } from "./color";
import { MonotoneCurve } from "./curve";
import { srgb8ToWorking, encodedWorkingTo8, linear16ToWorking, linear16ToWorkingResized, resizeImage } from "./pipeline/convert";
import { createImage, type FloatImage } from "./pipeline/image";
import { buildRenderParams, type RenderContext } from "./pipeline/params";
import { renderCpu } from "./pipeline/cpuRenderer";
import { grainNoise } from "./pipeline/noise";
import { defaultSettings, defaultSettingsFor, type DevelopSettings } from "./settings";
import { newPointColor, pickedToWorkingHsv } from "./pointColor";
import { buildToneLut, LUT_SIZE, MASTER_DOMAIN, sampleLut } from "./toneLut";

/** A deterministic test photo: horizontal grey ramp, colour patches and a gradient. */
function testImage(width = 64, height = 48): FloatImage {
  const rgba = new Uint8ClampedArray(width * height * 4);
  for (let y = 0; y < height; y++) {
    for (let x = 0; x < width; x++) {
      const i = (y * width + x) * 4;
      if (y < height / 3) {
        const v = Math.round((x / (width - 1)) * 255);
        rgba.set([v, v, v, 255], i);
      } else if (y < (2 * height) / 3) {
        const patch = Math.floor((x / width) * 4);
        const colours = [
          [200, 60, 50],
          [60, 160, 70],
          [50, 90, 200],
          [220, 170, 130],
        ];
        rgba.set([...colours[patch], 255], i);
      } else {
        rgba.set([Math.round((x / width) * 255), Math.round((y / height) * 255), 128, 255], i);
      }
    }
  }
  return srgb8ToWorking(rgba, width, height);
}

function ctx(img: FloatImage, extra: Partial<RenderContext> = {}): RenderContext {
  return { isRaw: false, srcWidth: img.width, srcHeight: img.height, fullWidth: img.width, fullHeight: img.height, ...extra };
}

function render(img: FloatImage, edit: (s: DevelopSettings) => void = () => {}, extra: Partial<RenderContext> = {}) {
  const s = defaultSettings();
  edit(s);
  const params = buildRenderParams(s, ctx(img, extra));
  const out = renderCpu({ source: img, params });
  return { out, bytes: encodedWorkingTo8(out, "srgb"), params };
}

function pixel(bytes: Uint8ClampedArray, width: number, x: number, y: number): number[] {
  const i = (y * width + x) * 4;
  return [bytes[i], bytes[i + 1], bytes[i + 2]];
}

function meanLuma(img: FloatImage): number {
  let s = 0;
  for (let i = 0; i < img.width * img.height; i++) s += luma(img.data[i * 4], img.data[i * 4 + 1], img.data[i * 4 + 2]);
  return s / (img.width * img.height);
}

describe("colour maths", () => {
  it("round-trips the sRGB transfer curve, including values above 1", () => {
    for (const v of [0, 0.001, 0.2, 0.5, 1, 2.5]) expect(decode(encode(v))).toBeCloseTo(v, 6);
  });

  it("warms with positive temperature and adds magenta with positive tint", () => {
    const warm = whiteBalanceGains(50, 0);
    expect(warm[0] / warm[2]).toBeGreaterThan(1.1);
    const cool = whiteBalanceGains(-50, 0);
    expect(cool[0] / cool[2]).toBeLessThan(0.9);
    const neutral = whiteBalanceGains(0, 0);
    neutral.forEach((g) => expect(g).toBeCloseTo(1, 3));
    const magenta = whiteBalanceGains(0, 50);
    expect(magenta[1]).toBeLessThan(magenta[0]);
  });
});

describe("monotone curve", () => {
  it("passes through its points and never overshoots", () => {
    const c = new MonotoneCurve([
      { x: 0, y: 0 },
      { x: 0.3, y: 0.6 },
      { x: 0.35, y: 0.62 },
      { x: 1, y: 1 },
    ]);
    expect(c.evaluate(0.3)).toBeCloseTo(0.6);
    let prev = -1;
    for (let i = 0; i <= 1000; i++) {
      const y = c.evaluate(i / 1000);
      expect(y).toBeGreaterThanOrEqual(prev - 1e-9);
      expect(y).toBeLessThanOrEqual(1);
      prev = y;
    }
  });
});

describe("tone LUT", () => {
  it("is the identity on 0..1 for default settings", () => {
    const s = defaultSettings();
    const lut = buildToneLut({ light: s.light, toneCurve: s.toneCurve });
    for (const v of [0, 0.1, 0.33, 0.5, 0.77, 1]) {
      expect(sampleLut(lut, 0, v, MASTER_DOMAIN)).toBeCloseTo(v, 3);
      expect(sampleLut(lut, 1, v, 1)).toBeCloseTo(v, 3);
    }
  });

  it("stays monotone for extreme and conflicting slider combinations", () => {
    const s = defaultSettings();
    Object.assign(s.light, { contrast: 100, highlights: -100, shadows: 100, whites: 100, blacks: -100 });
    Object.assign(s.toneCurve, { shadows: 100, darks: -100, lights: 100, highlights: -100 });
    const lut = buildToneLut({ light: s.light, toneCurve: s.toneCurve });
    for (let i = 1; i < LUT_SIZE; i++) expect(lut[i]).toBeGreaterThanOrEqual(lut[i - 1]);
  });

  it("recovers highlights above 1.0 when Highlights is negative", () => {
    const s = defaultSettings();
    const flat = buildToneLut({ light: s.light, toneCurve: s.toneCurve });
    s.light.highlights = -100;
    const recovered = buildToneLut({ light: s.light, toneCurve: s.toneCurve });
    // Without recovery 1.2 and 1.6 both clip to 1; with recovery they stay distinct.
    expect(sampleLut(flat, 0, 1.2, MASTER_DOMAIN)).toBe(1);
    expect(sampleLut(recovered, 0, 1.6, MASTER_DOMAIN) - sampleLut(recovered, 0, 1.2, MASTER_DOMAIN)).toBeGreaterThan(0.01);
  });
});

describe("CPU pipeline", () => {
  const img = testImage();

  it("leaves a non-RAW image unchanged with default settings", () => {
    const rgba = new Uint8ClampedArray(img.width * img.height * 4);
    const src = encodedWorkingTo8(
      { ...img, data: img.data.map((v, i) => (i % 4 === 3 ? 1 : encode(v))) },
      "srgb",
    );
    rgba.set(src);
    const { bytes } = render(img);
    let maxDiff = 0;
    for (let i = 0; i < bytes.length; i++) maxDiff = Math.max(maxDiff, Math.abs(bytes[i] - rgba[i]));
    expect(maxDiff).toBeLessThanOrEqual(1);
  });

  it("brightens by one stop with Exposure +1", () => {
    const base = render(img).out;
    const brighter = render(img, (s) => (s.light.exposure = 1)).out;
    // Mid grey (encoded 0.5 → linear 0.214) should become linear ~0.43 (encoded ~0.69).
    const x = Math.round((0.5 * (img.width - 1)));
    const before = decode(base.data[(2 * img.width + x) * 4]);
    const after = decode(brighter.data[(2 * img.width + x) * 4]);
    expect(after / before).toBeCloseTo(2, 1);
    expect(meanLuma(brighter)).toBeGreaterThan(meanLuma(base));
  });

  it("increases tonal spread with Contrast", () => {
    const { bytes: flat } = render(img);
    const { bytes: punchy } = render(img, (s) => (s.light.contrast = 80));
    const dark = 8;
    const bright = img.width - 9;
    expect(pixel(punchy, img.width, dark, 2)[0]).toBeLessThan(pixel(flat, img.width, dark, 2)[0]);
    expect(pixel(punchy, img.width, bright, 2)[0]).toBeGreaterThan(pixel(flat, img.width, bright, 2)[0]);
  });

  it("lifts shadows without touching white", () => {
    const { bytes: base } = render(img);
    const { bytes: lifted } = render(img, (s) => (s.light.shadows = 100));
    expect(pixel(lifted, img.width, 12, 2)[0]).toBeGreaterThan(pixel(base, img.width, 12, 2)[0] + 5);
    expect(pixel(lifted, img.width, img.width - 1, 2)[0]).toBe(255);
  });

  it("removes colour with Saturation -100 and with Black & White", () => {
    for (const edit of [(s: DevelopSettings) => (s.color.saturation = -100), (s: DevelopSettings) => (s.blackAndWhite.enabled = true)]) {
      const { bytes } = render(img, edit);
      const [r, g, b] = pixel(bytes, img.width, 5, 20);
      expect(Math.abs(r - g)).toBeLessThanOrEqual(1);
      expect(Math.abs(g - b)).toBeLessThanOrEqual(1);
    }
  });

  it("darkens only the red patch with a red luminance mix in Black & White", () => {
    const { bytes: plain } = render(img, (s) => (s.blackAndWhite.enabled = true));
    const { bytes: mixed } = render(img, (s) => {
      s.blackAndWhite.enabled = true;
      s.blackAndWhite.mix.red = -100;
    });
    const red = [5, 20] as const;
    const blue = [40, 20] as const;
    expect(pixel(mixed, img.width, ...red)[0]).toBeLessThan(pixel(plain, img.width, ...red)[0] - 10);
    expect(Math.abs(pixel(mixed, img.width, ...blue)[0] - pixel(plain, img.width, ...blue)[0])).toBeLessThanOrEqual(2);
  });

  it("shifts hues per band with the colour mixer", () => {
    const { bytes } = render(img, (s) => (s.colorMixer.blue.hue = 100));
    const { bytes: base } = render(img);
    const before = pixel(base, img.width, 40, 20);
    const after = pixel(bytes, img.width, 40, 20);
    // Blue hue +100 moves blue towards purple: red channel rises.
    expect(after[0]).toBeGreaterThan(before[0] + 5);
    // Green patch untouched.
    expect(pixel(bytes, img.width, 24, 20)).toEqual(pixel(base, img.width, 24, 20));
  });

  it("changes only the picked colour with Point Color", () => {
    const { bytes: base } = render(img);
    const red = [5, 20] as const;
    const picked = pixel(base, img.width, ...red) as [number, number, number];
    const swatch = { ...newPointColor("p1", pickedToWorkingHsv(picked)), hueShift: 100, luminanceShift: -50 };
    const { bytes } = render(img, (s) => (s.pointColors = [swatch]));
    const after = pixel(bytes, img.width, ...red);
    // Red hue +30° moves towards orange: green rises; luminance -50 darkens red.
    expect(after[1]).toBeGreaterThan(picked[1] + 10);
    expect(after[0]).toBeLessThan(picked[0] - 10);
    // Green, blue and skin patches and the grey ramp stay exactly as they were.
    for (const [x, y] of [
      [24, 20],
      [40, 20],
      [5, 5],
      [60, 5],
    ] as const) {
      expect(pixel(bytes, img.width, x, y)).toEqual(pixel(base, img.width, x, y));
    }
    // A swatch that shifts nothing costs nothing: the render is identical.
    expect(render(img, (s) => (s.pointColors = [{ ...swatch, hueShift: 0, luminanceShift: 0 }])).bytes).toEqual(base);
  });

  it("warms the image with Temperature", () => {
    const { bytes } = render(img, (s) => (s.whiteBalance.temperature = 60));
    const [r, , b] = pixel(bytes, img.width, 32, 2);
    expect(r).toBeGreaterThan(b + 10);
  });

  it("crops to the requested size and keeps the centre", () => {
    const { out } = render(img, (s) => Object.assign(s.crop, { left: 0.25, top: 0.25, right: 0.75, bottom: 0.75 }));
    expect(out.width).toBe(32);
    expect(out.height).toBe(24);
  });

  it("keeps the photo's border neutral when chromatic aberration is removed", () => {
    // The correction samples red and blue 0.4 % further out than green: near the border of a
    // 1000 px photo that is over a pixel outside it, while green is inside. They must take the
    // edge pixel there, not black (which would draw a coloured line around the photo).
    const grey = createImage(1000, 600);
    for (let i = 0; i < grey.data.length; i += 4) grey.data.set([0.4, 0.4, 0.4, 1], i);
    const { bytes } = render(grey, (s) => (s.optics.chromaticAberration = 100), { autoCa: { red: 0.004, blue: 0.004 } });
    for (const [x, y] of [[0, 0], [999, 0], [0, 599], [999, 599], [0, 300], [500, 0]]) {
      const [r, g, b] = pixel(bytes, 1000, x, y);
      expect(Math.abs(r - g)).toBeLessThanOrEqual(1);
      expect(Math.abs(b - g)).toBeLessThanOrEqual(1);
    }
  });

  it("darkens corners but not the centre with a negative vignette", () => {
    const grey = srgb8ToWorking(new Uint8ClampedArray(40 * 40 * 4).fill(160), 40, 40);
    const { bytes } = render(grey, (s) => (s.effects.vignette.amount = -100));
    expect(pixel(bytes, 40, 0, 0)[0]).toBeLessThan(60);
    expect(pixel(bytes, 40, 20, 20)[0]).toBeGreaterThan(150);
  });

  it("sharpens edges (increases local contrast at a step)", () => {
    const step = srgb8ToWorking(
      Uint8ClampedArray.from({ length: 32 * 8 * 4 }, (_, i) => (i % 4 === 3 ? 255 : Math.floor(i / 4) % 32 < 16 ? 60 : 190)),
      32,
      8,
    );
    const { bytes: base } = render(step);
    const { bytes: sharp } = render(step, (s) => (s.detail.sharpening.amount = 150));
    expect(pixel(sharp, 32, 15, 4)[0]).toBeLessThan(pixel(base, 32, 15, 4)[0]);
    expect(pixel(sharp, 32, 16, 4)[0]).toBeGreaterThan(pixel(base, 32, 16, 4)[0]);
  });

  it("reduces noise with Luminance noise reduction", () => {
    const n = 32;
    const noisy = new Uint8ClampedArray(n * n * 4);
    for (let i = 0; i < n * n; i++) {
      const v = 128 + ((i * 7919) % 41) - 20;
      noisy.set([v, v, v, 255], i * 4);
    }
    const src = srgb8ToWorking(noisy, n, n);
    const variance = (bytes: Uint8ClampedArray) => {
      let s = 0;
      let s2 = 0;
      for (let i = 0; i < n * n; i++) {
        s += bytes[i * 4];
        s2 += bytes[i * 4] ** 2;
      }
      return s2 / (n * n) - (s / (n * n)) ** 2;
    };
    const { bytes: base } = render(src);
    const { bytes: smooth } = render(src, (s) => (s.detail.noiseReduction.luminance = 100));
    expect(variance(smooth)).toBeLessThan(variance(base) * 0.5);
  });

  it("adds deterministic, roughly zero-mean grain", () => {
    expect(grainNoise(10, 20, 2, 0.5)).toBe(grainNoise(10, 20, 2, 0.5));
    let sum = 0;
    for (let i = 0; i < 4000; i++) sum += grainNoise(i % 97, Math.floor(i / 97), 1.5, 0.5);
    expect(Math.abs(sum / 4000)).toBeLessThan(0.05);
  });

  it("applies RAW defaults and a base tone curve only to RAW files", () => {
    expect(defaultSettingsFor(true).detail.sharpening.amount).toBe(40);
    expect(defaultSettingsFor(false).detail.sharpening.amount).toBe(0);
    const jpeg = buildRenderParams(defaultSettings(), ctx(img));
    const raw = buildRenderParams(defaultSettings(), ctx(img, { isRaw: true }));
    expect(sampleLut(jpeg.toneLut, 0, 0.25, MASTER_DOMAIN)).toBeCloseTo(0.25, 3);
    expect(sampleLut(raw.toneLut, 0, 0.25, MASTER_DOMAIN)).toBeLessThan(0.25);
  });

  it("brightens hazy areas less than clear ones with Dehaze and keeps output in range", () => {
    const hazy = srgb8ToWorking(
      Uint8ClampedArray.from({ length: 32 * 32 * 4 }, (_, i) => (i % 4 === 3 ? 255 : 150 + (Math.floor(i / 4) % 32))),
      32,
      32,
    );
    const { out } = render(hazy, (s) => (s.effects.dehaze = 80));
    for (const v of out.data) expect(v).toBeGreaterThanOrEqual(0);
    // Dehaze increases contrast of a hazy (low-contrast, bright) image.
    const { bytes } = render(hazy, (s) => (s.effects.dehaze = 80));
    const { bytes: base } = render(hazy);
    const spread = (b: Uint8ClampedArray) => pixel(b, 32, 31, 5)[0] - pixel(b, 32, 0, 5)[0];
    expect(spread(bytes)).toBeGreaterThan(spread(base));
  });
});

describe("image buffers", () => {
  it("creates zeroed images", () => {
    expect(createImage(2, 2).data.every((v) => v === 0)).toBe(true);
  });
});

describe("crop aspect", () => {
  it("fits the largest centred crop with the requested ratio", async () => {
    const { cropToAspect } = await import("./crop");
    const full = { left: 0, top: 0, right: 1, bottom: 1, angle: 0, aspect: "free" as const };
    const square = cropToAspect(full, "1:1", 6000, 4000);
    expect(((square.right - square.left) * 6000) / ((square.bottom - square.top) * 4000)).toBeCloseTo(1, 6);
    expect(square.top).toBe(0);
    expect(square.bottom).toBe(1);
    expect((square.left + square.right) / 2).toBeCloseTo(0.5, 9);
    const portrait = cropToAspect(full, "4:5", 6000, 4000);
    expect(((portrait.right - portrait.left) * 6000) / ((portrait.bottom - portrait.top) * 4000)).toBeCloseTo(0.8, 6);
    expect(cropToAspect(full, "original", 6000, 4000)).toMatchObject({ left: 0, right: 1, top: 0, bottom: 1 });
  });
});

describe("memory", () => {
  it("renders on the CPU without changing the source it was given", () => {
    const img = testImage();
    const before = img.data.slice();
    const { out } = render(img, (s) => {
      s.light.exposure = 0.5;
    });
    expect(out).not.toBe(img);
    expect(img.data).toEqual(before);
  });

  it("resizes to exactly the long side asked for, keeping the average", () => {
    const img = testImage(300, 200);
    const small = resizeImage(img, 256);
    expect([small.width, small.height]).toEqual([256, 171]);
    const mean = (im: FloatImage, c: number) => {
      let sum = 0;
      for (let i = c; i < im.data.length; i += 4) sum += im.data[i];
      return sum / (im.width * im.height);
    };
    for (const c of [0, 1, 2]) expect(mean(small, c)).toBeCloseTo(mean(img, c), 2);
    expect(small.data[3]).toBe(1);
    expect(resizeImage(img, 300)).toBe(img);
  });

  it("converts and resizes 16-bit data in one pass as if done in two", () => {
    const width = 90;
    const height = 60;
    const data = new Uint16Array(width * height * 3);
    for (let i = 0; i < data.length; i++) data[i] = (i * 7919) % 65536;
    const twoPasses = resizeImage(linear16ToWorking(data, width, height, "rec2020", 3), 64);
    const onePass = linear16ToWorkingResized(data, width, height, "rec2020", 3, 64);
    expect([onePass.width, onePass.height]).toEqual([twoPasses.width, twoPasses.height]);
    for (let i = 0; i < onePass.data.length; i++) expect(onePass.data[i]).toBeCloseTo(twoPasses.data[i], 5);
  });
});
