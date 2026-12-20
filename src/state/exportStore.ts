"use client";

import { Zip, ZipPassThrough } from "fflate";
import { create } from "zustand";
import { createId } from "@/lib/id";
import { uniqueNames } from "@/lib/naming";
import { getEdit, getValue, setValue, updateValue } from "@/modules/catalog";
import { loadOriginal } from "./originals";
import { developsAsRaw, type Photo } from "@/modules/catalog";
import { defaultSettingsFor } from "@/modules/develop";
import { exportFileName, exportPhoto } from "@/modules/export";
import { normalizeExportSettings, type ExportPreset, type ExportSettings } from "@/modules/export";
import { downloadBlob } from "@/lib/download";
import { useCatalog } from "./catalogStore";
import { getDb } from "./db";

/**
 * Export queue. Jobs run one at a time, photo by photo, and can be cancelled. Files go to a
 * folder chosen with the File System Access API where the browser supports it, otherwise
 * to a download (one file, or a ZIP for several).
 */

const PRESETS_KEY = "export.presets";
const LAST_SETTINGS_KEY = "export.lastSettings";

export type ExportDestination = { kind: "download" } | { kind: "folder"; handle: FileSystemDirectoryHandle };

export interface ExportFailure {
  photoId: string;
  fileName: string;
  error: string;
}

export interface ExportJob {
  id: string;
  photoIds: string[];
  settings: ExportSettings;
  destinationLabel: string;
  status: "queued" | "running" | "done" | "cancelled" | "failed";
  done: number;
  failures: ExportFailure[];
  /** Set when the whole job failed (e.g. the ZIP could not be written). */
  error?: string;
}

interface ExportState {
  /** Photos the export dialog is open for, or null when it is closed. */
  dialogPhotoIds: string[] | null;
  jobs: ExportJob[];
  userPresets: ExportPreset[];
  lastSettings: ExportSettings | null;
  loaded: boolean;

  openDialog(photoIds: string[]): void;
  closeDialog(): void;
  load(): Promise<void>;
  savePreset(name: string, settings: ExportSettings): Promise<ExportPreset>;
  deletePreset(id: string): Promise<void>;
  start(photoIds: string[], settings: ExportSettings, destination: ExportDestination): string;
  cancel(jobId: string): void;
  dismiss(jobId: string): void;
}

const controllers = new Map<string, AbortController>();
const destinations = new Map<string, ExportDestination>();
/** Promise of the job running now; the next job waits for it. */
let queueTail: Promise<void> = Promise.resolve();

/** True when the browser can write into a folder the user picks (Chromium desktop). */
export function canExportToFolder(): boolean {
  return typeof window !== "undefined" && "showDirectoryPicker" in window;
}

/** A file name not yet used in the folder: "name.jpg", then "name-2.jpg", … */
async function freeName(dir: FileSystemDirectoryHandle, name: string): Promise<string> {
  const dot = name.lastIndexOf(".");
  const base = dot > 0 ? name.slice(0, dot) : name;
  const ext = dot > 0 ? name.slice(dot) : "";
  for (let n = 1; ; n++) {
    const candidate = n === 1 ? name : `${base}-${n}${ext}`;
    try {
      await dir.getFileHandle(candidate);
    } catch (error) {
      const kind = (error as DOMException).name;
      if (kind === "NotFoundError") return candidate;
      if (kind === "TypeMismatchError") continue; // a folder of that name
      throw error; // e.g. permission lost: reported for this photo
    }
  }
}

/**
 * Writes one file into the folder. When writing fails (a full disk, a lost permission), the file
 * that was started is removed again, so the folder never keeps an empty or partial file.
 */
async function writeToFolder(dir: FileSystemDirectoryHandle, name: string, blob: Blob): Promise<void> {
  const free = await freeName(dir, name);
  const handle = await dir.getFileHandle(free, { create: true });
  let writable: FileSystemWritableFileStream | undefined;
  try {
    writable = await handle.createWritable();
    await writable.write(blob);
    await writable.close();
  } catch (error) {
    await writable?.abort().catch(() => {});
    await dir.removeEntry(free).catch(() => {});
    throw error;
  }
}

/** The stored user presets as the dialog lists them (a stored value that is not a list counts as none). */
function userPresetsFrom(stored: ExportPreset[] | undefined): ExportPreset[] {
  return (Array.isArray(stored) ? stored : []).map((p) => ({ ...p, builtIn: false, settings: normalizeExportSettings(p.settings) }));
}

