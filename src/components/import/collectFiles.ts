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

export async function collectFromDataTransfer(dt: DataTransfer): Promise<CollectedFiles> {
  const entries = Array.from(dt.items)
    .map((item) => item.webkitGetAsEntry?.())
    .filter((e): e is FileSystemEntry => !!e);
  if (entries.length === 0) return collectFromFileList(dt.files);

  // Step 1: walk the folders in order (cheap) and note the photos to open, without opening them.
  // Names are decided first: files that are not imported are never opened.
  const out = emptySelection();
  const photos: { entry: FileSystemFileEntry; name: string }[] = [];
  // Folders that could not be listed completely, with how many photos the walk had met before.
  const unreadableFolders: { name: string; photosBefore: number }[] = [];
  const walk = async (entry: FileSystemEntry, path: string): Promise<void> => {
    const name = path ? `${path}/${entry.name}` : entry.name;
    if (entry.isFile) {
      if (accept(entry.name)) photos.push({ entry: entry as FileSystemFileEntry, name });
      else out.skipped.push(name);
      return;
    }
    if (entry.isDirectory) {
      const reader = (entry as FileSystemDirectoryEntry).createReader();
      // readEntries returns results in batches; call until it returns an empty batch.
      for (;;) {
        const batch = await new Promise<FileSystemEntry[]>((resolve, reject) => reader.readEntries(resolve, reject)).catch(() => undefined);
        if (!batch) {
          // The rest of this folder could not be listed.
          unreadableFolders.push({ name: `${name}/`, photosBefore: photos.length });
          break;
        }
        if (batch.length === 0) break;
        for (const child of batch) await walk(child, name);
      }
    }
  };
  for (const entry of entries) await walk(entry, "");

  // Step 2: open the photos, OPEN_AT_ONCE at a time, in order. A file that cannot be read
  // (removed meanwhile, no permission) is listed, not fatal, and does not count towards the limit.
  const opened = await openInOrder(photos.map((p) => p.entry));
  // Unreadable files and folders are listed in the order the walk met them, as before.
  const unreadable: { name: string; order: number }[] = unreadableFolders.map((f) => ({ name: f.name, order: f.photosBefore - 0.5 }));
  opened.forEach((file, i) => {
    if (file) out.files.push({ name: photos[i].name, blob: file });
    else unreadable.push({ name: photos[i].name, order: i });
  });
  out.unreadable = unreadable.sort((a, b) => a.order - b.order).map((u) => u.name);
  out.overLimit.push(...photos.slice(opened.length).map((p) => p.name));
  return out;
}

/** How many dropped files are opened at the same time. */
const OPEN_AT_ONCE = 32;

/**
 * Opens file entries in order with a bounded pool, and stops starting new ones once enough are
 * open or opening to reach MAX_FILES: so exactly the photos a one-by-one walk would take are
 * opened, and none beyond the limit. Element `i` is the File, or undefined when it could not be
 * read; entries past the end of the result were never opened (over the limit).
 */
async function openInOrder(entries: FileSystemFileEntry[]): Promise<(File | undefined)[]> {
  const files: (File | undefined)[] = [];
  let next = 0;
  let succeeded = 0;
  let inFlight = 0;
  await new Promise<void>((done) => {
    const launch = () => {
      while (inFlight < OPEN_AT_ONCE && next < entries.length && succeeded + inFlight < MAX_FILES) {
        const index = next++;
        inFlight++;
        new Promise<File>((resolve, reject) => entries[index].file(resolve, reject))
          .then((file) => {
            files[index] = file;
            succeeded++;
          })
          .catch(() => {
            files[index] = undefined;
          })
          .finally(() => {
            inFlight--;
            launch();
          });
      }
      if (inFlight === 0) done();
    };
    launch();
  });
  files.length = next;
  return files;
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
