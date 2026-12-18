import { invoke, isTauri } from "@tauri-apps/api/core";
import type { PhotoMetadata } from "@/modules/catalog";
import { linear16ToWorking, type DevelopSettings, type FloatImage } from "@/modules/develop";
import type { ExportSettings } from "@/modules/export";

/**
 * The Rust photo engine (native/crates, called through src-tauri/src/commands.rs) when the page
 * runs inside the installable app. `nativeEngine()` is null in a browser, which keeps the
 * WebAssembly/WebGL path. The engine holds one open photo per window; calls are queued so that
 * opening a photo and reading its pixels cannot interleave with another caller's photo.
 */

export interface NativePhoto {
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
}

/** RGBA8 sRGB pixels, row-major (the layout of ImageData). */
export interface RgbaFrame {
  width: number;
  height: number;
  data: Uint8ClampedArray;
}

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
  /** Opens a photo for `render`. */
  open(bytes: Uint8Array, options: NativeOpenOptions): Promise<NativePhoto>;
  /** Develops the open photo's preview. Settings the engine does not render yet are ignored. */
  render(settings: DevelopSettings): Promise<RgbaFrame>;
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
let openPhoto: NativePhoto | null = null;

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

/** How a photo travels: its kind and decode size as headers, its bytes as the raw body. */
function photoHeaders({ raw, maxSize }: NativeOpenOptions): Record<string, string> {
  const headers: Record<string, string> = { "x-photo-kind": raw ? "raw" : "image" };
  if (maxSize !== undefined && Number.isFinite(maxSize)) headers["x-max-size"] = String(Math.max(1, Math.round(maxSize)));
  return headers;
}

async function openNow(bytes: Uint8Array, options: NativeOpenOptions): Promise<NativePhoto> {
  // A Uint8Array argument travels as the raw request body (no JSON, no copy into an array).
  openPhoto = null;
  openPhoto = await invoke<NativePhoto>("open_photo", bytes, { headers: photoHeaders(options) });
  return openPhoto;
}

function requireOpen(): NativePhoto {
  if (!openPhoto) throw new Error("No photo is open in the native engine.");
  return openPhoto;
}

const engine: NativeEngine = {
  decode: (bytes, options) =>
    exclusive(() =>
      measured("decode", async () => {
        const photo = await openNow(bytes, options);
        // Linear Rec.2020 RGB, 16 bits: LibRaw's output format, converted as the WebAssembly path does.
        const samples = new Uint16Array(await invoke<ArrayBuffer>("preview_pixels"));
        if (samples.length !== photo.previewWidth * photo.previewHeight * 3) throw new Error("The native engine returned a preview of the wrong size.");
        return { image: linear16ToWorking(samples, photo.previewWidth, photo.previewHeight, "rec2020"), photo };
      }),
    ),
  open: (bytes, options) => exclusive(() => measured("open", () => openNow(bytes, options))),
  render: (settings) =>
    exclusive(() =>
      measured("render", async () => {
        const { previewWidth: width, previewHeight: height } = requireOpen();
        const data = new Uint8ClampedArray(await invoke<ArrayBuffer>("render_preview", { settings }));
        if (data.length !== width * height * 4) throw new Error("The native engine returned a frame of the wrong size.");
        return { width, height, data };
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
