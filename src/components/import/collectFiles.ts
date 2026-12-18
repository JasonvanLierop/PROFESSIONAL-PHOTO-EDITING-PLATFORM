import { extensionOf, SUPPORTED_EXTENSIONS } from "@/modules/import";
import type { ImportFile } from "@/modules/import";

/**
 * Turns a drop or picker selection into import files, walking dropped folders recursively.
 * What is not imported is listed by reason, so the dialog can say why:
 * - `skipped`: files without an image extension (a folder often holds sidecars, videos or documents);
 * - `overLimit`: images past MAX_FILES in one selection;
 * - `unreadable`: files that could not be read and folders that could not be listed (ending in "/").
 */
export interface CollectedFiles {
  files: ImportFile[];
  skipped: string[];
  overLimit: string[];
  unreadable: string[];
}

/** At most this many photos are taken from one selection. */
export const MAX_FILES = 20_000;

export function emptySelection(): CollectedFiles {
  return { files: [], skipped: [], overLimit: [], unreadable: [] };
}

/** Both selections together, keeping MAX_FILES over the whole. */
export function combineSelections(a: CollectedFiles, b: CollectedFiles): CollectedFiles {
  const room = Math.max(0, MAX_FILES - a.files.length);
  return {
    files: [...a.files, ...b.files.slice(0, room)],
    skipped: [...a.skipped, ...b.skipped],
    overLimit: [...a.overLimit, ...b.files.slice(room).map((f) => f.name), ...b.overLimit],
    unreadable: [...a.unreadable, ...b.unreadable],
  };
}

function accept(name: string): boolean {
  return SUPPORTED_EXTENSIONS.includes(extensionOf(name));
}

export function collectFromFileList(list: FileList | File[]): CollectedFiles {
  const out = emptySelection();
  for (const file of Array.from(list)) {
    const name = file.webkitRelativePath || file.name;
    if (!accept(file.name)) out.skipped.push(name);
    else if (out.files.length >= MAX_FILES) out.overLimit.push(name);
    else out.files.push({ name, blob: file });
  }
  return out;
}

/**
 * Files of a dropped folder that are opened at the same time. Each open is a round trip in the
 * browser; measured in Chromium, more than this at once gains little.
 */
export const PARALLEL_READS = 32;

export async function collectFromDataTransfer(dt: DataTransfer): Promise<CollectedFiles> {
  // The items can only be read during the drop event, so this must happen before the first await.
  const entries = Array.from(dt.items)
    .map((item) => item.webkitGetAsEntry?.())
    .filter((e): e is FileSystemEntry => !!e);
  if (entries.length === 0) return collectFromFileList(dt.files);

  // Folders are walked in order, one entry at a time, while up to PARALLEL_READS files are opened.
  // `found` keeps the opened files and the folders that could not be listed in walk order;
  // one without a blob could not be read.
  const out = emptySelection();
  const found: Promise<{ name: string; blob?: File }>[] = [];
  const reading = new Set<Promise<File | undefined>>();
  let taken = 0; // files opened successfully

  const open = async (entry: FileSystemFileEntry, name: string): Promise<void> => {
    // A file is opened only if it stays within MAX_FILES even when every read in flight succeeds.
    // Otherwise wait: a read that fails frees its place, so the outcome is the same as one by one.
    while (reading.size > 0 && (reading.size >= PARALLEL_READS || taken + reading.size >= MAX_FILES)) await Promise.race(reading);
    if (taken >= MAX_FILES) return void out.overLimit.push(name);
    // A file that cannot be read (removed meanwhile, no permission) is listed, not fatal.
    const read = new Promise<File>((resolve, reject) => entry.file(resolve, reject)).then(
      (file) => {
        taken++;
        return file;
      },
      () => undefined,
    );
    reading.add(read);
    void read.then(() => reading.delete(read));
    found.push(read.then((blob) => ({ name, blob })));
  };

  const walk = async (entry: FileSystemEntry, path: string): Promise<void> => {
    const name = path ? `${path}/${entry.name}` : entry.name;
    if (entry.isFile) {
      // Decided by name first: files that are not imported are never opened.
      if (!accept(entry.name)) return void out.skipped.push(name);
      return open(entry as FileSystemFileEntry, name);
    }
    if (entry.isDirectory) {
      const reader = (entry as FileSystemDirectoryEntry).createReader();
      // readEntries returns results in batches; call until it returns an empty batch.
      for (;;) {
        const batch = await new Promise<FileSystemEntry[]>((resolve, reject) => reader.readEntries(resolve, reject)).catch(() => undefined);
        if (!batch) {
          found.push(Promise.resolve({ name: `${name}/` })); // the rest of this folder could not be listed
          break;
        }
        if (batch.length === 0) break;
        for (const child of batch) await walk(child, name);
      }
    }
  };
  for (const entry of entries) await walk(entry, "");

  for (const { name, blob } of await Promise.all(found)) {
    if (blob) out.files.push({ name, blob });
    else out.unreadable.push(name);
  }
  return out;
}

/** What the dialog says about a selection, besides the photos it holds. */
export function selectionNotes(selection: CollectedFiles): string[] {
  const notes: string[] = [];
  const count = (n: number, one: string, many: string) => `${n} ${n === 1 ? one : many}`;
  if (selection.skipped.length > 0) notes.push(`${count(selection.skipped.length, "other file", "other files")} ignored`);
  if (selection.overLimit.length > 0) notes.push(`${count(selection.overLimit.length, "photo", "photos")} over the limit of ${MAX_FILES.toLocaleString("en-US")} per import not added`);
  const folders = selection.unreadable.filter((n) => n.endsWith("/")).length;
  const files = selection.unreadable.length - folders;
  if (files > 0) notes.push(`${count(files, "file", "files")} could not be read`);
  if (folders > 0) notes.push(`${count(folders, "folder", "folders")} could not be read completely`);
  return notes;
}
