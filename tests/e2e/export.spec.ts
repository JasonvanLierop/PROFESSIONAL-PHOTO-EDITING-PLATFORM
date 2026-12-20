import { readFileSync } from "node:fs";
import { expect, test } from "./fixtures";
import type { Page } from "@playwright/test";
import exifr from "exifr";
import { unzipSync } from "fflate";
import * as UTIF from "utif";
import { importFiles, JPEG_A, JPEG_B, openApp } from "./helpers";

test.beforeEach(async ({ page }) => {
  await openApp(page);
});

/** PNG chunks by type (first occurrence), plus the IHDR fields. */
function pngInfo(bytes: Uint8Array) {
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const chunks = new Map<string, Uint8Array>();
  for (let at = 8; at < bytes.length; ) {
    const length = view.getUint32(at);
    const type = String.fromCharCode(...bytes.subarray(at + 4, at + 8));
    if (!chunks.has(type)) chunks.set(type, bytes.subarray(at + 8, at + 8 + length));
    at += 12 + length;
  }
  const ihdr = chunks.get("IHDR")!;
  const ihdrView = new DataView(ihdr.buffer, ihdr.byteOffset);
  return { width: ihdrView.getUint32(0), height: ihdrView.getUint32(4), bitDepth: ihdr[8], chunks };
}

/** 16-bit RGB samples of a TIFF. */
function tiffSamples(bytes: Buffer): { width: number; height: number; samples: Uint16Array } {
  const buffer = bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength) as ArrayBuffer;
  const [ifd] = UTIF.decode(buffer);
  UTIF.decodeImage(buffer, ifd);
  const data = ifd.data as Uint8Array;
  // UTIF converts 16-bit samples to little-endian on decode.
  const samples = new Uint16Array(data.length / 2);
  for (let i = 0; i < samples.length; i++) samples[i] = data[i * 2] | (data[i * 2 + 1] << 8);
  return { width: ifd.width, height: ifd.height, samples };
}

/** Pixel size from a JPEG's start-of-frame marker. */
function jpegSize(bytes: Uint8Array): [number, number] {
  for (let at = 2; at < bytes.length; ) {
    const marker = bytes[at + 1];
    const length = (bytes[at + 2] << 8) | bytes[at + 3];
    if (marker >= 0xc0 && marker <= 0xc3) return [(bytes[at + 7] << 8) | bytes[at + 8], (bytes[at + 5] << 8) | bytes[at + 6]];
    at += 2 + length;
  }
  throw new Error("No SOF marker");
}

/** Decodes two image files in the browser without colour management and compares them. */
async function comparePixels(page: Page, exported: Buffer, original: Buffer, expectedSpace: "srgb" | "displayP3") {
  return page.evaluate(
    async ({ exported, original, expectedSpace }) => {
      const decode = async (b64: string, type: string) => {
        const blob = new Blob([Uint8Array.from(atob(b64), (c) => c.charCodeAt(0))], { type });
        const bitmap = await createImageBitmap(blob, { colorSpaceConversion: "none" });
        const canvas = new OffscreenCanvas(bitmap.width, bitmap.height);
        const ctx = canvas.getContext("2d")!;
        ctx.drawImage(bitmap, 0, 0);
        return ctx.getImageData(0, 0, bitmap.width, bitmap.height).data;
      };
      const out = await decode(exported, "image/png");
      const src = await decode(original, "image/jpeg");
      // sRGB → linear → Display P3 → P3 curve (same transfer curve as sRGB).
      const lin = (v: number) => (v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4);
      const enc = (v: number) => (v <= 0.0031308 ? v * 12.92 : 1.055 * v ** (1 / 2.4) - 0.055);
      const M = [
        [0.8225, 0.1774, 0.0],
        [0.0332, 0.9669, 0.0],
        [0.0171, 0.0724, 0.9108],
      ];
      let sum = 0;
      let max = 0;
      for (let i = 0; i < src.length; i += 4) {
        const rgb = [src[i] / 255, src[i + 1] / 255, src[i + 2] / 255].map(lin);
        for (let c = 0; c < 3; c++) {
          const expected =
            expectedSpace === "srgb" ? src[i + c] : 255 * enc(Math.min(1, Math.max(0, M[c][0] * rgb[0] + M[c][1] * rgb[1] + M[c][2] * rgb[2])));
          const diff = Math.abs(out[i + c] - expected);
          sum += diff;
          max = Math.max(max, diff);
        }
      }
      return { mean: sum / ((src.length / 4) * 3), max, sameSize: out.length === src.length };
    },
    { exported: exported.toString("base64"), original: original.toString("base64"), expectedSpace },
  );
}

