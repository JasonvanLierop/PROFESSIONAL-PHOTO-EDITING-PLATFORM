"use client";

import { create } from "zustand";
import { deepEqual } from "@/lib/deepEqual";
import { analyzeImage, type AutoAnalysis } from "@/modules/develop";
import { editDocument as edits } from "@/modules/develop";
import type { EditDocument } from "@/modules/develop";
import type { Histogram } from "@/modules/develop";
import type { FloatImage } from "@/modules/develop";
import type { RenderContext } from "@/modules/develop";
import {
  cloneSettings,
  copyGroups,
  defaultSettingsFor,
  setPath,
  type DevelopSettings,
  type SettingsGroupId,
} from "@/modules/develop";
import { getEdit } from "@/modules/catalog";
import { loadOriginal } from "./originals";
import { developsAsRaw, type Photo } from "@/modules/catalog";
import { decodeForDevelop, DEVELOP_PREVIEW_SIZE } from "@/modules/import";
import { applyPreset } from "@/modules/presets";
import { mergeEditDocuments } from "@/modules/sync";
import { createId } from "@/lib/id";
import type { NativePhoto } from "@/lib/nativeEngine";
import type { Preset } from "@/modules/presets";
import { useCatalog } from "./catalogStore";
import { getDb } from "./db";

export interface DevelopSource {
  image: FloatImage;
  fullWidth: number;
  fullHeight: number;
  isRaw: boolean;
  /** The same photo kept by the native engine, which can render the preview (app, RAW only). */
  native?: NativePhoto;
}

/**
 * The photo currently open in Develop. `settings` is the live state (it changes while a
 * slider is dragged); `doc` holds the committed history. `commit` turns the live state into
 * a history step and saves it.
 */
interface DevelopState {
  photo: Photo | null;
  status: "idle" | "loading" | "ready" | "error";
  error?: string;
  doc: EditDocument | null;
  settings: DevelopSettings | null;
  source: DevelopSource | null;
  analysis: AutoAnalysis | null;
  histogram: Histogram | null;
  /**
   * A look shown on the photo without changing anything (preset hover). Kept apart from
   * `settings`, so edits and commits never pick it up.
   */
  preview: { label: string; settings: DevelopSettings } | null;
  /** Set when an edit could not be written to the catalog (e.g. storage quota exceeded). */
  saveError: string | null;
  /** Settings copied with "Copy settings", for paste/sync; `sourceId` is the photo they came from. */
  clipboard: { settings: DevelopSettings; groups: SettingsGroupId[]; sourceId: string } | null;

  open(photo: Photo): Promise<void>;
  close(): void;
  /** Live change (no history entry yet). */
  change(path: string, value: unknown): void;
  /** Records the live state as a history step. */
  commit(label: string): Promise<void>;
  /** Replaces the settings and records a history step in one go. */
  apply(settings: DevelopSettings, label: string): Promise<void>;
  undo(): Promise<void>;
  redo(): Promise<void>;
  goToHistory(index: number): Promise<void>;
  reset(): Promise<void>;
  applyPreset(preset: Preset, amount?: number): Promise<void>;
  autoTone(): Promise<void>;
  addSnapshot(name: string): Promise<void>;
  restoreSnapshot(id: string): Promise<void>;
  deleteSnapshot(id: string): Promise<void>;
  copySettings(groups: SettingsGroupId[]): void;
  setHistogram(histogram: Histogram | null): void;
  setPreview(preview: { label: string; settings: DevelopSettings } | null): void;
  renderContext(srcWidth: number, srcHeight: number): RenderContext | null;
  /**
   * After a sync: shows the open photo's stored edit when sync replaced it and nothing is being
   * changed here. An edit in progress keeps its place; its next save merges (see `save`).
   */
  reloadEdit(): Promise<void>;
}

/** Guards against a slow decode of photo A finishing after photo B was opened. */
let openToken = 0;

/** Name of the snapshot that keeps a synced edit Develop's own edit replaced (see `save`). */
export const SYNCED_SNAPSHOT_NAME = "Version from another device (sync)";

/**
 * The edit document of the photo open in Develop as Develop last read or wrote it (for
 * `reloadEdit`: a stored document that differs was written by sync).
 */
let known: { photoId: string; doc: EditDocument | undefined } | null = null;

