import { localFieldsAsUtc } from "@/lib/time";
import type { PhotoMetadata } from "@/modules/catalog/types";
import { linear16ToWorkingResized } from "@/modules/develop/pipeline/convert";
import type { FloatImage } from "@/modules/develop/pipeline/image";
import { loadLibRaw, type LibRawInstance } from "./libraw";

/**
 * RAW development front-end: LibRaw (WebAssembly, in its own Web Worker) performs
 * black-level subtraction, white balance (camera as-shot), demosaicing and conversion to
 * linear Rec.2020 — this app's working space. Tone, colour and detail are then handled by
 * the develop pipeline, so the RAW data stays scene-linear (no auto-brightening, no gamma).
 */

export interface RawDecodeOptions {
  /** Decode at half resolution (2×2 binning instead of demosaicing): much faster previews. */
  halfSize?: boolean;
  /** Highlight reconstruction mode: 0 clip, 1 unclip, 2 blend (default), 3-9 rebuild. */
  highlightMode?: number;
  /** Long-side limit of the returned image; it is downscaled while converting (default: none). */
  maxSize?: number;
  /**
   * Hand `bytes` over to the decoder instead of copying them: the caller must not use them
   * afterwards (their buffer is moved to the decoder's worker). Saves a copy of the file.
   */
  transfer?: boolean;
}

export interface DecodedRaw {
  image: FloatImage;
  /** Size LibRaw decoded at (half the sensor size with halfSize), before any maxSize downscale. */
  decodedWidth: number;
  decodedHeight: number;
  metadata: PhotoMetadata;
  /** Embedded camera preview (usually JPEG), when the file has one. */
  thumbnail?: { data: Uint8Array; format: string };
}

// LibRaw output colour space index for Rec.2020 (0 raw, 1 sRGB, 2 Adobe, 3 Wide, 4 ProPhoto,
// 5 XYZ, 6 ACES, 7 DCI-P3, 8 Rec.2020).
const OUTPUT_REC2020 = 8;

/**
 * LibRaw is served as static files (copied by scripts/copy-vendor.mjs) and loaded without
 * the bundler: its Emscripten worker spawns workers of itself, which the bundler cannot chunk.
 */
const LIBRAW_URL = "/vendor/libraw/index.js";

/** Missing decoder files become a RawDecoderMissingError instead of a vague browser error. */
function createLibRaw(): Promise<LibRawInstance> {
  return loadLibRaw(LIBRAW_URL);
}

function metadataFromLibRaw(m: Record<string, unknown> | undefined): PhotoMetadata {
  if (!m) return {};
  const lens = (m.lens as { Lens?: string } | undefined)?.Lens?.trim();
  // LibRaw builds the timestamp from the EXIF fields in local time; keep the wall-clock fields.
  const timestamp = m.timestamp instanceof Date ? localFieldsAsUtc(m.timestamp) : undefined;
  const num = (v: unknown) => (typeof v === "number" && Number.isFinite(v) && v > 0 ? v : undefined);
  return Object.fromEntries(
    Object.entries({
      make: typeof m.camera_make === "string" ? m.camera_make.trim() : undefined,
      model: typeof m.camera_model === "string" ? m.camera_model.trim() : undefined,
      lens: lens || undefined,
      iso: num(m.iso_speed),
      aperture: num(m.aperture),
      shutter: num(m.shutter),
      focalLength: num(m.focal_len),
      captureDate: timestamp && timestamp > 0 ? timestamp : undefined,
      artist: typeof m.artist === "string" && m.artist.trim() ? m.artist.trim() : undefined,
    }).filter(([, v]) => v !== undefined),
  ) as PhotoMetadata;
}

/** Reads only metadata and the embedded preview (fast; used during import). */
export async function readRawPreview(bytes: Uint8Array): Promise<{ metadata: PhotoMetadata; width: number; height: number; flip: number; thumbnail?: { data: Uint8Array; format: string } }> {
  const raw = await createLibRaw();
  try {
    await raw.open(bytes.slice(), { halfSize: true });
    const meta = await raw.metadata(true);
    let thumbnail: { data: Uint8Array; format: string } | undefined;
    try {
      thumbnail = await raw.thumbnailData();
    } catch {
      thumbnail = undefined;
    }
    const flip = typeof meta?.flip === "number" ? meta.flip : 0;
    // LibRaw reports sensor-oriented size; flips 5 and 6 rotate by 90°.
    const w = Number(meta?.width ?? 0);
    const h = Number(meta?.height ?? 0);
    const rotated = flip === 5 || flip === 6;
    return { metadata: metadataFromLibRaw(meta), width: rotated ? h : w, height: rotated ? w : h, flip, thumbnail };
  } finally {
    raw.dispose();
  }
}

/** Fully develops RAW data into a linear working-space image. */
export async function decodeRaw(bytes: Uint8Array<ArrayBuffer>, options: RawDecodeOptions = {}): Promise<DecodedRaw> {
  const raw = await createLibRaw();
  try {
    await raw.open(options.transfer ? bytes : bytes.slice(), {
      halfSize: options.halfSize ?? false,
      useCameraWb: true,
      outputColor: OUTPUT_REC2020,
      outputBps: 16,
      gamm: [1, 1],
      noAutoBright: true,
      highlight: options.highlightMode ?? 2,
      userQual: 3,
    });
    const meta = await raw.metadata(true);
    const data = await raw.imageData();
    if (!data || !(data.data instanceof Uint16Array)) throw new Error("LibRaw returned no 16-bit image data.");
    const image = linear16ToWorkingResized(data.data, data.width, data.height, "rec2020", data.colors, options.maxSize ?? Infinity);
    return { image, decodedWidth: data.width, decodedHeight: data.height, metadata: metadataFromLibRaw(meta) };
  } finally {
    raw.dispose();
  }
}