async function exportWith(page: Page, setup: () => Promise<void>) {
  await page.keyboard.press("Control+Shift+E");
  const dialog = page.getByRole("dialog", { name: /^Export/ });
  await expect(dialog).toBeVisible();
  await setup();
  const download = page.waitForEvent("download");
  await dialog.getByTestId("start-export").click();
  const file = await download;
  await expect(page.getByTestId("export-job").first()).toHaveAttribute("data-status", "done", { timeout: 60_000 });
  return { name: file.suggestedFilename(), bytes: readFileSync(await file.path()) };
}

test("exports an unedited photo as PNG in sRGB and Display P3 with correct pixels, ICC and metadata", async ({ page }) => {
  await importFiles(page, [JPEG_A]);
  await page.getByTestId("photo-grid").locator("[data-photo-id]").first().click();
  const original = readFileSync(JPEG_A);

  const srgb = await exportWith(page, async () => {
    await page.getByLabel("Format").selectOption("png");
    await page.getByLabel("Colour space").selectOption("srgb");
  });
  expect(srgb.name).toBe("gradient-a.png");
  const srgbInfo = pngInfo(srgb.bytes);
  expect([srgbInfo.width, srgbInfo.height, srgbInfo.bitDepth]).toEqual([1200, 800, 8]);
  expect(srgbInfo.chunks.has("iCCP")).toBe(true);
  expect(srgbInfo.chunks.has("eXIf")).toBe(true);
  const srgbDiff = await comparePixels(page, srgb.bytes, original, "srgb");
  expect(srgbDiff.sameSize).toBe(true);
  // Decode → linear working space → render → sRGB is a round trip: only rounding differences remain.
  expect(srgbDiff.mean).toBeLessThan(0.1);
  expect(srgbDiff.max).toBeLessThanOrEqual(3);

  await page.getByTestId("export-job").first().getByRole("button", { name: "Dismiss" }).click();
  const p3 = await exportWith(page, async () => {
    await page.getByLabel("Colour space").selectOption("displayP3");
  });
  const p3Diff = await comparePixels(page, p3.bytes, original, "displayP3");
  // Compared with the exact expected P3 values (not rounded), so 0.5 is rounding alone.
  expect(p3Diff.mean).toBeLessThan(0.5);
  expect(p3Diff.max).toBeLessThanOrEqual(1.5);
  // Guard: the same file read as if it were sRGB is clearly different.
  expect((await comparePixels(page, p3.bytes, original, "srgb")).mean).toBeGreaterThan(5);
  const meta = await exifr.parse(p3.bytes, { icc: true });
  expect(meta.ProfileDescription).toBe("Display P3");
  expect(meta.Make).toBe("TestCam");
});

