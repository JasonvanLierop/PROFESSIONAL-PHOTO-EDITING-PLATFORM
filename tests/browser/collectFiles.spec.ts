import { expect, test } from "@playwright/test";
import path from "node:path";
import { bundleEntry } from "./bundle";

type Collect = typeof import("../../src/components/import/collectFiles");
type RequestFileSystem = (type: number, size: number, ok: (fs: FileSystem) => void, fail: (error: DOMException) => void) => void;

/**
 * Playwright cannot drop a real folder, so the folder is made in Chromium's sandboxed file system,
 * whose entries are the same FileSystemEntry types a dropped folder is read through.
 */
test("a dropped folder is read through the browser's own FileSystemEntry API", async ({ page }) => {
  const script = await bundleEntry(path.resolve(__dirname, "../../src/components/import/collectFiles.ts"));
  // The sandboxed file system needs a secure origin, which a blank page does not have.
  await page.route("http://localhost/", (route) => route.fulfill({ contentType: "text/html", body: "<!doctype html><html><body></body></html>" }));
  await page.goto("http://localhost/");
  await page.addScriptTag({ content: script });

  const result = await page.evaluate(async () => {
    const request = (window as unknown as { webkitRequestFileSystem?: RequestFileSystem }).webkitRequestFileSystem;
    if (!request) return "This browser has no sandboxed file system";
    const fs = await new Promise<FileSystem>((resolve, reject) => request(0 /* TEMPORARY */, 1 << 20, resolve, reject));
    const folder = (parent: FileSystemDirectoryEntry, name: string) =>
      new Promise<FileSystemDirectoryEntry>((resolve, reject) => parent.getDirectory(name, { create: true }, (d) => resolve(d as FileSystemDirectoryEntry), reject));
    const file = (parent: FileSystemDirectoryEntry, name: string) => new Promise((resolve, reject) => parent.getFile(name, { create: true }, resolve, reject));

    // More photos than Chromium lists in one batch (100), a subfolder, and files that are not photos.
    const shoot = await folder(fs.root, "Shoot");
    for (let i = 0; i < 250; i++) await file(shoot, `img${i}.jpg`);
    await file(shoot, "notes.txt");
    const day2 = await folder(shoot, "Day 2");
    for (const name of ["a.CR2", "b.png", "clip.mov"]) await file(day2, name);

    const drop = { items: [{ webkitGetAsEntry: () => shoot }], files: [] } as unknown as DataTransfer;
    const { files, skipped, overLimit, unreadable } = await (window as unknown as { BrowserTest: Collect }).BrowserTest.collectFromDataTransfer(drop);
    return {
      names: files.map((f) => f.name),
      opened: files.every((f) => f.blob instanceof File && f.name.endsWith(`/${f.blob.name}`)),
      skipped,
      overLimit,
      unreadable,
    };
  });
  if (typeof result === "string") throw new Error(result);

  // The browser decides the listing order, so the names are compared sorted.
  const expected = [...Array.from({ length: 250 }, (_, i) => `Shoot/img${i}.jpg`), "Shoot/Day 2/a.CR2", "Shoot/Day 2/b.png"];
  expect(result.names.toSorted()).toEqual(expected.toSorted());
  expect(result.opened).toBe(true);
  expect(result.skipped.toSorted()).toEqual(["Shoot/Day 2/clip.mov", "Shoot/notes.txt"]);
  expect(result.overLimit).toEqual([]);
  expect(result.unreadable).toEqual([]);
});
