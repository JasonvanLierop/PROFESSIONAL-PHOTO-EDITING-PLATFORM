import { invoke, isTauri } from "@tauri-apps/api/core";
import type { PhotoMetadata } from "@/modules/catalog";
import { linear16ToWorking, type DevelopSettings, type FloatImage } from "@/modules/develop";
import type { ExportSettings } from "@/modules/export";

/**
 * The Rust photo engine (native/crates, called through src-tauri/src/commands.rs) when the page
 * runs inside the installable app. `nativeEngine()` is null in a browser, which keeps the
 * WebAssembly/WebGL path. Per window the engine keeps the photo it decoded last and the one
 * Develop shows (`keepForPreview`); calls are queued so that decoding a photo and reading its
 * pixels cannot interleave with another caller's photo.
 */

export interface NativePhoto {
  /** Names this decode in `render` (unique per window). */
  id: number;
  /** Size of the full-resolution develop image. */
  width: number;
  height: number;
  /** Size of the preview the engine keeps (and renders). */
  previewWidth: number;
  previewHeight: number;
  make: string;
  model: string;
  decodeMs: number;
}

export interface NativeOpenOptions {
  /** RAW file (LibRaw) rather than JPEG/PNG/TIFF. */
  raw: boolean;
  /** Long-side limit of the preview; omitted or Infinity for full resolution. */
  maxSize?: number;
  /** Keep the photo for `render` (Develop's photo); other decodes then leave it in place. */
  keepForPreview?: boolean;
}

/** RGBA8 sRGB pixels, row-major (the layout of ImageData). */
export interface RgbaFrame {
  width: number;
  height: number;
  data: Uint8ClampedArray<ArrayBuffer>;
  /** Time the engine took to render it, without the transfer. */
  renderMs: number;
}

/** A developed frame, or the settings the engine cannot do yet (it then renders nothing). */
export type NativeRender = { frame: RgbaFrame } | { unsupported: string[] };

/** What an export needs besides the photo: the page's own settings objects. */
export interface NativeExportRequest {
  develop: DevelopSettings;
  export: ExportSettings;
  /** The photo's catalogue metadata, for EXIF and XMP. */
  metadata: PhotoMetadata;
}

export interface NativeEngineInfo {
  /** GPU name and backend, or "CPU". */
  renderer: string;
  gpuProblem: string | null;
  librawVersion: string;
}

export interface NativeEngine {
  /** Decodes a photo to a linear Rec.2020 image of at most `maxSize` pixels on the long side. */
  decode(bytes: Uint8Array, options: NativeOpenOptions): Promise<{ image: FloatImage; photo: NativePhoto }>;
  /**
   * Develops a photo decoded with `keepForPreview`, from a copy box-downscaled by the whole
   * factor `downscale` (1 = the decoded size). Settings the engine cannot do yet (retouch, AI
   * masks, …) are named instead: the caller renders those itself, so no setting is dropped.
   */
  render(photo: NativePhoto, settings: DevelopSettings, downscale: number): Promise<NativeRender>;
  /**
   * Exports a photo in Rust: decoded at `options.maxSize`, developed and encoded there, so only
   * the finished file crosses the IPC. Resolves to null when the engine cannot do every setting
   * yet (watermark, AI masks, retouch, …): the caller then exports in the browser, so no setting
   * is dropped. Leaves the open photo as it is.
   */
  exportPhoto(bytes: Uint8Array, options: NativeOpenOptions, request: NativeExportRequest): Promise<Uint8Array<ArrayBuffer> | null>;
  info(): Promise<NativeEngineInfo>;
}

let queue: Promise<unknown> = Promise.resolve();

/** Runs `task` after every earlier engine call has finished. */
function exclusive<T>(task: () => Promise<T>): Promise<T> {
  const result = queue.then(task, task);
  queue = result.catch(() => undefined);
  return result;
}

