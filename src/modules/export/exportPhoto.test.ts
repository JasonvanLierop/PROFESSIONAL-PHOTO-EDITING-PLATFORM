import { beforeEach, describe, expect, it, vi } from "vitest";
import type { Photo } from "@/modules/catalog/types";
import { defaultSettingsFor } from "@/modules/develop/settings";
import { DEFAULT_EXPORT_SETTINGS, type ExportSettings } from "./settings";

const native = vi.hoisted(() => ({ exportPhoto: vi.fn() }));
const engine = vi.hoisted(() => ({ nativeEngine: vi.fn() }));
vi.mock("@/lib/nativeEngine", () => engine);
// The browser path, reduced to a 2 × 1 render (its own tests cover it).
const browser = vi.hoisted(() => ({
  renderForExport: vi.fn(async () => ({ image: { width: 2, height: 1, data: new Float32Array(8).fill(0.5) }, transparent: false, renderer: "cpu" })),
}));
vi.mock("./render", async (importOriginal) => ({ ...(await importOriginal<object>()), ...browser }));

const { exportPhoto } = await import("./exportPhoto");

const photo = (kind: Photo["kind"]): Photo =>
  ({ id: "p", fileName: `IMG_1.${kind}`, kind, width: 6000, height: 4000, folder: "", metadata: { make: "Canon", keywords: ["sea"] } }) as Photo;
const settings = (changes: Partial<ExportSettings> = {}): ExportSettings => ({ ...structuredClone(DEFAULT_EXPORT_SETTINGS), ...changes });
const original = new Blob([new Uint8Array([1, 2, 3])]);
const file = new Uint8Array([0xff, 0xd8, 0xff]);

beforeEach(() => {
  vi.clearAllMocks();
  engine.nativeEngine.mockReturnValue(native);
  native.exportPhoto.mockResolvedValue(file);
});

describe("exportPhoto in the installable app", () => {
  it("lets the Rust engine export a RAW photo, sending the original and every setting", async () => {
    const develop = defaultSettingsFor(true);
    const s = settings({ resize: { mode: "longEdge", value: 1500, dontEnlarge: true } });
    const exported = await exportPhoto(photo("raw"), original, develop, s, 1);
    expect(exported).toMatchObject({ name: "IMG_1.jpg", renderer: "native" });
    expect(exported.blob.type).toBe("image/jpeg");
    expect(new Uint8Array(await exported.blob.arrayBuffer())).toEqual(file);
    // Decoded at twice the target, as the browser export would: 6000 × 0.5.
    expect(native.exportPhoto).toHaveBeenCalledWith(new Uint8Array([1, 2, 3]), { raw: true, maxSize: 3000 }, { develop, export: s, metadata: photo("raw").metadata });
    expect(browser.renderForExport).not.toHaveBeenCalled();
  });

  it("exports in the browser when the engine cannot do every setting", async () => {
    native.exportPhoto.mockResolvedValue(null);
    const exported = await exportPhoto(photo("raw"), original, defaultSettingsFor(true), settings({ format: "png" }), 1);
    expect(exported.renderer).toBe("cpu");
    expect(browser.renderForExport).toHaveBeenCalledOnce();
  });

  it("keeps other photos, the browser build and copies of the original off the engine", async () => {
    await exportPhoto(photo("jpeg"), original, defaultSettingsFor(false), settings({ format: "png" }), 1);
    engine.nativeEngine.mockReturnValue(null);
    await exportPhoto(photo("raw"), original, defaultSettingsFor(true), settings({ format: "png" }), 1);
    expect(browser.renderForExport).toHaveBeenCalledTimes(2);
    engine.nativeEngine.mockReturnValue(native);
    expect((await exportPhoto(photo("raw"), original, defaultSettingsFor(true), settings({ format: "original" }), 1)).blob).toBe(original);
    expect(native.exportPhoto).not.toHaveBeenCalled();
  });

  it("stays cancelled when the user cancels during a native export", async () => {
    const controller = new AbortController();
    native.exportPhoto.mockImplementation(async () => (controller.abort(), file));
    await expect(exportPhoto(photo("raw"), original, defaultSettingsFor(true), settings(), 1, { signal: controller.signal })).rejects.toThrow();
  });
});
