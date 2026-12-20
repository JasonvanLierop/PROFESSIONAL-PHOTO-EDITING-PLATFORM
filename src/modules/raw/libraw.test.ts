import { describe, expect, it, vi } from "vitest";
import {
  RAW_DECODER_MISSING_MESSAGE,
  RawDecoderCrashedError,
  RawDecoderMissingError,
  failOnWorkerError,
  loadLibRaw,
  type LibRawInstance,
} from "./libraw";

/** A LibRaw stand-in whose calls never settle, like the real one when its worker failed to start. */
function hangingLibRaw(): LibRawInstance & { disposed: boolean } {
  const never = () => new Promise<never>(() => {});
  return {
    disposed: false,
    open: never,
    metadata: never,
    imageData: never,
    thumbnailData: never,
    dispose() {
      this.disposed = true;
    },
  };
}

/** An `error` event like a worker fires; with a message it is an uncaught exception in the worker. */
function workerError(message?: string): Event {
  const event = new Event("error", { cancelable: true });
  if (message !== undefined) Object.defineProperty(event, "message", { value: message });
  return event;
}

describe("loadLibRaw", () => {
  it("starts a decoder when the module loads (happy path)", async () => {
    class FakeLibRaw {
      worker = new EventTarget();
      open = vi.fn(async () => undefined);
      metadata = vi.fn(async () => ({ camera_make: "X" }));
      imageData = vi.fn(async () => undefined);
      thumbnailData = vi.fn(async () => undefined);
      dispose = vi.fn();
    }
    const raw = await loadLibRaw("/vendor/libraw/index.js", async () => ({ default: FakeLibRaw }));
    await expect(raw.metadata(true)).resolves.toEqual({ camera_make: "X" });
  });

  it("turns a failed module import into the readable 'decoder missing' error", async () => {
    const browserError = new TypeError("Importing a module script failed.");
    const promise = loadLibRaw("/vendor/libraw/index.js", async () => {
      throw browserError;
    });
    await expect(promise).rejects.toBeInstanceOf(RawDecoderMissingError);
    await expect(promise).rejects.toThrow(RAW_DECODER_MISSING_MESSAGE);
    await expect(promise).rejects.toMatchObject({ cause: browserError });
  });

  it("treats a module without a default export (e.g. an HTML 404 page) as missing", async () => {
    await expect(loadLibRaw("/x.js", async () => ({}))).rejects.toBeInstanceOf(RawDecoderMissingError);
    await expect(loadLibRaw("/x.js", async () => null)).rejects.toBeInstanceOf(RawDecoderMissingError);
  });

  it("works with a decoder that has no worker field", async () => {
    class NoWorker {
      open = async () => undefined;
      metadata = async () => undefined;
      imageData = async () => undefined;
      thumbnailData = async () => undefined;
      dispose() {}
    }
    const raw = await loadLibRaw("/x.js", async () => ({ default: NoWorker }));
    await expect(raw.open(new Uint8Array(1))).resolves.toBeUndefined();
  });
});

describe("failOnWorkerError", () => {
  it("rejects pending calls with 'decoder missing' when the worker script cannot load", async () => {
    const worker = new EventTarget();
    const raw = failOnWorkerError(hangingLibRaw(), worker);
    const open = raw.open(new Uint8Array(4));
    const event = workerError();
    worker.dispatchEvent(event);
    await expect(open).rejects.toBeInstanceOf(RawDecoderMissingError);
    expect(event.defaultPrevented).toBe(true);
  });

  it("reports a crash (not 'missing') when the worker throws while running", async () => {
    const worker = new EventTarget();
    const raw = failOnWorkerError(hangingLibRaw(), worker);
    const data = raw.imageData();
    worker.dispatchEvent(workerError("RangeError: Out of memory"));
    await expect(data).rejects.toBeInstanceOf(RawDecoderCrashedError);
    await expect(data).rejects.toThrow("Out of memory");
  });

  it("also fails calls made after the error, and does not raise an unhandled rejection when idle", async () => {
    const worker = new EventTarget();
    const raw = failOnWorkerError(hangingLibRaw(), worker);
    worker.dispatchEvent(workerError()); // nobody is waiting yet
    await expect(raw.thumbnailData()).rejects.toBeInstanceOf(RawDecoderMissingError);
  });

  it("passes results and errors of a healthy decoder through unchanged", async () => {
    const worker = new EventTarget();
    const inner = hangingLibRaw();
    inner.metadata = async () => ({ iso_speed: 100 });
    inner.open = async () => {
      throw new Error("Unsupported file format");
    };
    const raw = failOnWorkerError(inner, worker);
    await expect(raw.metadata()).resolves.toEqual({ iso_speed: 100 });
    await expect(raw.open(new Uint8Array(1))).rejects.toThrow("Unsupported file format");
    raw.dispose();
    expect(inner.disposed).toBe(true);
  });
});
