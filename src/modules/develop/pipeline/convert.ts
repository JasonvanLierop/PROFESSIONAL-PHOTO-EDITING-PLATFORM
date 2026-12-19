import { applyMat3, conversionMatrix, decode, encode, SRGB_TO_WORKING, type ColorSpaceId, type Vec3 } from "../color";
import { createImage, type FloatImage } from "./image";

/**
 * Conversions between 8/16-bit RGBA buffers and the pipeline's linear working space.
 */

/** sRGB-encoded 8-bit RGBA (e.g. canvas ImageData) → linear working-space float image. */
export function srgb8ToWorking(rgba: Uint8ClampedArray | Uint8Array, width: number, height: number): FloatImage {
  const img = createImage(width, height);
  const table = new Float32Array(256);
  for (let i = 0; i < 256; i++) table[i] = decode(i / 255);
  for (let i = 0; i < width * height; i++) {
    const lin: Vec3 = [table[rgba[i * 4]], table[rgba[i * 4 + 1]], table[rgba[i * 4 + 2]]];
    const w = applyMat3(SRGB_TO_WORKING, lin);
    img.data[i * 4] = w[0];
    img.data[i * 4 + 1] = w[1];
    img.data[i * 4 + 2] = w[2];
    img.data[i * 4 + 3] = 1;
  }
  return img;
}

/**
 * Linear 16-bit RGB in a given colour space (e.g. LibRaw output) → linear working-space float image.
 * `channels` is 3 for RGB or 4 for RGBA input.
 */
export function linear16ToWorking(
  data: Uint16Array,
  width: number,
  height: number,
  space: ColorSpaceId,
  channels = 3,
): FloatImage {
  const img = createImage(width, height);
  const m = conversionMatrix(space, "rec2020");
  for (let i = 0; i < width * height; i++) {
    const lin: Vec3 = [data[i * channels] / 65535, data[i * channels + 1] / 65535, data[i * channels + 2] / 65535];
    const w = applyMat3(m, lin);
    img.data[i * 4] = w[0];
    img.data[i * 4 + 1] = w[1];
    img.data[i * 4 + 2] = w[2];
    img.data[i * 4 + 3] = 1;
  }
  return img;
}

/** Side (pixels) of the checkerboard squares shown behind a removed background. */
export function checkerCell(width: number, height: number): number {
  return Math.max(4, Math.round(Math.max(width, height) / 40));
}

/** Linear grey of the checkerboard at pixel (x, y): white and light grey (0.8 encoded) squares. */
export function checkerGrey(x: number, y: number, cell: number): number {
  return decode((Math.floor(x / cell) + Math.floor(y / cell)) % 2 === 0 ? 1 : 0.8);
}

/**
 * Encoded working-space float image (renderer output) → 8-bit RGBA in an output space, for
 * display: transparent parts are drawn over a checkerboard (as gl/shaders.ts DISPLAY_SHADER).
 */
export function encodedWorkingTo8(img: FloatImage, space: ColorSpaceId = "srgb"): Uint8ClampedArray {
  const m = conversionMatrix("rec2020", space);
  const out = new Uint8ClampedArray(img.width * img.height * 4);
  const cell = checkerCell(img.width, img.height);
  for (let i = 0; i < img.width * img.height; i++) {
    const l: Vec3 = [decode(img.data[i * 4]), decode(img.data[i * 4 + 1]), decode(img.data[i * 4 + 2])];
    const o = applyMat3(m, l);
    const alpha = img.data[i * 4 + 3];
    if (alpha < 1) {
      const a = Math.min(1, Math.max(0, alpha));
      const grey = checkerGrey(i % img.width, Math.floor(i / img.width), cell);
      for (let c = 0; c < 3; c++) o[c] = Math.min(1, Math.max(0, o[c])) * a + grey * (1 - a);
    }
    out[i * 4] = Math.round(Math.min(1, Math.max(0, encode(o[0]))) * 255);
    out[i * 4 + 1] = Math.round(Math.min(1, Math.max(0, encode(o[1]))) * 255);
    out[i * 4 + 2] = Math.round(Math.min(1, Math.max(0, encode(o[2]))) * 255);
    out[i * 4 + 3] = 255;
  }
  return out;
}

/**
 * For each output position along one axis, the input positions it covers and their weights
 * (area-averaging a fractional `scale` ≥ 1): flattened as (index, weight) pairs, with `start`
 * giving each output's first pair.
 */
function coverage(inSize: number, outSize: number): { start: Int32Array; index: Int32Array; weight: Float32Array } {
  const scale = inSize / outSize;
  const start = new Int32Array(outSize + 1);
  const index: number[] = [];
  const weight: number[] = [];
  for (let o = 0; o < outSize; o++) {
    start[o] = index.length;
    const a = o * scale;
    const b = Math.min(inSize, (o + 1) * scale);
    for (let i = Math.floor(a); i < Math.ceil(b); i++) {
      const w = Math.min(b, i + 1) - Math.max(a, i);
      if (w > 1e-6) {
        index.push(i);
        weight.push(w / scale);
      }
    }
  }
  start[outSize] = index.length;
  return { start, index: Int32Array.from(index), weight: Float32Array.from(weight) };
}