/**
 * Where each of Develop's in-memory documents came from: the document it was derived from
 * (`parentOf`), and whether a save of it failed (`notStored`). A new photo's first document is
 * not stored either, but as a base it merges like nothing stored (default settings, no snapshots). A save compares what is stored with what its document
 * was derived from, when it runs, so a quick series of commits never looks like a change by sync.
 */
const parentOf = new WeakMap<EditDocument, EditDocument>();
const notStored = new WeakSet<EditDocument>();

/** Saves run one after another, so each compares with what the previous one wrote. */
let saving: Promise<unknown> = Promise.resolve();

/** Runs `task` after the saves queued before it, and keeps later saves after it. */
function queued<T>(task: () => Promise<T>): Promise<T> {
  const run = saving.then(task);
  saving = run.catch(() => undefined);
  return run;
}

/** Records that `doc` was made from `parent` (an in-memory document of the open photo). */
function derive(doc: EditDocument, parent: EditDocument | null | undefined): EditDocument {
  if (parent && parent !== doc) parentOf.set(doc, parent);
  return doc;
}

/** The stored document `doc` was made from, if known: its nearest ancestor that was saved. */
function storedBasis(doc: EditDocument): { doc: EditDocument | undefined } | undefined {
  let parent = parentOf.get(doc);
  while (parent && notStored.has(parent)) parent = parentOf.get(parent);
  return parent ? { doc: parent } : undefined;
}

/**
 * Stores an edit document and returns what was stored. For a document Develop derived from
 * another (see `derive`): if the stored document is no longer the one it was made from, someone
 * else wrote it (sync), and the two are merged: `doc` wins, the stored version's own snapshots
 * are kept and its settings become a snapshot when they differ, so neither edit is lost.
 */
async function save(doc: EditDocument, photo: Photo): Promise<EditDocument> {
  return queued(async () => {
    const basis = storedBasis(doc);
    const db = await getDb();
    const tx = db.transaction("edits", "readwrite");
    const raw = await tx.store.get(photo.id);
    const current = raw ? edits.migrateEditDocument(raw) : undefined;
    const next =
      basis && current && !deepEqual(current, basis.doc)
        ? mergeEditDocuments(basis.doc, current, doc, Date.now(), createId, SYNCED_SNAPSHOT_NAME).value
        : doc;
    try {
      await tx.store.put(next);
      await tx.done;
    } catch (error) {
      notStored.add(doc);
      throw error;
    }
    if (known?.photoId === photo.id) known = { photoId: photo.id, doc: next };
    useCatalog.getState().markEdited(photo.id, edits.isEdited(next, developsAsRaw(photo)));
    return next;
  });
}

