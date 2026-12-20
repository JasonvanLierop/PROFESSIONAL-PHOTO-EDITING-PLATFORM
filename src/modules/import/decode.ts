import * as UTIF from "utif";
import { nativeEngine, type NativePhoto } from "@/lib/nativeEngine";
import type { FileKind, Photo } from "@/modules/catalog/types";
import { downscaleImage, resizeImage, srgb8ToWorking } from "@/modules/develop/pipeline/convert";
import type { FloatImage } from "@/modules/develop/pipeline/image";
import { isFloatTiff, readHdrTiff } from "@/modules/hdr/hdrTiff";
import { decodeRaw, readRawPreview } from "@/modules/raw/rawDecoder";

/**
 * Browser-side decoding of originals into the develop pipeline's linear working space,
 * and generation of JPEG previews for the library.
 */

export const THUMBNAIL_SIZE = 360;
export const PREVIEW_SIZE = 1600;
/**
 * Long-side size of the image decoded for on-screen editing. Image statistics for the Auto
 * functions are measured on this decode; export repeats it to match what Develop shows.
 */
export const DEVELOP_PREVIEW_SIZE = 2560;

type Canvas2D = OffscreenCanvasRenderingContext2D | CanvasRenderingContext2D;

function makeCanvas(width: number, height: number): { canvas: OffscreenCanvas | HTMLCanvasElement; ctx: Canvas2D } {
  if (typeof OffscreenCanvas !== "undefined") {
    const canvas = new OffscreenCanvas(width, height);
    const ctx = canvas.getContext("2d");
    if (!ctx) throw new Error("2D canvas is not available.");
    return { canvas, ctx };
  }
  const canvas = document.createElement("canvas");
  canvas.width = width;
  canvas.height = height;
  const ctx = canvas.getContext("2d");
  if (!ctx) throw new Error("2D canvas is not available.");
  return { canvas, ctx };
}

async function canvasToJpeg(canvas: OffscreenCanvas | HTMLCanvasElement, quality = 0.85): Promise<Blob> {
  if ("convertToBlob" in canvas) return canvas.convertToBlob({ type: "image/jpeg", quality });
  return new Promise((resolve, reject) =>
    canvas.toBlob((b) => (b ? resolve(b) : reject(new Error("JPEG encoding failed."))), "image/jpeg", quality),
  );
}

/** Decodes a TIFF (first image) to 8-bit RGBA. */
export function decodeTiffRgba(bytes: Uint8Array): { width: number; height: number; rgba: Uint8Array } {
  const buffer = bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength) as ArrayBuffer;
  const ifds = UTIF.decode(buffer);
  const ifd = ifds.find((i) => (i.t256 as number[] | undefined) && (i.t257 as number[] | undefined)) ?? ifds[0];
  if (!ifd) throw new Error("The TIFF file contains no image.");
  UTIF.decodeImage(buffer, ifd);
  return { width: ifd.width, height: ifd.height, rgba: UTIF.toRGBA8(ifd) };
}

/** Decodes JPEG/PNG/WebP (honouring EXIF orientation) or TIFF to an ImageBitmap-like source. */
async function decodeBitmap(blob: Blob, kind: FileKind): Promise<ImageBitmap> {
  if (kind === "tiff") {
    const { width, height, rgba } = decodeTiffRgba(new Uint8Array(await blob.arrayBuffer()));
    return createImageBitmap(new ImageData(new Uint8ClampedArray(rgba.buffer as ArrayBuffer, rgba.byteOffset, rgba.byteLength), width, height));
  }
  return createImageBitmap(blob, { imageOrientation: "from-image" });
}

/** Draws a bitmap into a canvas with the long side limited to `maxSize`. */
function drawScaled(bitmap: ImageBitmap, maxSize: number, rotate = 0): { canvas: OffscreenCanvas | HTMLCanvasElement; ctx: Canvas2D } {
  const swap = rotate === 90 || rotate === 270;
  const srcW = swap ? bitmap.height : bitmap.width;
  const srcH = swap ? bitmap.width : bitmap.height;
  const scale = Math.min(1, maxSize / Math.max(srcW, srcH));
  const w = Math.max(1, Math.round(srcW * scale));
  const h = Math.max(1, Math.round(srcH * scale));
  const { canvas, ctx } = makeCanvas(w, h);
  ctx.imageSmoothingQuality = "high";
  ctx.translate(w / 2, h / 2);
  ctx.rotate((rotate * Math.PI) / 180);
  const dw = swap ? h : w;
  const dh = swap ? w : h;
  ctx.drawImage(bitmap, -dw / 2, -dh / 2, dw, dh);
  return { canvas, ctx };
}

async function previewsFromBitmap(bitmap: ImageBitmap, rotate = 0): Promise<{ thumbnail: Blob; preview: Blob }> {
  const preview = await canvasToJpeg(drawScaled(bitmap, PREVIEW_SIZE, rotate).canvas, 0.85);
  const thumbnail = await canvasToJpeg(drawScaled(bitmap, THUMBNAIL_SIZE, rotate).canvas, 0.8);
  return { thumbnail, preview };
}

/** LibRaw flip code → clockwise rotation in degrees. */
export function flipToRotation(flip: number): number {
  switch (flip) {
    case 3:
      return 180;
    case 5:
      return 270;
    case 6:
      return 90;
    default:
      return 0;
  }
}

