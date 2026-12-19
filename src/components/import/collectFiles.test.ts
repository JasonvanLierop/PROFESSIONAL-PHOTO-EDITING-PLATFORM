import { describe, expect, it } from "vitest";
import { collectFromDataTransfer, collectFromFileList, combineSelections, emptySelection, MAX_FILES, selectionNotes } from "./collectFiles";

// Stand-ins for the browser's FileSystemEntry API, which a dropped folder is read through.
// Directories hand out their children in small batches, as Chromium does (100 at a time).
let opened = 0; // files read through file(), to check that what is not imported is never opened
let openNow = 0; // file() calls still running
let mostOpenAtOnce = 0;

function fileEntry(name: string, opts: { unreadable?: boolean; delayMs?: number } = {}): FileSystemEntry {
  return {
    isFile: true,
    isDirectory: false,
    name,
    file: (resolve: (f: File) => void, reject: (e: Error) => void) => {
      opened++;
      openNow++;
      mostOpenAtOnce = Math.max(mostOpenAtOnce, openNow);
      setTimeout(() => {
        openNow--;
        if (opts.unreadable) reject(new Error("NotFoundError"));
        else resolve(new File(["x"], name));
      }, opts.delayMs ?? 0);
    },
  } as unknown as FileSystemEntry;
}

function dirEntry(name: string, children: FileSystemEntry[], opts: { batch?: number; failAfter?: number } = {}): FileSystemEntry {
  const batch = opts.batch ?? 2;
  return {
    isFile: false,
    isDirectory: true,
    name,
    createReader: () => {
      let next = 0;
      return {
        readEntries: (resolve: (e: FileSystemEntry[]) => void, reject: (e: Error) => void) =>
          setTimeout(() => {
            if (opts.failAfter !== undefined && next >= opts.failAfter) return reject(new Error("NotReadableError"));
            const part = children.slice(next, next + batch);
            next += part.length;
            resolve(part);
          }),
      };
    },
  } as unknown as FileSystemEntry;
}

function drop(entries: (FileSystemEntry | null)[], files: File[] = []): DataTransfer {
  return { items: entries.map((e) => ({ webkitGetAsEntry: () => e })), files } as unknown as DataTransfer;
}

