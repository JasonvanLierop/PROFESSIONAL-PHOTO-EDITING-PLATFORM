import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { defaultSettings } from "@/modules/develop";
import { DEFAULT_EXPORT_SETTINGS } from "@/modules/export";

const tauri = vi.hoisted(() => ({ isTauri: vi.fn(() => true), invoke: vi.fn() }));
vi.mock("@tauri-apps/api/core", () => tauri);

const { nativeEngine } = await import("./nativeEngine");

const photo = { width: 4, height: 2, previewWidth: 2, previewHeight: 1, make: "Canon", model: "EOS", decodeMs: 1 };

const jpeg = [0xff, 0xd8, 0xff, 0xe0];
const exportRequest = () => ({ develop: defaultSettings(), export: structuredClone(DEFAULT_EXPORT_SETTINGS), metadata: { make: "Canon" } });

/** A fake app: answers each command after `delayMs`, as the Rust side would. */
function fakeApp(delayMs = 0, unsupported: string[] = []) {
  const calls: string[] = [];
  tauri.invoke.mockImplementation(async (cmd: string) => {
    calls.push(cmd);
    await new Promise((resolve) => setTimeout(resolve, delayMs));
    if (cmd === "open_photo") return photo;
    if (cmd === "preview_pixels") return new Uint16Array([0, 32768, 65535, 6554, 13107, 19661]).buffer;
    if (cmd === "render_preview") return new Uint8Array([1, 2, 3, 255, 4, 5, 6, 255]).buffer;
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

  it("asks for full resolution without a size header", async () => {
    fakeApp();
    await nativeEngine()!.open(new Uint8Array(1), { raw: false, maxSize: Infinity });
    expect(tauri.invoke).toHaveBeenCalledWith("open_photo", expect.any(Uint8Array), { headers: { "x-photo-kind": "image" } });
  });

  it("renders the open photo with the settings as JSON and returns RGBA8", async () => {
    fakeApp();
    const engine = nativeEngine()!;
    await engine.open(new Uint8Array(1), { raw: true, maxSize: 512 });
    const settings = defaultSettings();
    const frame = await engine.render(settings);
    expect(tauri.invoke).toHaveBeenLastCalledWith("render_preview", { settings });
    expect(frame.width).toBe(2);
    expect(Array.from(frame.data)).toEqual([1, 2, 3, 255, 4, 5, 6, 255]);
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
    await expect(engine.open(new Uint8Array(1), { raw: true })).rejects.toBe("LibRaw open failed");
    await expect(engine.render(defaultSettings())).rejects.toThrow(/No photo is open/);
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
