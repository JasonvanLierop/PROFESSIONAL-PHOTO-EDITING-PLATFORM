import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { defaultSettings } from "@/modules/develop";
import { DEFAULT_EXPORT_SETTINGS } from "@/modules/export";

const tauri = vi.hoisted(() => ({ isTauri: vi.fn(() => true), invoke: vi.fn() }));
vi.mock("@tauri-apps/api/core", () => tauri);

const { nativeEngine, readFrame } = await import("./nativeEngine");

const photo = { id: 7, width: 4, height: 2, previewWidth: 2, previewHeight: 1, make: "Canon", model: "EOS", decodeMs: 1 };

/** A frame as render_preview sends it: width, height, render ms, then RGBA8. */
function frameBytes(width: number, height: number, renderMs: number, rgba: number[]): ArrayBuffer {
  const buffer = new ArrayBuffer(12 + rgba.length);
  const header = new DataView(buffer);
  header.setUint32(0, width, true);
  header.setUint32(4, height, true);
  header.setFloat32(8, renderMs, true);
  new Uint8Array(buffer, 12).set(rgba);
  return buffer;
}

const jpeg = [0xff, 0xd8, 0xff, 0xe0];
const exportRequest = () => ({ develop: defaultSettings(), export: structuredClone(DEFAULT_EXPORT_SETTINGS), metadata: { make: "Canon" } });

/**
 * A fake app: answers each command after `delayMs`, as the Rust side would. `unsupported`: what
 * prepare_export and render_preview name as settings the engine cannot do.
 */
function fakeApp(delayMs = 0, unsupported: string[] = []) {
  const calls: string[] = [];
  tauri.invoke.mockImplementation(async (cmd: string) => {
    calls.push(cmd);
    await new Promise((resolve) => setTimeout(resolve, delayMs));
    if (cmd === "open_photo") return photo;
    if (cmd === "preview_pixels") return new Uint16Array([0, 32768, 65535, 6554, 13107, 19661]).buffer;
    if (cmd === "render_preview") return unsupported.length > 0 ? unsupported : frameBytes(2, 1, 12.5, [1, 2, 3, 255, 4, 5, 6, 255]);
    if (cmd === "prepare_export") return unsupported;
    if (cmd === "export_photo") return new Uint8Array(jpeg).buffer;
    throw new Error(`unexpected command ${cmd}`);
  });
  return calls;
}