describe("collectFromDataTransfer", () => {
  it("walks dropped folders recursively, across every batch, keeping relative paths", async () => {
    const trip = dirEntry("Trip", [
      fileEntry("a.jpg"),
      fileEntry("b.CR2"),
      fileEntry("notes.txt"),
      dirEntry("Day 2", [fileEntry("c.png"), fileEntry("clip.mov"), fileEntry("d.tif"), dirEntry("empty", [])]),
      fileEntry("e.nef"),
    ]);
    opened = 0;
    const result = await collectFromDataTransfer(drop([trip, fileEntry("loose.jpeg")]));
    expect(result.files.map((f) => f.name)).toEqual(["Trip/a.jpg", "Trip/b.CR2", "Trip/Day 2/c.png", "Trip/Day 2/d.tif", "Trip/e.nef", "loose.jpeg"]);
    expect(result.skipped).toEqual(["Trip/notes.txt", "Trip/Day 2/clip.mov"]);
    expect(result.files[0].blob).toBeInstanceOf(File);
    expect(opened).toBe(6); // the text file and the video were never opened
    expect(result.overLimit).toEqual([]);
    expect(result.unreadable).toEqual([]);
  });

  it("skips what cannot be read instead of failing the whole drop", async () => {
    const result = await collectFromDataTransfer(
      drop([dirEntry("Card", [fileEntry("a.jpg"), fileEntry("gone.jpg", { unreadable: true }), fileEntry("b.jpg"), fileEntry("c.jpg")], { failAfter: 2 })]),
    );
    // The first batch (a, gone) reads; the folder's second batch fails, so b and c are never reached.
    expect(result.files.map((f) => f.name)).toEqual(["Card/a.jpg"]);
    expect(result.unreadable).toEqual(["Card/gone.jpg", "Card/"]);
    expect(result.skipped).toEqual([]);
    expect(selectionNotes(result)).toEqual(["1 file could not be read", "1 folder could not be read completely"]);
  });

  it(`takes at most ${MAX_FILES} photos and lists the rest without opening them`, async () => {
    const many = Array.from({ length: MAX_FILES + 3 }, (_, i) => fileEntry(`img${i}.jpg`));
    opened = 0;
    const result = await collectFromDataTransfer(drop([dirEntry("Big", [...many, fileEntry("readme.txt")], { batch: 100 })]));
    expect(result.files).toHaveLength(MAX_FILES);
    expect(result.files[MAX_FILES - 1].name).toBe(`Big/img${MAX_FILES - 1}.jpg`);
    expect(opened).toBe(MAX_FILES);
    expect(result.overLimit).toEqual([`Big/img${MAX_FILES}.jpg`, `Big/img${MAX_FILES + 1}.jpg`, `Big/img${MAX_FILES + 2}.jpg`]);
    expect(result.skipped).toEqual(["Big/readme.txt"]);
    expect(selectionNotes(result)).toEqual(["1 other file ignored", "3 photos over the limit of 20,000 per import not added"]);
    // Files are opened in parallel: about 1 s here, where one at a time took over 20 s. The default
    // 5 s test timeout guards this, with room to spare on a busy machine.
  });

  it("opens several files at once but never more than the pool size", async () => {
    const many = Array.from({ length: 200 }, (_, i) => fileEntry(`img${i}.jpg`, { delayMs: 2 }));
    mostOpenAtOnce = 0;
    await collectFromDataTransfer(drop([dirEntry("Pool", many, { batch: 100 })]));
    expect(mostOpenAtOnce).toBeGreaterThan(1);
    expect(mostOpenAtOnce).toBeLessThanOrEqual(32);
  });

  it("keeps walk order when files open out of order", async () => {
    // Earlier files take longer, so they finish last.
    const files = Array.from({ length: 10 }, (_, i) => fileEntry(`f${i}.jpg`, { delayMs: 20 - 2 * i }));
    const result = await collectFromDataTransfer(drop([dirEntry("Slow", files, { batch: 3 })]));
    expect(result.files.map((f) => f.name)).toEqual(files.map((_, i) => `Slow/f${i}.jpg`));
  });

  it("lets an unreadable file free its place under the limit, like a one-by-one walk", async () => {
    const many = [
      fileEntry("gone.jpg", { unreadable: true }),
      ...Array.from({ length: MAX_FILES + 1 }, (_, i) => fileEntry(`img${i}.jpg`)),
    ];
    opened = 0;
    const result = await collectFromDataTransfer(drop([dirEntry("Card", many, { batch: 100 })]));
    expect(result.files).toHaveLength(MAX_FILES);
    expect(result.unreadable).toEqual(["Card/gone.jpg"]);
    expect(result.overLimit).toEqual([`Card/img${MAX_FILES}.jpg`]);
    expect(opened).toBe(MAX_FILES + 1); // the unreadable one plus the photos taken
  });

  it("lists unreadable files and folders in walk order", async () => {
    const result = await collectFromDataTransfer(
      drop([
        fileEntry("first.jpg", { unreadable: true, delayMs: 10 }),
        dirEntry("Broken", [fileEntry("a.jpg"), fileEntry("b.jpg")], { batch: 1, failAfter: 1 }),
        fileEntry("last.jpg", { unreadable: true }),
      ]),
    );
    expect(result.files.map((f) => f.name)).toEqual(["Broken/a.jpg"]);
    expect(result.unreadable).toEqual(["first.jpg", "Broken/", "last.jpg"]);
  });

  it("handles a drop of only empty folders and non-photos", async () => {
    opened = 0;
    const result = await collectFromDataTransfer(drop([dirEntry("Empty", []), fileEntry("notes.txt")]));
    expect(result).toEqual({ files: [], skipped: ["notes.txt"], overLimit: [], unreadable: [] });
    expect(opened).toBe(0);
  });

  it("falls back to the plain file list when the drop has no entries", async () => {
    const result = await collectFromDataTransfer(drop([null], [new File(["x"], "a.jpg"), new File(["x"], "b.doc")]));
    expect(result.files.map((f) => f.name)).toEqual(["a.jpg"]);
    expect(result.skipped).toEqual(["b.doc"]);
  });
});

describe("collectFromFileList", () => {
  it("keeps a picked folder's relative paths and ignores other files", () => {
    const withPath = (name: string, path: string) => Object.assign(new File(["x"], name), { webkitRelativePath: path });
    const result = collectFromFileList([withPath("a.jpg", "Shoot/a.jpg"), withPath("b.xmp", "Shoot/b.xmp"), new File(["x"], "c.arw")]);
    expect(result.files.map((f) => f.name)).toEqual(["Shoot/a.jpg", "c.arw"]);
    expect(result.skipped).toEqual(["Shoot/b.xmp"]);
  });
});

describe("combineSelections", () => {
  it("adds a second selection while keeping the limit over the whole", () => {
    const photos = (prefix: string, n: number) => Array.from({ length: n }, (_, i) => ({ name: `${prefix}${i}.jpg`, blob: new Blob() }));
    const first = { ...emptySelection(), files: photos("a", MAX_FILES - 1), skipped: ["a.txt"] };
    const second = { ...emptySelection(), files: photos("b", 3), unreadable: ["gone.jpg"], overLimit: ["c.jpg"] };
    const both = combineSelections(first, second);
    expect(both.files).toHaveLength(MAX_FILES);
    expect(both.files.at(-1)!.name).toBe("b0.jpg");
    expect(both.overLimit).toEqual(["b1.jpg", "b2.jpg", "c.jpg"]);
    expect(both.skipped).toEqual(["a.txt"]);
    expect(both.unreadable).toEqual(["gone.jpg"]);
    expect(selectionNotes(emptySelection())).toEqual([]);
  });
});