export const useDevelop = create<DevelopState>((set, get) => {
  /** Saves a new document state and mirrors it into the live settings. */
  async function store(doc: EditDocument): Promise<void> {
    const photo = get().photo;
    if (!photo) return;
    derive(doc, get().doc);
    set({ doc, settings: cloneSettings(doc.settings), preview: null });
    try {
      const stored = await save(doc, photo);
      if (get().saveError) set({ saveError: null });
      // Merged with a synced version: show the result, unless the user has moved on.
      if (stored !== doc && get().doc === doc) set({ doc: stored, settings: cloneSettings(stored.settings) });
    } catch (error) {
      // The edit stays on screen; the user is told it is not stored.
      set({ saveError: (error as Error).message || String(error) });
    }
  }

  return {
    photo: null,
    status: "idle",
    doc: null,
    settings: null,
    source: null,
    analysis: null,
    histogram: null,
    preview: null,
    saveError: null,
    clipboard: null,

    async open(photo) {
      if (get().photo?.id === photo.id && get().status !== "error") return;
      const token = ++openToken;
      set({ photo, status: "loading", error: undefined, doc: null, settings: null, source: null, analysis: null, histogram: null, preview: null, saveError: null });
      try {
        const db = await getDb();
        // Read after pending saves (a save of this photo from before it was closed included).
        const stored = await queued(() => getEdit(db, photo.id));
        const doc = stored ?? edits.createEditDocument(photo.id, developsAsRaw(photo));
        if (token !== openToken) return;
        known = { photoId: photo.id, doc: stored };
        set({ doc, settings: cloneSettings(doc.settings) });

        const original = await loadOriginal(photo);
        if (!original) throw new Error("The original file of this photo is missing from the catalog.");
        const decoded = await decodeForDevelop(original, photo.kind, DEVELOP_PREVIEW_SIZE, { keepForPreview: true });
        if (token !== openToken) return;
        const analysis = analyzeImage(decoded.image);
        if (token !== openToken) return;
        set({
          status: "ready",
          analysis,
          source: {
            image: decoded.image,
            // The catalog stores the exact developed size; the decoder's value is a fallback.
            fullWidth: photo.width || decoded.fullWidth,
            fullHeight: photo.height || decoded.fullHeight,
            isRaw: developsAsRaw(photo),
            native: decoded.native,
          },
        });
      } catch (error) {
        if (token === openToken) set({ status: "error", error: (error as Error).message || String(error) });
      }
    },

    close() {
      openToken++;
      known = null;
      set({ photo: null, status: "idle", doc: null, settings: null, source: null, analysis: null, histogram: null, preview: null, saveError: null });
    },

    change(path, value) {
      const settings = get().settings;
      if (!settings) return;
      const next = cloneSettings(settings);
      setPath(next, path, value);
      set({ settings: next });
    },

    async commit(label) {
      const { doc, settings } = get();
      // A click without a change (or a key press at a slider's limit) adds no history step.
      if (!doc || !settings || deepEqual(settings, doc.settings)) return;
      await store(edits.commitEdit(doc, settings, label));
    },

    async apply(settings, label) {
      const doc = get().doc;
      if (!doc || deepEqual(settings, doc.settings)) return;
      await store(edits.commitEdit(doc, settings, label));
    },

    async undo() {
      const doc = get().doc;
      if (doc && edits.canUndo(doc)) await store(edits.undo(doc));
    },

    async redo() {
      const doc = get().doc;
      if (doc && edits.canRedo(doc)) await store(edits.redo(doc));
    },

    async goToHistory(index) {
      const doc = get().doc;
      if (doc) await store(edits.goToHistory(doc, index));
    },

    async reset() {
      const photo = get().photo;
      if (photo) await get().apply(defaultSettingsFor(developsAsRaw(photo)), "Reset");
    },

    async applyPreset(preset, amount = 1) {
      const { settings, analysis } = get();
      if (!settings) return;
      const label = amount === 1 ? `Preset: ${preset.name}` : `Preset: ${preset.name} (${Math.round(amount * 100)} %)`;
      await get().apply(applyPreset(settings, preset, amount, analysis ?? undefined), label);
    },

    async autoTone() {
      const { settings, analysis } = get();
      if (!settings || !analysis) return;
      const next = cloneSettings(settings);
      Object.assign(next.light, analysis.tone);
      await get().apply(next, "Auto tone");
    },

    async addSnapshot(name) {
      const doc = get().doc;
      if (doc) await store(edits.addSnapshot(doc, name));
    },

    async restoreSnapshot(id) {
      const doc = get().doc;
      if (doc) await store(edits.restoreSnapshot(doc, id));
    },

    async deleteSnapshot(id) {
      const doc = get().doc;
      if (doc) await store(edits.deleteSnapshot(doc, id));
    },

    copySettings(groups) {
      const { settings, photo } = get();
      if (settings && photo) set({ clipboard: { settings: cloneSettings(settings), groups, sourceId: photo.id } });
    },

    setHistogram(histogram) {
      set({ histogram });
    },

    setPreview(preview) {
      set({ preview });
    },

    async reloadEdit() {
      await queued(async () => {
        const photo = get().photo;
        if (!photo || known?.photoId !== photo.id) return;
        const stored = await getEdit(await getDb(), photo.id);
        if (!stored || deepEqual(stored, known.doc) || get().photo?.id !== photo.id) return;
        const { doc, settings } = get();
        // Unchanged here: the document is what Develop last read or wrote (none yet: not saved).
        const untouched = doc && settings && deepEqual(settings, doc.settings) && (known.doc === undefined || deepEqual(doc, known.doc));
        if (!untouched) return;
        known = { photoId: photo.id, doc: stored };
        set({ doc: stored, settings: cloneSettings(stored.settings), preview: null });
      });
    },

    renderContext(srcWidth, srcHeight) {
      const { source, analysis } = get();
      if (!source) return null;
      return {
        isRaw: source.isRaw,
        srcWidth,
        srcHeight,
        fullWidth: source.fullWidth,
        fullHeight: source.fullHeight,
        autoWhiteBalance: analysis?.whiteBalance,
        autoCa: analysis?.lateralCa,
      };
    },
  };
});

