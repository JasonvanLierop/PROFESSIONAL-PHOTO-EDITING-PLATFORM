import { afterEach, describe, expect, it, vi } from "vitest";
import type { NativeEngine, NativePhoto, NativeRender, RgbaFrame } from "@/lib/nativeEngine";
import { defaultSettings, type DevelopSettings } from "@/modules/develop";
import { NativePreview, previewDownscale, rendersNatively, sampleRgb, type NativeJob } from "./nativePreview";

const photo: NativePhoto = { id: 1, width: 8, height: 4, previewWidth: 4, previewHeight: 2, make: "Canon", model: "EOS", decodeMs: 1 };
const engine = {} as NativeEngine;

function frame(width: number, height: number, rgb: [number, number, number][]): RgbaFrame {
  return { width, height, data: new Uint8ClampedArray(rgb.flatMap((c) => [...c, 255])), renderMs: 1 };
}

describe("rendersNatively", () => {
  it("renders natively in the app, when switched on, for a photo the engine keeps", () => {
    expect(rendersNatively(engine, true, photo, false)).toBe(true);
  });

  it("leaves the frame to the browser otherwise", () => {
    expect(rendersNatively(null, true, photo, false)).toBe(false);
    expect(rendersNatively(engine, false, photo, false)).toBe(false);
    expect(rendersNatively(engine, true, undefined, false)).toBe(false);
    // The colour pickers read the photo without the mask overlay from the browser's renderer.
    expect(rendersNatively(engine, true, photo, true)).toBe(false);
  });
});

describe("previewDownscale", () => {
  it("downscales by the whole factor that still covers every device pixel", () => {
    expect(previewDownscale([1409, 938], [662, 441])).toBe(2);
    expect(previewDownscale([1409, 938], [470, 313])).toBe(2);
    expect(previewDownscale([1409, 938], [469, 312])).toBe(3);
    expect(previewDownscale([1409, 938], [1409, 938])).toBe(1);
  });

  it("never upscales, stays within the engine's limit and renders fully while a size is unknown", () => {
    expect(previewDownscale([1409, 938], [2818, 1876])).toBe(1);
    expect(previewDownscale([4000, 3000], [10, 10])).toBe(16);
    expect(previewDownscale([0, 0], [800, 600])).toBe(1);
    expect(previewDownscale([1409, 938], [0, 0])).toBe(1);
  });
});

describe("sampleRgb", () => {
  const pixels = frame(2, 1, [
    [10, 20, 30],
    [40, 50, 60],
  ]);

  it("reads a frame at the preview's size", () => {
    expect(sampleRgb(pixels, 1, 0, 2)).toEqual([40, 50, 60]);
  });

  it("maps output pixels into a downscaled frame", () => {
    expect(sampleRgb(pixels, 1.5, 1.9, 4)).toEqual([10, 20, 30]);
    expect(sampleRgb(pixels, 2, 0, 4)).toEqual([40, 50, 60]);
  });

  it("is null outside the frame", () => {
    expect(sampleRgb(pixels, -1, 0, 2)).toBeNull();
    expect(sampleRgb(pixels, 2, 0, 2)).toBeNull();
    expect(sampleRgb(pixels, 0, 1, 2)).toBeNull();
  });
});

describe("NativePreview", () => {
  afterEach(() => vi.restoreAllMocks());

  /** An engine whose answers the test gives, one render at a time. */
  function slowEngine() {
    const pending: { settings: DevelopSettings; answer(render: NativeRender | Error): void }[] = [];
    const render = vi.fn(
      (_photo: NativePhoto, settings: DevelopSettings) =>
        new Promise<NativeRender>((resolve, reject) => {
          pending.push({ settings, answer: (r) => (r instanceof Error ? reject(r) : resolve(r)) });
        }),
    );
    /** Answers the oldest render and lets the preview act on it. */
    const answer = async (render: NativeRender | Error) => {
      pending.shift()!.answer(render);
      await new Promise((resolve) => setTimeout(resolve));
    };
    return { render, pending, answer };
  }

  function job(exposure: number, shown: string[], fallBacks: string[]): NativeJob {
    const settings = defaultSettings();
    settings.light.exposure = exposure;
    return { photo, settings, downscale: 1, show: () => shown.push(`${exposure}`), fallBack: () => fallBacks.push(`${exposure}`) };
  }

  it("renders the newest settings next and skips the ones a newer request replaced", async () => {
    const app = slowEngine();
    const preview = new NativePreview(app);
    const shown: string[] = [];
    preview.request(job(1, shown, []));
    preview.request(job(2, shown, []));
    preview.request(job(3, shown, []));
    expect(app.render).toHaveBeenCalledTimes(1);

    await app.answer({ frame: frame(1, 1, [[0, 0, 0]]) });
    expect(app.pending.map((p) => p.settings.light.exposure)).toEqual([3]);
    await app.answer({ frame: frame(1, 1, [[0, 0, 0]]) });
    expect(shown).toEqual(["1", "3"]);
    expect(app.render).toHaveBeenCalledTimes(2);
  });

  it("falls back to the browser for settings the engine cannot do and when it fails, logging each reason once", async () => {
    const info = vi.spyOn(console, "info").mockImplementation(() => {});
    const app = slowEngine();
    const preview = new NativePreview(app);
    const fallBacks: string[] = [];
    preview.request(job(1, [], fallBacks));
    await app.answer({ unsupported: ["retouch"] });
    preview.request(job(2, [], fallBacks));
    await app.answer({ unsupported: ["retouch"] });
    preview.request(job(3, [], fallBacks));
    await app.answer(new Error("this photo is not open for the preview"));

    expect(fallBacks).toEqual(["1", "2", "3"]);
    expect(info.mock.calls.map(([message]) => message)).toEqual([
      "Develop preview in the browser: the native engine cannot do retouch yet.",
      "Develop preview in the browser: the native engine failed: this photo is not open for the preview.",
    ]);
  });

  it("drops the answer to a cancelled job and keeps rendering after a drawing error", async () => {
    const error = vi.spyOn(console, "error").mockImplementation(() => {});
    const app = slowEngine();
    const preview = new NativePreview(app);
    const shown: string[] = [];
    preview.request(job(1, shown, []));
    preview.cancel();
    await app.answer({ frame: frame(1, 1, [[0, 0, 0]]) });
    expect(shown).toEqual([]);

    preview.request({ ...job(2, shown, []), show: () => { throw new Error("no canvas"); } });
    await app.answer({ frame: frame(1, 1, [[0, 0, 0]]) });
    preview.request(job(3, shown, []));
    await app.answer({ frame: frame(1, 1, [[0, 0, 0]]) });
    expect(shown).toEqual(["3"]);
    expect(error).toHaveBeenCalledOnce();
  });
});