test("batch exports resized JPEGs into a ZIP with presets, naming and metadata options", async ({ page }) => {
  await importFiles(page, [JPEG_A, JPEG_B]);
  await page.getByTestId("photo-grid").locator("[data-photo-id]").first().click();
  await page.keyboard.press("Control+a");

  const zip = await exportWith(page, async () => {
    await page.getByRole("button", { name: "Web 2048 px (sRGB)" }).click();
    // An empty size cannot be exported (it would give a 1 px image).
    await page.getByLabel("Resize value").fill("");
    await expect(page.getByTestId("start-export")).toBeDisabled();
    await expect(page.getByRole("dialog").getByRole("alert")).toContainText("at least 1 px");
    await page.getByLabel("Resize value").fill("500");
    await page.getByLabel("File name").fill("{seq:2}-{camera}");
  });
  expect(zip.name).toMatch(/^export-\d{4}-\d{2}-\d{2}\.zip$/);
  const files = unzipSync(new Uint8Array(zip.bytes));
  const names = Object.keys(files).sort();
  expect(names).toEqual(["01-Model A.jpg", "02-Model B.jpg"].sort());
  for (const name of names) {
    const meta = await exifr.parse(files[name], { icc: true });
    // The Web preset keeps copyright only: no camera data, but the ICC profile.
    expect(meta?.Make).toBeUndefined();
    expect(meta?.ProfileDescription).toBe("sRGB");
    const [width, height] = jpegSize(files[name]);
    expect(Math.max(width, height)).toBe(500);
  }
});

test("exports a 16-bit Adobe RGB TIFF of an edited photo from Develop, with a watermark", async ({ page }) => {
  await importFiles(page, [JPEG_A]);
  await page.getByTestId("photo-grid").locator("[data-photo-id]").first().dblclick();
  await expect(page.getByTestId("develop-canvas")).toBeVisible({ timeout: 60_000 });
  await page.getByRole("slider", { name: /^Exposure/ }).focus();
  await page.keyboard.press("PageUp");
  const current = page.getByTestId("history-list").locator('[aria-current="step"]');
  await expect(current).toContainText("Exposure");

  const marked = await exportWith(page, async () => {
    await page.getByRole("button", { name: "Print TIFF 16-bit (Adobe RGB)" }).click();
    await page.getByText("Add a text watermark").click();
    await page.getByLabel("Watermark text").fill("© Test");
  });
  expect(marked.name).toBe("gradient-a.tif");
  const meta = await exifr.parse(marked.bytes, { icc: true, tiff: true });
  expect(meta.ProfileDescription).toBe("Compatible with Adobe RGB (1998)");
  expect(Array.from(meta.BitsPerSample)).toEqual([16, 16, 16]);
  expect(meta.Make).toBe("TestCam");

  // The same export without the watermark (the dialog remembers the last settings).
  const dismissAll = async () => {
    for (const button of await page.getByTestId("export-queue").getByRole("button", { name: "Dismiss" }).all()) await button.click();
  };
  await dismissAll();
  const plain = await exportWith(page, async () => {
    await expect(page.getByLabel("Watermark text")).toHaveValue("© Test");
    await page.getByText("Add a text watermark").click();
  });
  // Without the exposure edit.
  await dismissAll();
  await page.getByTestId("viewport").click();
  await page.keyboard.press("Control+z");
  await expect(current).toContainText("Import");
  const unedited = await exportWith(page, async () => {});

  const a = tiffSamples(marked.bytes);
  const b = tiffSamples(plain.bytes);
  const c = tiffSamples(unedited.bytes);
  expect([a.width, a.height]).toEqual([1200, 800]);
  // The watermark changes pixels only near the bottom-right corner.
  let changedInside = 0;
  let changedOutside = 0;
  for (let i = 0; i < a.samples.length; i++) {
    if (a.samples[i] === b.samples[i]) continue;
    const pixel = Math.floor(i / 3);
    const x = pixel % a.width;
    const y = Math.floor(pixel / a.width);
    if (x > a.width / 2 && y > a.height * 0.8) changedInside++;
    else changedOutside++;
  }
  expect(changedInside).toBeGreaterThan(100);
  expect(changedOutside).toBe(0);
  // The exposure edit brightens the export.
  const mean = (s: Uint16Array) => s.reduce((sum, v) => sum + v, 0) / s.length;
  expect(mean(b.samples)).toBeGreaterThan(mean(c.samples) * 1.1);
});

