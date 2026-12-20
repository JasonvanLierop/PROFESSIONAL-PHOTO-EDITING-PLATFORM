import { invoke, isTauri } from "@tauri-apps/api/core";
import type { PhotoMetadata } from "@/modules/catalog";
import { linear16ToWorking, type DevelopSettings, type FloatImage } from "@/modules/develop";
import type { ExportSettings } from "@/modules/export";

/**
 * The Rust photo engine (native/crates, called through src-tauri/src/commands.rs) when the page
 * runs inside the installable app. `nativeEngine()` is null in a browser, which keeps the
 * WebAssembly/WebGL path. Per window the engine keeps the photo it decoded last and the one
 * Develop shows (`keepForPreview`); calls are queued so that decoding a photo and reading its
 * pixels cannot interleave with another caller's photo, nor with an upload (`sendPhoto`).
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
   * factor `downscale` (1 = the decoded size). Settings the engine cannot do yet (AI masks,
   * background replacement: their AI planes stay in the page) are named instead: the caller renders those itself, so no setting is dropped.
   */
  render(photo: NativePhoto, settings: DevelopSettings, downscale: number): Promise<NativeRender>;
  /**
   * Exports a photo in Rust: decoded at `options.maxSize`, developed and encoded there, so only
   * the finished file crosses the IPC. Resolves to null when the engine cannot do every setting
   * yet (watermark, AI masks, background replacement): the caller then exports in the browser, so no setting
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

/** A photo's kind, decode size and purpose, as the headers of the command that takes it. */
function photoHeaders({ raw, maxSize, keepForPreview }: NativeOpenOptions): Record<string, string> {
  const headers: Record<string, string> = { "x-photo-kind": raw ? "raw" : "image" };
  if (maxSize !== undefined && Number.isFinite(maxSize)) headers["x-max-size"] = String(Math.max(1, Math.round(maxSize)));
  if (keepForPreview) headers["x-keep-for-preview"] = "1";
  return headers;
}

/**
 * Whether a Uint8Array argument reaches the engine as the raw request body. It does everywhere
 * but on Android, whose web view gives the app no request bodies: Tauri sends invokes there as
 * JSON messages, in which bytes would become arrays of numbers (src-tauri/README.md, Android).
 * There a photo is uploaded as base64 chunks instead. Building with
 * `NEXT_PUBLIC_NATIVE_UPLOAD=chunks` does the same everywhere, to test Android's path on a
 * desktop (`npm run test:tauri`); it is not a user setting.
 */
function sendsRawBodies(): boolean {
  return process.env.NEXT_PUBLIC_NATIVE_UPLOAD !== "chunks" && !/android/i.test(navigator.userAgent);
}

/** Photo bytes per `upload_chunk` call: 4 MiB, sent as 5.6 MB of base64 text. */
export const UPLOAD_CHUNK_BYTES = 4 << 20;

/**
 * Calls `command` with a photo: as the raw request body, or, where the web view cannot send one
 * (`sendsRawBodies`), uploaded in chunks first, which the command then takes from the window's
 * upload (src-tauri/src/upload.rs).
 */
async function sendPhoto<T>(command: string, bytes: Uint8Array, options: NativeOpenOptions): Promise<T> {
  const headers = photoHeaders(options);
  if (sendsRawBodies()) return invoke<T>(command, bytes, { headers });
  await measured("upload", () => upload(bytes));
  return invoke<T>(command, {}, { headers });
}

/** Sends `bytes` in base64 chunks, in order; each chunk is encoded while the one before travels. */
async function upload(bytes: Uint8Array): Promise<void> {
  const total = bytes.length;
  let previous: Promise<unknown> = Promise.resolve();
  for (let offset = 0; offset === 0 || offset < total; offset += UPLOAD_CHUNK_BYTES) {
    const [data] = await Promise.all([toBase64(bytes.subarray(offset, offset + UPLOAD_CHUNK_BYTES)), previous]);
    previous = invoke("upload_chunk", { offset, total, data });
  }
  await previous;
}

/**
 * Base64 of `bytes`: the built-in encoder (Chrome 140, Safari 18.2 and later), or else the
 * browser's own one for data URLs, for older Android web views.
 */
function toBase64(bytes: Uint8Array): string | Promise<string> {
  const encoder = (bytes as Uint8Array & { toBase64?: () => string }).toBase64;
  if (encoder) return encoder.call(bytes);
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => {
      const url = reader.result as string;
      resolve(url.slice(url.indexOf(",") + 1));
    };
    reader.onerror = () => reject(reader.error);
    reader.readAsDataURL(new Blob([bytes as Uint8Array<ArrayBuffer>]));
  });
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
        const photo = await sendPhoto<NativePhoto>("open_photo", bytes, options);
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
      return measured("export", async () => new Uint8Array(await sendPhoto<ArrayBuffer>("export_photo", bytes, options)));
    }),
  info: () => exclusive(() => invoke<NativeEngineInfo>("engine_info")),
};

/** The native engine inside the installable app (desktop and mobile), null in a browser. */
export function nativeEngine(): NativeEngine | null {
  return isTauri() ? engine : null;
}
