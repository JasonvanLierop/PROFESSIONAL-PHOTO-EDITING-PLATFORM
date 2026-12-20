"use client";

import { useCallback, useEffect, useRef, useState, type DragEvent } from "react";
import type { Photo } from "@/modules/catalog";
import { useCatalog } from "@/state/catalogStore";
import { useDevelop } from "@/state/developStore";
import { useVisiblePhotos } from "@/state/useVisiblePhotos";
import { useView } from "@/state/viewStore";
import { ImportDialog } from "../import/ImportDialog";
import { collectFromDataTransfer, type CollectedFiles } from "../import/collectFiles";
import { MOBILE_QUERY, useMediaQuery } from "../useMediaQuery";
import { DesktopShell } from "./DesktopShell";
import { MobileShell } from "./MobileShell";
import { ShortcutsDialog } from "./ShortcutsDialog";
import { ExportDialog } from "../export/ExportDialog";
import { RenameDialog, useRename } from "../library/RenameDialog";
import { HdrDialog } from "../library/HdrDialog";
import { PanoramaDialog } from "../library/PanoramaDialog";
import { useHdrDialog } from "@/state/hdrMerge";
import { usePanoramaDialog } from "@/state/panoramaMerge";
import { ExportQueue } from "../export/ExportQueue";
import { WorkflowDialog } from "../workflow/WorkflowDialog";
import { WorkflowRunner } from "../workflow/WorkflowRunner";
import { useUi } from "@/state/uiStore";
import { useWorkflows } from "@/state/workflowStore";
import { useExport } from "@/state/exportStore";
import { useShortcuts } from "./useShortcuts";
import { labelPhotos } from "@/state/labeling";

export interface ShellProps {
  photos: Photo[];
  stackSizes: Map<string, number>;
  onOpen(photo: Photo): void;
  onImport(): void;
  /** Moves the active photo through the visible list (-1 previous, +1 next). */
  onStep(direction: -1 | 1): void;
  onHelp(): void;
}

/**
 * Root of the application: loads the catalog, keeps the Develop module in sync with the
 * active photo, installs shortcuts and drag-and-drop import, and picks the desktop or
 * mobile layout.
 */