export interface ImportedImageInfo {
  width: number;
  height: number;
  thumbnail: Blob;
  preview: Blob;
  /** Extra metadata found while decoding (RAW files). */
  metadata?: Photo["metadata"];
  /** Scene-referred data merged from RAW files (see Photo.sceneLinear). */
  sceneLinear?: boolean;
}

/** Produces previews and the developed pixel size for a newly imported file. */
export async function prepareImport(blob: Blob, kind: FileKind): Promise<ImportedImageInfo> {
  const floatTiff = kind === "tiff" ? await readFloatTiff(blob) : null;
  if (floatTiff) {
    // Floating-point (HDR) TIFF: previews are developed with default settings, like RAW files.
    const { renderDefaultPreview } = await import("./rawPreview");
    const { image, sceneReferred } = floatTiff;
    const bitmap = await renderDefaultPreview(downscaleImage(image, PREVIEW_SIZE), sceneReferred);
    try {
      return { width: image.width, height: image.height, sceneLinear: sceneReferred, ...(await previewsFromBitmap(bitmap)) };
    } finally {
      bitmap.close();
    }
  }
  if (kind !== "raw") {
    const bitmap = await decodeBitmap(blob, kind);
    try {
      const previews = await previewsFromBitmap(bitmap);
      return { width: bitmap.width, height: bitmap.height, ...previews };
    } finally {
      bitmap.close();
    }
  }

  const bytes = new Uint8Array(await blob.arrayBuffer());
  const info = await readRawPreview(bytes);
  const rotation = flipToRotation(info.flip);
  if (info.thumbnail && info.thumbnail.format === "jpeg") {
    try {
      const bitmap = await createImageBitmap(new Blob([info.thumbnail.data as BlobPart], { type: "image/jpeg" }), {
        imageOrientation: "none",
      });
      try {
        // Embedded previews are stored in sensor orientation; rotate them like the RAW data.
        const previews = await previewsFromBitmap(bitmap, rotation);
        return { width: info.width, height: info.height, metadata: info.metadata, ...previews };
      } finally {
        bitmap.close();
      }
    } catch {
      // Fall through to a full decode when the embedded preview is unusable.
    }
  }
  // No usable embedded preview: develop the RAW at half size with default rendering.
  const { renderDefaultPreview } = await import("./rawPreview");
  // The last use of `bytes`: the decoder may take them without a copy.
  const decoded = await decodeRaw(bytes, { halfSize: true, transfer: true });
  const bitmap = await renderDefaultPreview(decoded.image);
  try {
    const previews = await previewsFromBitmap(bitmap);
    return { width: info.width || decoded.image.width * 2, height: info.height || decoded.image.height * 2, metadata: info.metadata, ...previews };
  } finally {
    bitmap.close();
  }
}

export interface DecodedForDevelop {
  /** Linear working-space image, possibly downscaled to `maxSize`. */
  image: FloatImage;
  /** Size of the full-resolution develop image. */
  fullWidth: number;
  fullHeight: number;
  /** The photo as the native engine keeps it for rendering (app only, with `keepForPreview`). */
  native?: NativePhoto;
}

/**
 * Decodes an original for editing or export.
 * @param maxSize long-side limit of the returned image (Infinity for full resolution).
 * @param options.keepForPreview in the app, keep a RAW photo in the native engine for rendering
 * Develop's preview there (other decodes then leave it in place).
 */
export async function decodeForDevelop(blob: Blob, kind: FileKind, maxSize = Infinity, { keepForPreview = false } = {}): Promise<DecodedForDevelop> {
  if (kind === "raw") {
    const bytes = new Uint8Array(await blob.arrayBuffer());
    // In the installable app the Rust engine decodes (same LibRaw settings, native speed).
    const native = nativeEngine();
    if (native) {
      const { image, photo } = await native.decode(bytes, { raw: true, maxSize, keepForPreview });
      return { image, fullWidth: photo.width, fullHeight: photo.height, native: keepForPreview ? photo : undefined };
    }
    // Half-size RAW decoding is ample for screen previews and roughly four times faster.
    const halfSize = maxSize <= 3000;
    // Downscaled while converting, so no full-size float copy is made, and by the exact factor:
    // a whole-number factor would shrink a 3000 px half-size decode to 1500 px, which looks soft
    // on a HiDPI screen. `bytes` is not used again, so the decoder may take it without a copy.
    const decoded = await decodeRaw(bytes, { halfSize, maxSize, transfer: true });
    const scale = halfSize ? 2 : 1;
    return { image: decoded.image, fullWidth: decoded.decodedWidth * scale, fullHeight: decoded.decodedHeight * scale };
  }
  const floatTiff = kind === "tiff" ? await readFloatTiff(blob) : null;
  if (floatTiff) return { image: resizeImage(floatTiff.image, maxSize), fullWidth: floatTiff.image.width, fullHeight: floatTiff.image.height };
  const bitmap = await decodeBitmap(blob, kind);
  try {
    const { canvas, ctx } = drawScaled(bitmap, maxSize);
    const data = ctx.getImageData(0, 0, canvas.width, canvas.height).data;
    return { image: srgb8ToWorking(data, canvas.width, canvas.height), fullWidth: bitmap.width, fullHeight: bitmap.height };
  } finally {
    bitmap.close();
  }
}

/** A floating-point (HDR) TIFF decoded to the working space, or null for any other TIFF. */
async function readFloatTiff(blob: Blob): Promise<ReturnType<typeof readHdrTiff> | null> {
  const bytes = new Uint8Array(await blob.arrayBuffer());
  return isFloatTiff(bytes) ? readHdrTiff(bytes) : null;
}