/** Records the call's duration as a performance measure (visible in the web view's dev tools). */
async function measured<T>(name: string, task: () => Promise<T>): Promise<T> {
  const start = performance.now();
  const result = await task();
  performance.measure(`nativeEngine.${name}`, { start, end: performance.now() });
  return result;
}

/** How a photo travels: its kind, decode size and purpose as headers, its bytes as the raw body. */
function photoHeaders({ raw, maxSize, keepForPreview }: NativeOpenOptions): Record<string, string> {
  const headers: Record<string, string> = { "x-photo-kind": raw ? "raw" : "image" };
  if (maxSize !== undefined && Number.isFinite(maxSize)) headers["x-max-size"] = String(Math.max(1, Math.round(maxSize)));
  if (keepForPreview) headers["x-keep-for-preview"] = "1";
  return headers;
}

/** Bytes before a frame's pixels: width, height (u32) and render time in ms (f32), little-endian. */
const FRAME_HEADER_BYTES = 12;

/** Reads a frame as `render_preview` sends it (src-tauri/src/commands.rs, `encode_frame`). */
export function readFrame(buffer: ArrayBuffer): RgbaFrame {
  if (buffer.byteLength < FRAME_HEADER_BYTES) throw new Error("The native engine returned a truncated frame.");
  const header = new DataView(buffer, 0, FRAME_HEADER_BYTES);
  const width = header.getUint32(0, true);
  const height = header.getUint32(4, true);
  const data = new Uint8ClampedArray(buffer, FRAME_HEADER_BYTES);
  if (data.length !== width * height * 4) throw new Error("The native engine returned a frame of the wrong size.");
  return { width, height, data, renderMs: header.getFloat32(8, true) };
}

const engine: NativeEngine = {
  decode: (bytes, options) =>
    exclusive(() =>
      measured("decode", async () => {
        // A Uint8Array argument travels as the raw request body (no JSON, no copy into an array).
        const photo = await invoke<NativePhoto>("open_photo", bytes, { headers: photoHeaders(options) });
        // Linear Rec.2020 RGB, 16 bits: LibRaw's output format, converted as the WebAssembly path does.
        const samples = new Uint16Array(await invoke<ArrayBuffer>("preview_pixels"));
        if (samples.length !== photo.previewWidth * photo.previewHeight * 3) throw new Error("The native engine returned a preview of the wrong size.");
        return { image: linear16ToWorking(samples, photo.previewWidth, photo.previewHeight, "rec2020"), photo };
      }),
    ),
  render: (photo, settings, downscale) =>
    exclusive(() =>
      measured("render", async () => {
        // Pixels arrive as raw bytes, the settings it cannot do as a JSON list.
        const answer = await invoke<ArrayBuffer | string[]>("render_preview", { photo: photo.id, settings, downscale });
        if (Array.isArray(answer)) return { unsupported: answer };
        const frame = readFrame(answer);
        // The engine's share of the call; the rest is the transfer.
        performance.measure("nativeEngine.render.engine", { end: performance.now(), duration: frame.renderMs });
        return { frame };
      }),
    ),
  exportPhoto: (bytes, options, request) =>
    exclusive(async () => {
      // The engine checks the settings first, before the photo is sent and decoded.
      const unsupported = await invoke<string[]>("prepare_export", { ...request });
      if (unsupported.length > 0) {
        console.info(`Exporting in the browser: the native engine cannot do ${unsupported.join(", ")} yet.`);
        return null;
      }
      return measured("export", async () => new Uint8Array(await invoke<ArrayBuffer>("export_photo", bytes, { headers: photoHeaders(options) })));
    }),
  info: () => exclusive(() => invoke<NativeEngineInfo>("engine_info")),
};

/**
 * The native engine inside the installable app, null in a browser. Also null on Android: Tauri
 * cannot send raw request bodies there yet, and photos as JSON number arrays would be too slow.
 */
export function nativeEngine(): NativeEngine | null {
  return isTauri() && !/android/i.test(navigator.userAgent) ? engine : null;
}