export function AppShell() {
  const status = useCatalog((s) => s.status);
  const error = useCatalog((s) => s.error);
  const allPhotos = useCatalog((s) => s.photos);
  const activeModule = useView((s) => s.module);
  const activeId = useView((s) => s.activeId);
  const mobile = useMediaQuery(MOBILE_QUERY);
  const { photos, stackSizes } = useVisiblePhotos();
  /** `undefined` = closed; otherwise the dialog is open (optionally pre-filled by a drop). */
  const exportIds = useExport((s) => s.dialogPhotoIds);
  const closeExport = useExport((s) => s.closeDialog);
  const renameIds = useRename((s) => s.photoIds);
  const hdrIds = useHdrDialog((s) => s.photoIds);
  const panoramaIds = usePanoramaDialog((s) => s.photoIds);
  const [importing, setImporting] = useState<CollectedFiles | null | undefined>(undefined);
  const [dropping, setDropping] = useState(false);
  const [showShortcuts, setShowShortcuts] = useState(false);

  useEffect(() => {
    void useCatalog.getState().load();
  }, []);
  // New photos (imports, copies) are labelled for search in the background.
  useEffect(() => {
    if (status === "ready") labelPhotos();
  }, [status, allPhotos]);
  // Workflow import steps ask for the import dialog through the UI store.
  useEffect(() => useUi.subscribe((s, prev) => s.importRequests !== prev.importRequests && setImporting(null)), []);
  const workflowDialogOpen = useWorkflows((s) => s.dialogOpen);

  // Develop always shows the active photo; leave Develop when it disappears (e.g. trashed).
  const activePhoto = allPhotos.find((p) => p.id === activeId && !p.deletedAt);
  useEffect(() => {
    if (activeModule !== "develop") return;
    if (activePhoto) void useDevelop.getState().open(activePhoto);
    else if (status === "ready") {
      useDevelop.getState().close();
      useView.getState().setModule("library");
    }
  }, [activeModule, activePhoto, status]);

  const onOpen = useCallback((photo: Photo) => {
    useView.getState().select(photo.id, "replace");
    useView.getState().setModule("develop");
  }, []);
  const onImport = useCallback(() => setImporting(null), []);
  const onStep = useCallback(
    (direction: -1 | 1) => {
      if (photos.length === 0) return;
      const index = photos.findIndex((p) => p.id === useView.getState().activeId);
      const next = photos[Math.min(photos.length - 1, Math.max(0, index + direction))];
      if (next) useView.getState().select(next.id, "replace");
    },
    [photos],
  );
  const onHelp = useCallback(() => setShowShortcuts(true), []);
  useShortcuts(photos, onOpen, onHelp);

  const hasFiles = (e: DragEvent) => e.dataTransfer.types.includes("Files");
  /** While a modal dialog is open (its backdrop covers the app), drops belong to that dialog. */
  const inDialog = () => document.querySelector('[aria-modal="true"]') !== null;
  // dragenter/dragleave fire for every child element; a counter tells when the drag left the app.
  const dragDepth = useRef(0);
  const onDrop = async (e: DragEvent) => {
    if (!hasFiles(e)) return;
    // Always prevent the browser default, which would open the file and leave the app.
    e.preventDefault();
    dragDepth.current = 0;
    setDropping(false);
    if (importing !== undefined || inDialog()) return; // dialogs handle drops on their own drop zones
    setImporting(await collectFromDataTransfer(e.dataTransfer));
  };

  if (status === "idle" || status === "loading") {
    return <div className="flex h-full items-center justify-center text-sm text-dim">Opening catalog…</div>;
  }
  if (status === "error") {
    return (
      <div className="flex h-full flex-col items-center justify-center gap-2 p-6 text-center" role="alert">
        <p className="text-sm text-danger">The catalog could not be opened.</p>
        <p className="max-w-md text-xs text-dim">{error}</p>
        <p className="max-w-md text-xs text-faint">This app stores your catalog in the browser (IndexedDB). Private browsing modes may block it.</p>
      </div>
    );
  }

  const props: ShellProps = { photos, stackSizes, onOpen, onImport, onStep, onHelp };
  return (
    <div
      className="relative h-full"
      onDragEnter={(e) => {
        if (!hasFiles(e)) return;
        dragDepth.current++;
        setDropping(importing === undefined && !inDialog());
      }}
      onDragOver={(e) => {
        if (hasFiles(e)) e.preventDefault();
      }}
      onDragLeave={(e) => {
        if (!hasFiles(e)) return;
        dragDepth.current = Math.max(0, dragDepth.current - 1);
        if (dragDepth.current === 0) setDropping(false);
      }}
      onDropCapture={() => {
        // A drop ends the drag even when a dialog's drop zone stops it from bubbling here.
        dragDepth.current = 0;
        setDropping(false);
      }}
      onDrop={onDrop}
    >
      {mobile ? <MobileShell {...props} /> : <DesktopShell {...props} />}
      {dropping && (
        <div className="pointer-events-none absolute inset-0 z-40 flex items-center justify-center border-2 border-dashed border-accent bg-black/50 text-sm">
          Drop photos or folders to import
        </div>
      )}
      {showShortcuts && <ShortcutsDialog onClose={() => setShowShortcuts(false)} />}
      {importing !== undefined && <ImportDialog initial={importing ?? undefined} onClose={() => setImporting(undefined)} />}
      {exportIds && <ExportDialog photoIds={exportIds} onClose={closeExport} />}
      {renameIds && <RenameDialog photoIds={inShownOrder(renameIds, photos)} onClose={() => useRename.getState().close()} />}
      {hdrIds && <HdrDialog photoIds={inShownOrder(hdrIds, photos)} onClose={() => useHdrDialog.getState().close()} />}
      {panoramaIds && (
        <PanoramaDialog photoIds={inShownOrder(panoramaIds, photos)} onClose={() => usePanoramaDialog.getState().close()} />
      )}
      <ExportQueue />
      {workflowDialogOpen && <WorkflowDialog visiblePhotoIds={photos.map((p) => p.id)} onClose={() => useWorkflows.getState().closeDialog()} />}
      {!mobile && <WorkflowRunner />}
    </div>
  );
}

/** `ids` in the order the photos are shown (ids that are not shown go last). */
function inShownOrder(ids: string[], shown: readonly { id: string }[]): string[] {
  const index = new Map(shown.map((p, i) => [p.id, i]));
  return [...ids].sort((a, b) => (index.get(a) ?? Infinity) - (index.get(b) ?? Infinity));
}