beforeEach(() => {
  tauri.isTauri.mockReturnValue(true);
  tauri.invoke.mockReset();
});
afterEach(() => {
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

describe("nativeEngine", () => {
  it("is only available inside the app, and not on Android", () => {
    expect(nativeEngine()).not.toBeNull();
    tauri.isTauri.mockReturnValue(false);
    expect(nativeEngine()).toBeNull();
    tauri.isTauri.mockReturnValue(true);
    vi.stubGlobal("navigator", { userAgent: "Mozilla/5.0 (Linux; Android 15) AppleWebKit/537.36" });
    expect(nativeEngine()).toBeNull();
  });

  it("sends the photo as the raw body with its kind and size, and returns a FloatImage", async () => {
    fakeApp();
    const bytes = new Uint8Array([1, 2, 3]);
    const { image, photo: opened } = await nativeEngine()!.decode(bytes, { raw: true, maxSize: 2560 });
    expect(tauri.invoke).toHaveBeenNthCalledWith(1, "open_photo", bytes, { headers: { "x-photo-kind": "raw", "x-max-size": "2560" } });
    expect(opened).toEqual(photo);
    expect(image.width).toBe(2);
    expect(image.height).toBe(1);
    const expected = [0, 32768 / 65535, 1, 1, 0.1, 0.2, 0.3, 1];
    image.data.forEach((v, i) => expect(v).toBeCloseTo(expected[i], 4));
  });

  it("asks for full resolution without a size header, and to keep the photo only when told", async () => {
    fakeApp();
    await nativeEngine()!.decode(new Uint8Array(1), { raw: false, maxSize: Infinity });
    expect(tauri.invoke).toHaveBeenCalledWith("open_photo", expect.any(Uint8Array), { headers: { "x-photo-kind": "image" } });
    await nativeEngine()!.decode(new Uint8Array(1), { raw: true, maxSize: 2560, keepForPreview: true });
    expect(tauri.invoke).toHaveBeenCalledWith("open_photo", expect.any(Uint8Array), {
      headers: { "x-photo-kind": "raw", "x-max-size": "2560", "x-keep-for-preview": "1" },
    });
  });

  it("renders a kept photo with the settings as JSON and returns its RGBA8 frame", async () => {
    fakeApp();
    const settings = defaultSettings();
    const answer = await nativeEngine()!.render(photo, settings, 2);
    expect(tauri.invoke).toHaveBeenLastCalledWith("render_preview", { photo: 7, settings, downscale: 2 });
    expect(answer).toEqual({ frame: { width: 2, height: 1, data: new Uint8ClampedArray([1, 2, 3, 255, 4, 5, 6, 255]), renderMs: 12.5 } });
  });

  it("passes on the settings the engine cannot render, instead of a frame", async () => {
    fakeApp(0, ["retouch", "masks.0.components.0"]);
    expect(await nativeEngine()!.render(photo, defaultSettings(), 1)).toEqual({ unsupported: ["retouch", "masks.0.components.0"] });
  });

  it("checks a frame's size against its header", () => {
    expect(readFrame(frameBytes(1, 1, 3, [9, 8, 7, 255])).data).toEqual(new Uint8ClampedArray([9, 8, 7, 255]));
    expect(() => readFrame(frameBytes(2, 1, 3, [9, 8, 7, 255]))).toThrow(/wrong size/);
    expect(() => readFrame(new ArrayBuffer(8))).toThrow(/truncated/);
  });

  it("keeps one caller's open and pixels together when calls overlap", async () => {
    const calls = fakeApp(5);
    const engine = nativeEngine()!;
    await Promise.all([engine.decode(new Uint8Array(1), { raw: true }), engine.decode(new Uint8Array(2), { raw: true })]);
    expect(calls).toEqual(["open_photo", "preview_pixels", "open_photo", "preview_pixels"]);
  });

  it("rejects a wrongly sized answer and still serves the next call", async () => {
    fakeApp();
    tauri.invoke.mockResolvedValueOnce(photo).mockResolvedValueOnce(new ArrayBuffer(4));
    const engine = nativeEngine()!;
    await expect(engine.decode(new Uint8Array(1), { raw: true })).rejects.toThrow(/wrong size/);
    tauri.invoke.mockRejectedValueOnce("LibRaw open failed");
    await expect(engine.decode(new Uint8Array(1), { raw: true })).rejects.toBe("LibRaw open failed");
    tauri.invoke.mockRejectedValueOnce("this photo is not open for the preview");
    await expect(engine.render(photo, defaultSettings(), 1)).rejects.toBe("this photo is not open for the preview");
    fakeApp();
    await expect(engine.decode(new Uint8Array(1), { raw: true })).resolves.toBeTruthy();
  });

  it("exports in Rust when the engine can do every setting, and returns only the file", async () => {
    fakeApp();
    const bytes = new Uint8Array([1, 2, 3]);
    const request = exportRequest();
    const file = await nativeEngine()!.exportPhoto(bytes, { raw: true, maxSize: 4096 }, request);
    expect(tauri.invoke).toHaveBeenNthCalledWith(1, "prepare_export", request);
    expect(tauri.invoke).toHaveBeenNthCalledWith(2, "export_photo", bytes, { headers: { "x-photo-kind": "raw", "x-max-size": "4096" } });
    expect(Array.from(file!)).toEqual(jpeg);
  });

  it("leaves the export to the browser when the engine cannot do a setting, before sending the photo", async () => {
    const calls = fakeApp(0, ["export.watermark"]);
    vi.spyOn(console, "info").mockImplementation(() => {});
    const file = await nativeEngine()!.exportPhoto(new Uint8Array(1), { raw: true, maxSize: Infinity }, exportRequest());
    expect(file).toBeNull();
    expect(calls).toEqual(["prepare_export"]);
    expect(console.info).toHaveBeenCalledWith(expect.stringContaining("export.watermark"));
  });

  it("keeps an export's two calls together when another caller decodes meanwhile", async () => {
    const calls = fakeApp(5);
    const engine = nativeEngine()!;
    await Promise.all([engine.exportPhoto(new Uint8Array(1), { raw: true }, exportRequest()), engine.decode(new Uint8Array(2), { raw: true })]);
    expect(calls).toEqual(["prepare_export", "export_photo", "open_photo", "preview_pixels"]);
  });
});