test("exports into a chosen folder: one file per photo, no download, existing names kept", async ({ page }) => {
  await importFiles(page, [JPEG_A, JPEG_B]);
  await page.getByTestId("photo-grid").locator("[data-photo-id]").first().click();
  await page.keyboard.press("Control+a");
  // The folder picker answers with a folder of the browser's private file system (a real
  // FileSystemDirectoryHandle); the first call is cancelled, as when the user closes the picker.
  await page.evaluate(() => {
    let calls = 0;
    (window as unknown as { showDirectoryPicker: () => Promise<FileSystemDirectoryHandle> }).showDirectoryPicker = async () => {
      if (calls++ === 0) throw new DOMException("The user aborted a request.", "AbortError");
      return (await navigator.storage.getDirectory()).getDirectoryHandle("export-e2e", { create: true });
    };
  });
  const folder = () =>
    page.evaluate(async () => {
      const dir = await (await navigator.storage.getDirectory()).getDirectoryHandle("export-e2e", { create: true });
      const files: { name: string; size: number; jpeg: boolean }[] = [];
      for await (const handle of (dir as unknown as { values(): AsyncIterable<FileSystemFileHandle> }).values()) {
        const file = await handle.getFile();
        const head = new Uint8Array(await file.slice(0, 2).arrayBuffer());
        files.push({ name: handle.name, size: file.size, jpeg: head[0] === 0xff && head[1] === 0xd8 });
      }
      return files.sort((a, b) => a.name.localeCompare(b.name));
    });
  let downloads = 0;
  page.on("download", () => downloads++);

  const exportToFolder = async () => {
    await page.keyboard.press("Control+Shift+E");
    const dialog = page.getByRole("dialog", { name: /^Export/ });
    await expect(dialog).toBeVisible();
    await dialog.getByRole("button", { name: "Full size JPEG (sRGB)" }).click();
    await dialog.getByRole("radio", { name: "Choose folder…" }).click();
    await dialog.getByTestId("start-export").click();
    return dialog;
  };

  // Cancelling the picker keeps the dialog open and starts nothing.
  const dialog = await exportToFolder();
  await expect(dialog).toBeVisible();
  await expect(page.getByTestId("export-job")).toHaveCount(0);
  await dialog.getByTestId("start-export").click();
  await expect(dialog).toHaveCount(0);
  await expect(page.getByTestId("export-job").first()).toHaveAttribute("data-status", "done", { timeout: 60_000 });
  const first = await folder();
  expect(first.map((f) => f.name)).toEqual(["gradient-a.jpg", "gradient-b.jpg"]);
  expect(first.every((f) => f.jpeg && f.size > 1000)).toBe(true);

  // A second export into the same folder adds files beside the first ones.
  await page.getByTestId("export-queue").getByRole("button", { name: "Dismiss" }).first().click();
  await exportToFolder();
  await expect(page.getByTestId("export-job").first()).toHaveAttribute("data-status", "done", { timeout: 60_000 });
  const second = await folder();
  expect(second.map((f) => f.name)).toEqual(["gradient-a-2.jpg", "gradient-a.jpg", "gradient-b-2.jpg", "gradient-b.jpg"]);
  expect(second.find((f) => f.name === "gradient-a.jpg")!.size).toBe(first[0].size);
  expect(downloads).toBe(0);
});