/**
 * The document a change to a photo outside Develop starts from: the open photo's in-memory one
 * (a commit of it may still be saving), otherwise the stored one (or a new one). Changes made
 * from it are `derive`d from it, so their save merges with anything written meanwhile.
 */
async function currentDocument(db: Awaited<ReturnType<typeof getDb>>, photo: Photo): Promise<EditDocument> {
  const open = useDevelop.getState();
  if (open.photo?.id === photo.id && open.doc) return open.doc;
  return (await getEdit(db, photo.id)) ?? edits.createEditDocument(photo.id, developsAsRaw(photo));
}

/**
 * Pastes copied settings onto other photos (batch sync). Works directly on the catalog, so it
 * does not need the photos to be open. Returns the number of photos changed.
 */
export async function pasteSettings(photoIds: string[]): Promise<number> {
  const clipboard = useDevelop.getState().clipboard;
  if (!clipboard) return 0;
  // Pasting onto the photo the settings came from would only add a no-op history step.
  photoIds = photoIds.filter((id) => id !== clipboard.sourceId);
  const db = await getDb();
  const photos = useCatalog.getState().photos;
  let changed = 0;
  for (const id of photoIds) {
    const photo = photos.find((p) => p.id === id);
    if (!photo) continue;
    const doc = await currentDocument(db, photo);
    const pasted = edits.commitEdit(doc, copyGroups(clipboard.settings, doc.settings, clipboard.groups), "Paste settings");
    const next = await save(derive(pasted, doc), photo);
    changed++;
    // Keep the open photo in sync when it is one of the targets, unless Develop committed
    // since: that commit's save merges this paste in and shows the result.
    if (useDevelop.getState().doc === doc) useDevelop.setState({ doc: next, settings: cloneSettings(next.settings) });
  }
  return changed;
}

/**
 * Applies a develop preset to photos without opening them (batch, workflows). Presets with
 * Auto Tone need the image statistics, so those photos are decoded for the analysis first.
 * Returns the number of photos changed.
 */
export async function applyPresetToPhotos(photoIds: string[], preset: Preset, amount = 1): Promise<number> {
  const db = await getDb();
  const photos = useCatalog.getState().photos;
  let changed = 0;
  for (const id of photoIds) {
    const photo = photos.find((p) => p.id === id);
    if (!photo) continue;
    try {
      let analysis: AutoAnalysis | undefined;
      if (preset.adaptive?.autoTone) {
        const original = await loadOriginal(photo);
        if (!original) throw new Error(`The original file of ${photo.fileName} is missing.`);
        analysis = analyzeImage((await decodeForDevelop(original, photo.kind, DEVELOP_PREVIEW_SIZE)).image);
      }
      // Read last, after the analysis: the photo open in Develop starts from its in-memory
      // document (a commit of it may still be saving), any other from the stored one. The save
      // merges if the document changed since (see `save`), so no edit is lost.
      const doc = await currentDocument(db, photo);
      const settings = applyPreset(doc.settings, preset, amount, analysis);
      if (deepEqual(settings, doc.settings)) continue;
      const label = amount === 1 ? `Preset: ${preset.name}` : `Preset: ${preset.name} (${Math.round(amount * 100)} %)`;
      const next = await save(derive(edits.commitEdit(doc, settings, label), doc), photo);
      changed++;
      // Keep the open photo in sync when it is one of the targets, unless Develop committed
      // since: that commit's save merges this preset in and shows the result.
      if (useDevelop.getState().doc === doc) useDevelop.setState({ doc: next, settings: cloneSettings(next.settings), preview: null });
    } catch (error) {
      const done = changed > 0 ? ` (already applied to ${changed} photo${changed === 1 ? "" : "s"})` : "";
      throw new Error(`${(error as Error).message || String(error)}${done}`, { cause: error });
    }
  }
  return changed;
}