/** Fills `row` (width × 3 floats, RGB) with input row `y`. */
type RowReader = (y: number, row: Float32Array) => void;

/** Output size whose long side is `maxSize` (the input's own size when it is not larger). */
function fittedSize(width: number, height: number, maxSize: number): [number, number] {
  const long = Math.max(width, height);
  if (long <= maxSize) return [width, height];
  return [Math.max(1, Math.round((width * maxSize) / long)), Math.max(1, Math.round((height * maxSize) / long))];
}

/**
 * Area-average resampling of an image read row by row into a `w` × `h` float image. Besides the
 * output it holds one input row and one resampled row, so no intermediate image of the input's
 * size is made.
 */
function resampleRows(width: number, height: number, w: number, h: number, read: RowReader): FloatImage {
  const out = createImage(w, h);
  const cols = coverage(width, w);
  const rows = coverage(height, h);
  const input = new Float32Array(width * 3);
  const row = new Float32Array(w * 3);
  // An input row on the border of two output rows is read for each of them; that costs a little
  // time and keeps the buffers at one row.
  for (let oy = 0; oy < h; oy++) {
    const o = oy * w * 4;
    for (let r = rows.start[oy]; r < rows.start[oy + 1]; r++) {
      read(rows.index[r], input);
      const wy = rows.weight[r];
      for (let ox = 0; ox < w; ox++) {
        let s0 = 0;
        let s1 = 0;
        let s2 = 0;
        for (let c = cols.start[ox]; c < cols.start[ox + 1]; c++) {
          const i = cols.index[c] * 3;
          const wx = cols.weight[c];
          s0 += input[i] * wx;
          s1 += input[i + 1] * wx;
          s2 += input[i + 2] * wx;
        }
        row[ox * 3] = s0;
        row[ox * 3 + 1] = s1;
        row[ox * 3 + 2] = s2;
      }
      for (let ox = 0; ox < w; ox++) {
        out.data[o + ox * 4] += row[ox * 3] * wy;
        out.data[o + ox * 4 + 1] += row[ox * 3 + 1] * wy;
        out.data[o + ox * 4 + 2] += row[ox * 3 + 2] * wy;
      }
    }
    for (let ox = 0; ox < w; ox++) out.data[o + ox * 4 + 3] = 1;
  }
  return out;
}

/**
 * Area-average downscale so the long side is exactly `maxSize` when the image is larger (the
 * factor need not be a whole number, unlike downscaleImage).
 */
export function resizeImage(img: FloatImage, maxSize: number): FloatImage {
  const [w, h] = fittedSize(img.width, img.height, maxSize);
  if (w === img.width && h === img.height) return img;
  return resampleRows(img.width, img.height, w, h, (y, row) => {
    const base = y * img.width * 4;
    for (let x = 0; x < img.width; x++) {
      row[x * 3] = img.data[base + x * 4];
      row[x * 3 + 1] = img.data[base + x * 4 + 1];
      row[x * 3 + 2] = img.data[base + x * 4 + 2];
    }
  });
}

/**
 * linear16ToWorking followed by resizeImage, in one pass: the full-size float image (16 bytes
 * per pixel, ~1 GB for a 61 MP photo) is never made.
 */
export function linear16ToWorkingResized(
  data: Uint16Array,
  width: number,
  height: number,
  space: ColorSpaceId,
  channels: number,
  maxSize: number,
): FloatImage {
  const [w, h] = fittedSize(width, height, maxSize);
  if (w === width && h === height) return linear16ToWorking(data, width, height, space, channels);
  const m = conversionMatrix(space, "rec2020");
  return resampleRows(width, height, w, h, (y, row) => {
    const base = y * width * channels;
    for (let x = 0; x < width; x++) {
      const i = base + x * channels;
      const v = applyMat3(m, [data[i] / 65535, data[i + 1] / 65535, data[i + 2] / 65535]);
      row[x * 3] = v[0];
      row[x * 3 + 1] = v[1];
      row[x * 3 + 2] = v[2];
    }
  });
}

/** Box-downscales a float image so its long side is at most `maxSize` (used for proxies/previews). */
export function downscaleImage(img: FloatImage, maxSize: number): FloatImage {
  const factor = Math.max(1, Math.ceil(Math.max(img.width, img.height) / maxSize));
  if (factor === 1) return img;
  const w = Math.ceil(img.width / factor);
  const h = Math.ceil(img.height / factor);
  const out = createImage(w, h);
  for (let by = 0; by < h; by++) {
    for (let bx = 0; bx < w; bx++) {
      const sum = [0, 0, 0];
      let n = 0;
      for (let y = by * factor; y < Math.min((by + 1) * factor, img.height); y++) {
        for (let x = bx * factor; x < Math.min((bx + 1) * factor, img.width); x++) {
          const i = (y * img.width + x) * 4;
          sum[0] += img.data[i];
          sum[1] += img.data[i + 1];
          sum[2] += img.data[i + 2];
          n++;
        }
      }
      const o = (by * w + bx) * 4;
      out.data[o] = sum[0] / n;
      out.data[o + 1] = sum[1] / n;
      out.data[o + 2] = sum[2] / n;
      out.data[o + 3] = 1;
    }
  }
  return out;
}
