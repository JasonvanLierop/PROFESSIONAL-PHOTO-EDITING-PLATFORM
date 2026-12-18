import { applyNamingTemplate } from "@/lib/naming";
import { nativeEngine } from "@/lib/nativeEngine";
import type { Photo } from "@/modules/catalog/types";
import type { DevelopSettings } from "@/modules/develop/settings";
import { withJpegMetadata, withWebpMetadata, encodePng, encodeTiff, type EmbeddedMetadata } from "./containers";
import { iccProfile } from "./icc";
import { exifIfd, xmpPacket } from "./metadata";
import { toOutputSamples } from "./output";
import { exportSourceSize, renderForExport } from "./render";
import { EXPORT_FORMATS, effectiveBitDepth, type ExportSettings } from "./settings";
import { renderWatermark } from "./watermark";

/** Written into EXIF Software. */
export const EXPORT_SOFTWARE = "Photo Editing Platform";

export interface ExportedFile {
  name: string;
  blob: Blob;
  width?: number;
  height?: number;
  /** "native": rendered and encoded by the installable app's Rust engine. */
  renderer?: "webgl" | "cpu" | "native";
}

/** File name (with extension) for a photo under an export naming template. */
export function exportFileName(photo: Photo, s: ExportSettings, sequence: number): string {
  const base = applyNamingTemplate(s.fileName, {
    fileName: photo.fileName,
    sequence,
    captureDate: photo.metadata.captureDate,
    camera: photo.metadata.model,
    folder: photo.folder,
    title: photo.metadata.title,
  });
  const dot = photo.fileName.lastIndexOf(".");
  const extension = s.format === "original" ? (dot > 0 ? photo.fileName.slice(dot + 1).toLowerCase() : "") : EXPORT_FORMATS[s.format].extension;
  return extension ? `${base}.${extension}` : base;
}

/** Interleaved RGB or RGBA (8-bit) → RGBA for a canvas. */
function toRgba(samples: Uint8Array, pixels: number): Uint8ClampedArray<ArrayBuffer> {
  const channels = samples.length / pixels;
  const out = new Uint8ClampedArray(pixels * 4);
  for (let i = 0; i < pixels; i++) {
    out[i * 4] = samples[i * channels];
    out[i * 4 + 1] = samples[i * channels + 1];
    out[i * 4 + 2] = samples[i * channels + 2];
    out[i * 4 + 3] = channels === 4 ? samples[i * 4 + 3] : 255;
  }
  return out;
}

/**
 * Encodes JPEG or WebP with the browser's encoder. The canvas is sRGB-tagged but values pass
 * through unchanged (ImageData is straight alpha, like the samples).
 */
async function encodeWithCanvas(samples: Uint8Array, width: number, height: number, type: string, quality: number): Promise<Uint8Array> {
  const canvas = new OffscreenCanvas(width, height);
  const ctx = canvas.getContext("2d");
  if (!ctx) throw new Error("Canvas 2D is not available.");
  ctx.putImageData(new ImageData(toRgba(samples, width * height), width, height), 0, 0);
  const blob = await canvas.convertToBlob({ type, quality });
  // Browsers fall back to PNG for types they cannot encode (e.g. WebP in older Safari).
  if (blob.type !== type) throw new Error(`This browser cannot encode ${EXPORT_FORMATS[type === "image/webp" ? "webp" : "jpeg"].label} files.`);
  return new Uint8Array(await blob.arrayBuffer());
}

/**
 * The file made by the installable app's Rust engine, which decodes RAW photos there too (see
 * decodeForDevelop), or null to export in the browser: outside the app, for other photos, or
 * when the engine cannot do every setting yet.
 */
async function exportNatively(photo: Photo, original: Blob, develop: DevelopSettings, s: ExportSettings): Promise<Uint8Array<ArrayBuffer> | null> {
  const native = nativeEngine();
  if (!native || photo.kind !== "raw") return null;
  const bytes = new Uint8Array(await original.arrayBuffer());
  const maxSize = exportSourceSize(photo, develop, s.resize);
  return native.exportPhoto(bytes, { raw: true, maxSize }, { develop, export: s, metadata: photo.metadata });
}

/** Renders and encodes one photo. */
export async function exportPhoto(
  photo: Photo,
  original: Blob,
  develop: DevelopSettings,
  s: ExportSettings,
  sequence: number,
  options: { allowGpu?: boolean; signal?: AbortSignal } = {},
): Promise<ExportedFile> {
  const name = exportFileName(photo, s, sequence);
  if (s.format === "original") return { name, blob: original };
  const format = EXPORT_FORMATS[s.format];

  const native = await exportNatively(photo, original, develop, s);
  options.signal?.throwIfAborted();
  if (native) return { name, blob: new Blob([native], { type: format.mimeType }), renderer: "native" };

  const { image, transparent, renderer } = await renderForExport(photo, original, develop, s.resize, options);
  const { width, height } = image;
  const samples = toOutputSamples(image, {
    space: s.colorSpace,
    bitDepth: effectiveBitDepth(s),
    sharpening: s.sharpening,
    watermark: renderWatermark(width, height, s.watermark),
    // JPEG has no transparency: a removed background becomes white there.
    alpha: transparent && EXPORT_FORMATS[s.format].alpha,
  });
  options.signal?.throwIfAborted();

  // The ICC profile is always embedded: without it the colours are undefined.
  const meta: EmbeddedMetadata = {
    icc: iccProfile(s.colorSpace),
    exif: exifIfd({ metadata: photo.metadata, width, height, software: EXPORT_SOFTWARE, isSrgb: s.colorSpace === "srgb" }, s.metadata),
    xmp: xmpPacket(photo.metadata, s.metadata),
  };
  let bytes: Uint8Array;
  switch (s.format) {
    case "jpeg":
      bytes = withJpegMetadata(await encodeWithCanvas(samples as Uint8Array, width, height, format.mimeType, s.quality / 100), meta);
      break;
    case "webp":
      bytes = withWebpMetadata(await encodeWithCanvas(samples as Uint8Array, width, height, format.mimeType, s.quality / 100), width, height, meta);
      break;
    case "png":
      bytes = encodePng(samples, width, height, meta);
      break;
    case "tiff":
      bytes = encodeTiff(samples, width, height, meta);
      break;
  }
  return { name, blob: new Blob([bytes as Uint8Array<ArrayBuffer>], { type: format.mimeType }), width, height, renderer };
}
