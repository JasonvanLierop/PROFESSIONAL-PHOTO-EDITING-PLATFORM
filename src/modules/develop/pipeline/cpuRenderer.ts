import { decode, encode, luma, type Mat3, type Vec3 } from "../color";
import { blurredLuma, gaussianBlurPlane } from "./filters";
import { lensVignetteGain, mapOutputToSource } from "./geometry";
import { createImage, createPlane, sampleDownsampled, type FloatImage, type Plane } from "./image";
import type { RenderParams } from "./params";
import { combineWeight, componentWeight, localAdjust, maskWeight } from "./maskOps";
import { backgroundPass } from "./background";
import { creativeActive, creativeStage, lightBuffers } from "./creative";
import { applyRetouch } from "./retouchOps";
import { colorStage, finalStage, linearStage, toneStage } from "./pixelOps";

/**
 * CPU reference renderer. It is the specification of the pipeline (the WebGL renderer must match
 * it) and the fallback used for export when WebGL2 is unavailable.
 *
 * Input: linear working-space RGBA. Output: encoded working-space RGBA in 0..1 (apply
 * `outputTransform` to convert to sRGB / Display P3 / Adobe RGB). Alpha is 1 except where the
 * background is removed (straight, not premultiplied, alpha).
 */

/** True when a continuous pixel position lies outside the image (beyond half a pixel). */
function outside(img: FloatImage, px: number, py: number): boolean {
  return px < -0.5 || py < -0.5 || px > img.width + 0.5 || py > img.height + 0.5;
}

/** Edge-clamped bilinear sample of one channel at continuous pixel coordinates. */
function sampleChannel(img: FloatImage, px: number, py: number, c: number): number {
  const { width, height, data } = img;
  const x = Math.min(Math.max(px - 0.5, 0), width - 1);
  const y = Math.min(Math.max(py - 0.5, 0), height - 1);
  const x0 = Math.floor(x);
  const y0 = Math.floor(y);
  const x1 = Math.min(x0 + 1, width - 1);
  const y1 = Math.min(y0 + 1, height - 1);
  const fx = x - x0;
  const fy = y - y0;
  const a = data[(y0 * width + x0) * 4 + c];
  const b = data[(y0 * width + x1) * 4 + c];
  const d = data[(y1 * width + x0) * 4 + c];
  const e = data[(y1 * width + x1) * 4 + c];
  return (a + (b - a) * fx) * (1 - fy) + (d + (e - d) * fx) * fy;
}

/** Pass 1: geometry/optics resampling + linear stage (WB, exposure, calibration) → encoded. */
export function geometryAndLinearPass(src: FloatImage, p: RenderParams): FloatImage {
  const out = createImage(p.outWidth, p.outHeight);
  for (let y = 0; y < p.outHeight; y++) {
    for (let x = 0; x < p.outWidth; x++) {
      const s = mapOutputToSource(p, src.width, src.height, x, y);
      const gain = lensVignetteGain(p, s.r2);
      // Green decides whether the pixel shows the photo (black where a rotation or perspective
      // leaves no photo). Red and blue, shifted by the CA correction, are clamped to the edge
      // instead, so the photo's own border gets no coloured line.
      const rgb: Vec3 = outside(src, s.gx, s.gy)
        ? [0, 0, 0]
        : [sampleChannel(src, s.rx, s.ry, 0) * gain, sampleChannel(src, s.gx, s.gy, 1) * gain, sampleChannel(src, s.bx, s.by, 2) * gain];
      const e = linearStage(rgb, p);
      const i = (y * p.outWidth + x) * 4;
      out.data[i] = e[0];
      out.data[i + 1] = e[1];
      out.data[i + 2] = e[2];
      out.data[i + 3] = 1;
    }
  }
  return out;
}

/** Pass 2: edge-aware noise reduction in encoded space (bilateral on luma, chroma averaging). */
export function noiseReductionPass(img: FloatImage, p: RenderParams): FloatImage {
  if (p.nrLuma <= 0 && p.nrColor <= 0) return img;
  const { width: w, height: h, data } = img;
  const out = createImage(w, h);
  const r = p.nrRadius;
  const spatial = 2 * (r * 0.6 + 0.5) ** 2;
  // Colour smoothness widens the spatial reach of the chroma filter (removes blotchy colour noise).
  const colorSpatial = 2 * (r * p.nrColorSpread + 0.5) ** 2;
  const lumaMix = Math.min(1, p.nrLuma * 1.5);
  const colorMix = Math.min(1, p.nrColor * 1.5);
  for (let y = 0; y < h; y++) {
    for (let x = 0; x < w; x++) {
      const i = (y * w + x) * 4;
      const yc = luma(data[i], data[i + 1], data[i + 2]);
      let sy = 0;
      let wy = 0;
      let sr = 0;
      let sg = 0;
      let sb = 0;
      let wc = 0;
      for (let dy = -r; dy <= r; dy++) {
        const yy = Math.min(h - 1, Math.max(0, y + dy));
        for (let dx = -r; dx <= r; dx++) {
          const xx = Math.min(w - 1, Math.max(0, x + dx));
          const j = (yy * w + xx) * 4;
          const yn = luma(data[j], data[j + 1], data[j + 2]);
          const d2 = dx * dx + dy * dy;
          const ws = Math.exp(-d2 / spatial);
          const diff = yn - yc;
          const wl = ws * Math.exp(-(diff * diff) / (2 * p.nrLumaSigma * p.nrLumaSigma));
          const wcol = Math.exp(-d2 / colorSpatial) * Math.exp(-(diff * diff) / (2 * p.nrColorSigma * p.nrColorSigma));
          sy += yn * wl;
          wy += wl;
          sr += (data[j] - yn) * wcol;
          sg += (data[j + 1] - yn) * wcol;
          sb += (data[j + 2] - yn) * wcol;
          wc += wcol;
        }
      }
      const yOut = yc + (sy / wy - yc) * lumaMix;
      const cr = data[i] - yc;
      const cg = data[i + 1] - yc;
      const cb = data[i + 2] - yc;
      out.data[i] = yOut + cr + (sr / wc - cr) * colorMix;
      out.data[i + 1] = yOut + cg + (sg / wc - cg) * colorMix;
      out.data[i + 2] = yOut + cb + (sb / wc - cb) * colorMix;
      out.data[i + 3] = 1;
    }
  }
  return out;
}