export const useExport = create<ExportState>((set, get) => {
  const update = (id: string, change: Partial<ExportJob> | ((job: ExportJob) => Partial<ExportJob>)) =>
    set((s) => ({ jobs: s.jobs.map((j) => (j.id === id ? { ...j, ...(typeof change === "function" ? change(j) : change) } : j)) }));

  async function run(jobId: string): Promise<void> {
    const job = get().jobs.find((j) => j.id === jobId);
    const controller = controllers.get(jobId);
    const destination = destinations.get(jobId);
    if (!job || !controller || !destination || controller.signal.aborted) return;
    update(jobId, { status: "running" });

    const db = await getDb();
    const byId = new Map(useCatalog.getState().photos.map((p) => [p.id, p]));
    const photos = job.photoIds.map((id) => byId.get(id)).filter((p): p is Photo => p !== undefined);
    const names = uniqueNames(photos.map((p, i) => exportFileName(p, job.settings, i + 1)));
    // Several downloaded files go into one ZIP, built as the photos are exported so each file
    // is held once (as ZIP output) instead of collected first. Images are already compressed:
    // entries are stored without deflating again.
    const zipped = destination.kind === "download" && photos.length > 1;
    const zipParts: Uint8Array[] = [];
    let zipError: Error | null = null;
    const zip = zipped
      ? new Zip((error, chunk) => {
          if (error) zipError = error;
          else zipParts.push(chunk);
        })
      : null;
    let written = 0;

    for (const [i, photo] of photos.entries()) {
      if (controller.signal.aborted) break;
      try {
        const original = await loadOriginal(photo);
        if (!original) throw new Error("The original file is missing from the catalog.");
        const develop = (await getEdit(db, photo.id))?.settings ?? defaultSettingsFor(developsAsRaw(photo));
        const file = await exportPhoto(photo, original, develop, job.settings, i + 1, { signal: controller.signal });
        if (destination.kind === "folder") await writeToFolder(destination.handle, names[i], file.blob);
        else if (!zip) downloadBlob(file.blob, names[i]);
        else {
          // Read first: an entry added to the ZIP must be completed before the next one.
          const bytes = new Uint8Array(await file.blob.arrayBuffer());
          const entry = new ZipPassThrough(names[i]);
          zip.add(entry);
          entry.push(bytes, true);
        }
        written++;
      } catch (error) {
        if (controller.signal.aborted) break;
        const message = (error as Error).message || String(error);
        update(jobId, (j) => ({ failures: [...j.failures, { photoId: photo.id, fileName: photo.fileName, error: message }] }));
      }
      update(jobId, { done: i + 1 });
    }

    if (controller.signal.aborted) {
      update(jobId, { status: "cancelled" });
      return;
    }
    if (zip && written > 0) {
      zip.end();
      const failure = zipError as Error | null;
      if (failure) {
        update(jobId, { status: "failed", error: failure.message || String(failure) });
        return;
      }
      downloadBlob(new Blob(zipParts as Uint8Array<ArrayBuffer>[], { type: "application/zip" }), `export-${new Date().toISOString().slice(0, 10)}.zip`);
    }
    update(jobId, (j) => ({ status: written === 0 && j.failures.length > 0 ? "failed" : "done" }));
  }

  return {
    dialogPhotoIds: null,
    jobs: [],
    userPresets: [],
    lastSettings: null,
    loaded: false,

    openDialog(photoIds) {
      if (photoIds.length === 0) return;
      // The dialog starts from the last used settings, so they must be loaded first.
      const loading = get().loaded ? Promise.resolve() : get().load();
      void loading.catch(() => undefined).then(() => set({ dialogPhotoIds: photoIds }));
    },
    closeDialog: () => set({ dialogPhotoIds: null }),

    async load() {
      const db = await getDb();
      const presets = await getValue<ExportPreset[]>(db, PRESETS_KEY);
      const last = await getValue<Partial<ExportSettings>>(db, LAST_SETTINGS_KEY);
      set({ userPresets: userPresetsFrom(presets), lastSettings: last ? normalizeExportSettings(last) : null, loaded: true });
    },

    // Presets sync between devices: change the stored list (it may hold presets a sync added
    // since it was loaded), never write the list this tab loaded back over it.
    async savePreset(name, settings) {
      const preset: ExportPreset = { id: createId(), name, settings: normalizeExportSettings(settings) };
      const stored = await updateValue<ExportPreset[]>(await getDb(), PRESETS_KEY, (current) => [...(Array.isArray(current) ? current : []), preset]);
      set({ userPresets: userPresetsFrom(stored) });
      return preset;
    },

    async deletePreset(id) {
      const stored = await updateValue<ExportPreset[]>(await getDb(), PRESETS_KEY, (current) => (Array.isArray(current) ? current : []).filter((p) => p.id !== id));
      set({ userPresets: userPresetsFrom(stored) });
    },

    start(photoIds, settings, destination) {
      const id = createId();
      const job: ExportJob = {
        id,
        photoIds,
        settings: normalizeExportSettings(settings),
        destinationLabel: destination.kind === "folder" ? destination.handle.name : "Downloads",
        status: "queued",
        done: 0,
        failures: [],
      };
      controllers.set(id, new AbortController());
      destinations.set(id, destination);
      set((s) => ({ jobs: [...s.jobs, job], lastSettings: job.settings }));
      void getDb().then((db) => setValue(db, LAST_SETTINGS_KEY, job.settings)).catch(() => undefined);
      queueTail = queueTail
        .then(() => run(id))
        .catch((error) => update(id, { status: "failed", error: (error as Error).message || String(error) }))
        .finally(() => {
          controllers.delete(id);
          destinations.delete(id);
        });
      return id;
    },

    cancel(jobId) {
      controllers.get(jobId)?.abort();
      const job = get().jobs.find((j) => j.id === jobId);
      if (job?.status === "queued") update(jobId, { status: "cancelled" });
    },

    dismiss(jobId) {
      set((s) => ({ jobs: s.jobs.filter((j) => j.id !== jobId || j.status === "running" || j.status === "queued") }));
    },
  };
});
