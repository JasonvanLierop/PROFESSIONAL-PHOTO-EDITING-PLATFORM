import { beforeEach, describe, expect, it } from "vitest";
import { collectFromDataTransfer, collectFromFileList, combineSelections, emptySelection, MAX_FILES, PARALLEL_READS, selectionNotes } from "./collectFiles";

// Stand-ins for the browser's FileSystemEntry API, which a dropped folder is read through.
// Directories hand out their children in small batches, as Chromium does (100 at a time).
let opened = 0; // files read through file(), to check that what is not imported is never opened
let reading = 0; // reads in flight, and the most at once
let peak = 0;

beforeEach(() => {
  opened = 0;
  peak = 0;
});

function fileEntry(name: string, opts: { unreadable?: boolean; delay?: number } = {}): FileSystemEntry {
  return {
    isFile: true,
    isDirectory: false,
    name,
    file: (resolve: (f: File) => void, reject: (e: Error) => void) => {
      opened++;
      peak = Math.max(peak, ++reading);
      setTimeout(() => {
        reading--;
        if (opts.unreadable) reject(new Error("NotFoundError"));
        else resolve(new File(["x"], name));
      }, opts.delay);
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
      drop([dirEntry("Card", [fileEntry("a.jpg"), fileEntry("gone.jpg", { unreadable: true, delay: 20 }), fileEntry("b.jpg"), fileEntry("c.jpg")], { failAfter: 2 })]),
    );
    // The first batch (a, gone) reads; the folder's second batch fails, so b and c are never reached.
    // gone.jpg fails only after that, yet the list keeps the order of the walk.
    expect(result.files.map((f) => f.name)).toEqual(["Card/a.jpg"]);
    expect(result.unreadable).toEqual(["Card/gone.jpg", "Card/"]);
    expect(result.skipped).toEqual([]);
    expect(selectionNotes(result)).toEqual(["1 file could not be read", "1 folder could not be read completely"]);
  });

  it(`takes at most ${MAX_FILES} photos and lists the rest without opening them`, async () => {
    const many = Array.from({ length: MAX_FILES + 3 }, (_, i) => fileEntry(`img${i}.jpg`));
    // The text file goes first, so the limit falls inside a batch, while photos are still being read.
    const result = await collectFromDataTransfer(drop([dirEntry("Big", [fileEntry("readme.txt"), ...many], { batch: 100 })]));
    expect(result.files).toHaveLength(MAX_FILES);
    expect(opened).toBe(MAX_FILES);
    expect(result.overLimit).toEqual([`Big/img${MAX_FILES}.jpg`, `Big/img${MAX_FILES + 1}.jpg`, `Big/img${MAX_FILES + 2}.jpg`]);
    expect(result.skipped).toEqual(["Big/readme.txt"]);
    expect(selectionNotes(result)).toEqual(["1 other file ignored", "3 photos over the limit of 20,000 per import not added"]);
  });

  it("gives the place of a photo that cannot be read to the next one, also at the limit", async () => {
    // The last photo within the limit fails slowly: it is still being read when the walk reaches the next one.
    const last = MAX_FILES - 1;
    const many = Array.from({ length: MAX_FILES + 2 }, (_, i) => fileEntry(`img${i}.jpg`, i === last ? { unreadable: true, delay: 20 } : {}));
    const result = await collectFromDataTransfer(drop([dirEntry("Big", many, { batch: 100 })]));
    expect(result.files).toHaveLength(MAX_FILES);
    expect(result.files.at(-1)!.name).toBe(`Big/img${MAX_FILES}.jpg`);
    expect(result.unreadable).toEqual([`Big/img${last}.jpg`]);
    expect(result.overLimit).toEqual([`Big/img${MAX_FILES + 1}.jpg`]);
    expect(opened).toBe(MAX_FILES + 1);
  });

  it(`opens up to ${PARALLEL_READS} files at a time and keeps the walk order when they finish out of order`, async () => {
    const names = Array.from({ length: 3 * PARALLEL_READS }, (_, i) => `img${i}.jpg`);
    // Every third read is slower, so later files finish first.
    const slow = names.map((name, i) => fileEntry(name, { delay: i % 3 === 0 ? 5 : 0 }));
    const result = await collectFromDataTransfer(drop([dirEntry("Shoot", slow, { batch: 100 })]));
    expect(result.files.map((f) => f.name)).toEqual(names.map((name) => `Shoot/${name}`));
    expect(peak).toBe(PARALLEL_READS);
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