/** Target long side of the dark-channel plane used by Dehaze. */
export const DARK_CHANNEL_SIZE = 96;

export function darkChannelFactor(width: number, height: number): number {
  return Math.max(1, Math.ceil(Math.max(width, height) / DARK_CHANNEL_SIZE));
}

/** Dehaze dark channel: per-block minimum of min(rgb)/A in linear light, then blurred. */
export function darkChannel(img: FloatImage, atmosphere: Vec3): { plane: Plane; factor: number } {
  const factor = darkChannelFactor(img.width, img.height);
  const w = Math.ceil(img.width / factor);
  const h = Math.ceil(img.height / factor);
  const plane = createPlane(w, h);
  for (let by = 0; by < h; by++) {
    for (let bx = 0; bx < w; bx++) {
      let m = Infinity;
      const x1 = Math.min((bx + 1) * factor, img.width);
      const y1 = Math.min((by + 1) * factor, img.height);
      for (let y = by * factor; y < y1; y++) {
        for (let x = bx * factor; x < x1; x++) {
          const i = (y * img.width + x) * 4;
          const v = Math.min(
            decode(img.data[i]) / atmosphere[0],
            decode(img.data[i + 1]) / atmosphere[1],
            decode(img.data[i + 2]) / atmosphere[2],
          );
          if (v < m) m = v;
        }
      }
      plane.data[by * w + bx] = Math.min(1, Math.max(0, m));
    }
  }
  return { plane: gaussianBlurPlane(plane, 1.5), factor };
}

/**
 * Atmospheric light for Dehaze: mean linear colour of the brightest 0.5 % of a small proxy
 * image (after white balance/exposure). Kept away from zero so divisions stay finite.
 */
export function estimateAtmosphere(proxy: FloatImage, linearMatrix: Mat3): Vec3 {
  const n = proxy.width * proxy.height;
  const values: Array<{ v: number; rgb: Vec3 }> = [];
  for (let i = 0; i < n; i++) {
    const r0 = proxy.data[i * 4];
    const g0 = proxy.data[i * 4 + 1];
    const b0 = proxy.data[i * 4 + 2];
    const m = linearMatrix;
    const rgb: Vec3 = [
      m[0] * r0 + m[1] * g0 + m[2] * b0,
      m[3] * r0 + m[4] * g0 + m[5] * b0,
      m[6] * r0 + m[7] * g0 + m[8] * b0,
    ];
    values.push({ v: Math.min(rgb[0], rgb[1], rgb[2]), rgb });
  }
  values.sort((a, b) => b.v - a.v);
  const count = Math.max(1, Math.round(n * 0.005));
  const a: Vec3 = [0, 0, 0];
  for (let i = 0; i < count; i++) {
    a[0] += values[i].rgb[0] / count;
    a[1] += values[i].rgb[1] / count;
    a[2] += values[i].rgb[2] / count;
  }
  return [Math.max(0.05, Math.min(1, a[0])), Math.max(0.05, Math.min(1, a[1])), Math.max(0.05, Math.min(1, a[2]))];
}

/**
 * Applies `fn` to every pixel. With `inPlace` the result overwrites `img` (fn only reads its own
 * pixel, so that is safe) instead of filling a new image of the same size.
 */
function mapPixels(img: FloatImage, fn: (rgb: Vec3, x: number, y: number) => Vec3, inPlace = false): FloatImage {
  const out = inPlace ? img : createImage(img.width, img.height);
  for (let y = 0; y < img.height; y++) {
    for (let x = 0; x < img.width; x++) {
      const i = (y * img.width + x) * 4;
      const r = fn([img.data[i], img.data[i + 1], img.data[i + 2]], x, y);
      out.data[i] = r[0];
      out.data[i + 1] = r[1];
      out.data[i + 2] = r[2];
      out.data[i + 3] = 1;
    }
  }
  return out;
}

