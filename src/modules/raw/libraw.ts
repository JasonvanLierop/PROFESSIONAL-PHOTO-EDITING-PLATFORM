/**
 * Loading LibRaw (WebAssembly) with readable errors.
 *
 * LibRaw is served as static files from /vendor/libraw/ (copied by scripts/copy-vendor.mjs).
 * When those files are missing, the browser reports only "Importing a module script failed",
 * and a missing worker.js is worse: the worker fails to start and every call waits forever.
 * This module turns both cases into a clear message.
 */

export type LibRawInstance = {
  open(bytes: BufferSource, settings?: Record<string, unknown>): Promise<void>;
  metadata(full?: boolean): Promise<Record<string, unknown> | undefined>;
  imageData(): Promise<{ width: number; height: number; colors: number; bits: number; data: Uint8Array | Uint16Array } | undefined>;
  thumbnailData(): Promise<{ data: Uint8Array; format: string } | undefined>;
  dispose(): void;
};

export const RAW_DECODER_MISSING_MESSAGE =
  "The RAW decoder is missing. Run `npm install` (or `node scripts/copy-vendor.mjs`) and restart the app.";

/** The decoder files could not be loaded (missing or not served). */
export class RawDecoderMissingError extends Error {
  constructor(options?: { cause?: unknown }) {
    super(RAW_DECODER_MISSING_MESSAGE, options);
    this.name = "RawDecoderMissingError";
  }
}

/** The decoder worker started but then threw an uncaught error (for example out of memory). */
export class RawDecoderCrashedError extends Error {
  constructor(detail: string) {
    super(`The RAW decoder stopped unexpectedly: ${detail}`);
    this.name = "RawDecoderCrashedError";
  }
}

/**
 * Makes calls on `raw` fail instead of hang when its worker reports an error.
 *
 * A worker whose script cannot be loaded fires a plain `error` Event without a message;
 * an uncaught exception inside a running worker fires an ErrorEvent that has one. The first
 * means the decoder files are missing, the second that the decoder crashed.
 */
export function failOnWorkerError(raw: LibRawInstance, worker: EventTarget | undefined): LibRawInstance {
  if (!worker) return raw;
  let reject: (error: Error) => void = () => {};
  const failed = new Promise<never>((_, r) => {
    reject = r;
  });
  // Nobody may be waiting when the error arrives; that must not become an unhandled rejection.
  failed.catch(() => undefined);
  worker.addEventListener("error", (event) => {
    event.preventDefault();
    const message = (event as Partial<ErrorEvent>).message;
    reject(message ? new RawDecoderCrashedError(message) : new RawDecoderMissingError());
  });
  const guard = <T>(call: Promise<T>): Promise<T> => Promise.race([call, failed]);
  return {
    open: (bytes, settings) => guard(raw.open(bytes, settings)),
    metadata: (full) => guard(raw.metadata(full)),
    imageData: () => guard(raw.imageData()),
    thumbnailData: () => guard(raw.thumbnailData()),
    dispose: () => raw.dispose(),
  };
}

/** Loads the LibRaw module from `url` and starts one decoder instance. */
export async function loadLibRaw(
  url: string,
  importModule: (url: string) => Promise<unknown> = (u) => import(/* webpackIgnore: true */ /* turbopackIgnore: true */ u),
): Promise<LibRawInstance> {
  let LibRaw: new () => LibRawInstance & { worker?: EventTarget };
  try {
    const loaded = (await importModule(url)) as { default?: unknown } | null;
    if (typeof loaded?.default !== "function") throw new Error(`${url} has no default export`);
    LibRaw = loaded.default as typeof LibRaw;
  } catch (cause) {
    throw new RawDecoderMissingError({ cause });
  }
  const raw = new LibRaw();
  // libraw-wasm keeps its Worker in a `worker` field; guard it when it is there.
  return failOnWorkerError(raw, raw.worker);
}