test("a photo that cannot be written is listed with its error, leaves no file behind, and the others are still exported", async ({ page }) => {
  await importFiles(page, [JPEG_A, JPEG_B]);
  await page.getByTestId("photo-grid").locator("[data-photo-id]").first().click();
  await page.keyboard.press("Control+a");
  // A folder whose disk fills up while one of the files is written: the file is created, then
  // finishing it fails (as a full disk does).
  await page.evaluate(() => {
    (window as unknown as { showDirectoryPicker: () => Promise<unknown> }).showDirectoryPicker = async () => {
      const dir = await (await navigator.storage.getDirectory()).getDirectoryHandle("export-e2e-errors", { create: true });
      return {
        name: dir.name,
        removeEntry: (name: string) => dir.removeEntry(name),
        getFileHandle: async (name: string, options?: { create?: boolean }) => {
          const handle = await dir.getFileHandle(name, options);
          if (!options?.create || !name.startsWith("gradient-b")) return handle;
          return {
            name: handle.name,
            createWritable: async () => {
              const writable = await handle.createWritable();
              return {
                write: (data: Blob) => writable.write(data),
                abort: () => writable.abort(),
                close: () => Promise.reject(new DOMException("The disk is full.", "QuotaExceededError")),
              };
            },
          };
        },
      };
    };
  });
  await page.keyboard.press("Control+Shift+E");
  const dialog = page.getByRole("dialog", { name: /^Export/ });
  await dialog.getByRole("button", { name: "Full size JPEG (sRGB)" }).click();
  await dialog.getByRole("radio", { name: "Choose folder…" }).click();
  await dialog.getByTestId("start-export").click();
  const job = page.getByTestId("export-job").first();
  await expect(job).toHaveAttribute("data-status", "done", { timeout: 60_000 });
  await expect(job.getByRole("listitem")).toHaveText(["gradient-b.jpg: The disk is full."]);
  const written = await page.evaluate(async () => {
    const dir = await (await navigator.storage.getDirectory()).getDirectoryHandle("export-e2e-errors");
    const names: string[] = [];
    for await (const handle of (dir as unknown as { values(): AsyncIterable<FileSystemFileHandle> }).values()) names.push(handle.name);
    return names;
  });
  expect(written).toEqual(["gradient-a.jpg"]);
});

test("exports an 8-bit sRGB TIFF whose pixels match the unedited photo", async ({ page }) => {
  await importFiles(page, [JPEG_A]);
  await page.getByTestId("photo-grid").locator("[data-photo-id]").first().click();
  const tiff = await exportWith(page, async () => {
    await page.getByRole("button", { name: "Print TIFF 16-bit (Adobe RGB)" }).click();
    await page.getByRole("radio", { name: "8-bit" }).click();
    await page.getByLabel("Colour space").selectOption("srgb");
  });
  expect(tiff.name).toBe("gradient-a.tif");
  const meta = await exifr.parse(tiff.bytes, { icc: true, tiff: true });
  expect(Array.from(meta.BitsPerSample)).toEqual([8, 8, 8]);
  expect(meta.ProfileDescription).toBe("sRGB");
  const buffer = tiff.bytes.buffer.slice(tiff.bytes.byteOffset, tiff.bytes.byteOffset + tiff.bytes.byteLength) as ArrayBuffer;
  const [ifd] = UTIF.decode(buffer);
  UTIF.decodeImage(buffer, ifd);
  expect([ifd.width, ifd.height]).toEqual([1200, 800]);
  const samples = Buffer.from(ifd.data as Uint8Array);
  expect(samples.length).toBe(1200 * 800 * 3);
  // Compared with the original JPEG as the browser decodes it (no colour management: both sRGB).
  const diff = await page.evaluate(
    async ({ original, rgb }) => {
      const blob = new Blob([Uint8Array.from(atob(original), (c) => c.charCodeAt(0))], { type: "image/jpeg" });
      const bitmap = await createImageBitmap(blob, { colorSpaceConversion: "none" });
      const canvas = new OffscreenCanvas(bitmap.width, bitmap.height);
      const ctx = canvas.getContext("2d")!;
      ctx.drawImage(bitmap, 0, 0);
      const src = ctx.getImageData(0, 0, bitmap.width, bitmap.height).data;
      const out = Uint8Array.from(atob(rgb), (c) => c.charCodeAt(0));
      let sum = 0;
      let max = 0;
      for (let p = 0; p < src.length / 4; p++) {
        for (let c = 0; c < 3; c++) {
          const d = Math.abs(src[p * 4 + c] - out[p * 3 + c]);
          sum += d;
          max = Math.max(max, d);
        }
      }
      return { mean: sum / (out.length || 1), max };
    },
    { original: readFileSync(JPEG_A).toString("base64"), rgb: samples.toString("base64") },
  );
  expect(diff.max).toBeLessThanOrEqual(3);
  expect(diff.mean).toBeLessThan(0.6);
});