/** Central-difference gradient magnitude of a plane at full-resolution pixel (x, y). */
export function edgeStrength(plane: Plane, factor: number, x: number, y: number): number {
  const gx = sampleDownsampled(plane, factor, x + 1, y) - sampleDownsampled(plane, factor, x - 1, y);
  const gy = sampleDownsampled(plane, factor, x, y + 1) - sampleDownsampled(plane, factor, x, y - 1);
  return Math.hypot(gx, gy);
}

/**
 * Masks pass: evaluates every mask on the colour-stage image and applies its local adjustment,
 * mask after mask. Mask positions are in image space, so each output pixel is mapped back to
 * the source first (the same mapping as the geometry pass, green channel).
 */
export function masksPass(img: FloatImage, p: RenderParams, srcWidth: number, srcHeight: number): FloatImage {
  const blur = p.masks.some((m) => m.adjust.clarity !== 0) ? blurredLuma(img, p.claritySigma) : null;
  const [ax, ay] = p.maskAspect;
  return mapPixels(img, (rgb, x, y) => {
    const s = mapOutputToSource(p, srcWidth, srcHeight, x, y);
    const u = s.gx / srcWidth;
    const v = s.gy / srcHeight;
    const blurred = blur ? sampleDownsampled(blur.plane, blur.factor, x, y) : 0;
    let out = rgb;
    for (const mask of p.masks) {
      let combined = 0;
      for (const c of mask.components) combined = combineWeight(combined, componentWeight(c, u * ax, v * ay, u, v, rgb), c.mode);
      out = localAdjust(out, maskWeight(mask, combined), mask.adjust, blurred, mask.overlay);
    }
    return out;
  });
}

export interface CpuRenderInput {
  source: FloatImage;
  params: RenderParams;
  /** Small linear proxy of the source for image statistics (Dehaze atmosphere). */
  proxy?: FloatImage;
}

/** Renders the full pipeline on the CPU. */
export function renderCpu({ source: original, params: p, proxy }: CpuRenderInput): FloatImage {
  // The four per-pixel stages below write into the image they read once nothing else needs it,
  // so they share one buffer instead of allocating four (16 bytes per pixel, 384 MB each at
  // 24 MP). Never into the caller's own source: the earlier passes hand it through unchanged
  // when they have nothing to do.
  const owned = (img: FloatImage) => img !== original;
  const source = applyRetouch(original, p.retouch);
  const base = geometryAndLinearPass(source, p);
  const denoised = noiseReductionPass(base, p);

  const atmosphere: Vec3 = p.dehaze !== 0 ? estimateAtmosphere(proxy ?? source, p.linearMatrix) : [1, 1, 1];
  const dark = p.dehaze > 0 ? darkChannel(denoised, atmosphere) : null;
  const toned = mapPixels(denoised, (rgb, x, y) =>
    toneStage(rgb, dark ? sampleDownsampled(dark.plane, dark.factor, x, y) : 0, atmosphere, p),
    owned(denoised),
  );

  const clarity = p.clarity !== 0 ? blurredLuma(toned, p.claritySigma) : null;
  const texture = p.texture !== 0 ? blurredLuma(toned, p.textureSigma) : null;
  const colored = mapPixels(toned, (rgb, x, y) =>
    colorStage(
      rgb,
      clarity ? sampleDownsampled(clarity.plane, clarity.factor, x, y) : 0,
      texture ? sampleDownsampled(texture.plane, texture.factor, x, y) : 0,
      p,
    ),
    true,
  );

  const masked = p.masks.length > 0 ? masksPass(colored, p, source.width, source.height) : colored;
  const buffers = creativeActive(p) ? lightBuffers(masked, p) : null;
  const local = buffers ? mapPixels(masked, (rgb, x, y) => creativeStage(rgb, x, y, buffers, p), true) : masked;

  const sharp = p.sharpenAmount > 0 ? blurredLuma(local, p.sharpenSigma) : null;
  const final = mapPixels(local, (rgb, x, y) =>
    finalStage(
      rgb,
      sharp ? sampleDownsampled(sharp.plane, sharp.factor, x, y) : 0,
      sharp && p.sharpenMasking > 0 ? edgeStrength(sharp.plane, sharp.factor, x, y) : 0,
      x,
      y,
      p,
    ),
    true,
  );
  return p.bgMode !== 0 ? backgroundPass(final, p, source.width, source.height) : final;
}

/** Converts encoded working-space values to an output space (matrix from color.ts). */
export function outputTransform(img: FloatImage, toOutput: Mat3): FloatImage {
  return mapPixels(img, (rgb) => {
    const l: Vec3 = [decode(rgb[0]), decode(rgb[1]), decode(rgb[2])];
    const m = toOutput;
    return [
      Math.min(1, Math.max(0, encode(m[0] * l[0] + m[1] * l[1] + m[2] * l[2]))),
      Math.min(1, Math.max(0, encode(m[3] * l[0] + m[4] * l[1] + m[5] * l[2]))),
      Math.min(1, Math.max(0, encode(m[6] * l[0] + m[7] * l[1] + m[8] * l[2]))),
    ];
  });
}

