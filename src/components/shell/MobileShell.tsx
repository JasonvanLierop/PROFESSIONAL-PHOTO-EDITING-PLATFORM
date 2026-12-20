"use client";

import { useState } from "react";
import { canRedo, canUndo } from "@/modules/develop";
import { useCatalog } from "@/state/catalogStore";
import { useDevelop } from "@/state/developStore";
import { useView } from "@/state/viewStore";
import { useWorkflows } from "@/state/workflowStore";
import { DevelopPanel } from "../develop/DevelopPanel";
import { HistoryPanel } from "../develop/HistoryPanel";
import { Viewport } from "../develop/Viewport";
import { FilterBar, filterActive } from "../library/FilterBar";
import { InfoPanel } from "../library/InfoPanel";
import { PhotoGrid } from "../library/PhotoGrid";
import { SourcesPanel } from "../library/SourcesPanel";
import { PresetPanel } from "../presets/PresetPanel";
import { IconButton } from "../ui/Button";
import { CloudButton } from "../cloud/CloudButton";
import { SectionScope } from "../ui/Section";
import { AboutButton } from "./AboutButton";
import { WorkflowRunner } from "../workflow/WorkflowRunner";
import { exportSelection } from "./photoActions";
import { Icon, type IconName } from "../ui/Icon";
import type { ShellProps } from "./AppShell";

type Sheet = "sources" | "filter" | "info" | "adjust" | "presets" | "history" | null;

/**
 * Phone layout: full-screen photo area, a bottom navigation bar and slide-up panels.
 * Library: tap selects, the Edit tab opens the selected photo. Develop: swipe for the
 * previous/next photo, pinch to zoom.
 */
export function MobileShell({ photos, stackSizes, onOpen, onImport, onStep }: ShellProps) {
  const activeModule = useView((s) => s.module);
  const setModule = useView((s) => s.setModule);
  const activeId = useView((s) => s.activeId);
  const selection = useView((s) => s.selection);
  const active = useCatalog((s) => s.photos.find((p) => p.id === activeId));
  const doc = useDevelop((s) => s.doc);
  const undo = useDevelop((s) => s.undo);
  const redo = useDevelop((s) => s.redo);
  const [sheet, setSheet] = useState<Sheet>(null);
  const filtered = useView((s) => filterActive(s.filter));
  const catalogEmpty = useCatalog((s) => s.photos.length === 0);
  const develop = activeModule === "develop";

  const tabs: Array<{ id: string; icon: IconName; label: string; onClick(): void; active: boolean; disabled?: boolean }> = develop
    ? [
        { id: "library", icon: "grid", label: "Library", onClick: () => (setSheet(null), setModule("library")), active: false },
        { id: "adjust", icon: "sliders", label: "Adjust", onClick: () => setSheet(sheet === "adjust" ? null : "adjust"), active: sheet === "adjust" },
        { id: "presets", icon: "preset", label: "Presets", onClick: () => setSheet(sheet === "presets" ? null : "presets"), active: sheet === "presets" },
        { id: "history", icon: "history", label: "History", onClick: () => setSheet(sheet === "history" ? null : "history"), active: sheet === "history" },
      ]
    : [
        { id: "sources", icon: "folder", label: "Sources", onClick: () => setSheet(sheet === "sources" ? null : "sources"), active: sheet === "sources" },
        { id: "info", icon: "info", label: "Info", onClick: () => setSheet(sheet === "info" ? null : "info"), active: sheet === "info", disabled: !active },
        { id: "edit", icon: "sliders", label: "Edit", onClick: () => active && (setSheet(null), onOpen(active)), active: false, disabled: !active },
        { id: "import", icon: "import", label: "Import", onClick: onImport, active: false },
      ];

  return (
    <SectionScope value="mobile">
      <div className="flex h-full flex-col" data-testid="mobile-shell">
        {/* The bars grow by the safe areas (notch, home indicator) rather than squeezing their content. */}
        <header className="flex h-[calc(3rem+env(safe-area-inset-top))] shrink-0 items-center gap-1 border-b border-line bg-panel pl-[max(0.5rem,env(safe-area-inset-left))] pr-[max(0.5rem,env(safe-area-inset-right))] pt-[env(safe-area-inset-top)]">
          {develop ? (
            <>
              <IconButton icon="chevronLeft" label="Previous photo" onClick={() => onStep(-1)} />
              <span className="min-w-0 flex-1 truncate text-center text-xs text-dim">{active?.fileName}</span>
              <IconButton icon="chevronRight" label="Next photo" onClick={() => onStep(1)} />
              <IconButton icon="undo" label="Undo" disabled={!doc || !canUndo(doc)} onClick={() => void undo()} />
              <IconButton icon="redo" label="Redo" disabled={!doc || !canRedo(doc)} onClick={() => void redo()} />
              <IconButton icon="export" label="Export" onClick={exportSelection} />
            </>
          ) : (
            <>
              <span className="flex-1 truncate text-xs font-semibold tracking-[0.18em] text-dim">LIBRARY</span>
              <span className="text-xs text-faint" data-testid="photo-count">
                {photos.length} photo{photos.length === 1 ? "" : "s"}
              </span>
              <IconButton
                icon="search"
                label={filtered ? "Search and filter (filters on)" : "Search and filter"}
                active={sheet === "filter" || filtered}
                onClick={() => setSheet(sheet === "filter" ? null : "filter")}
              />
              <IconButton icon="export" label="Export" disabled={!activeId} onClick={exportSelection} />
              <IconButton icon="wand" label="Workflows" onClick={() => useWorkflows.getState().openDialog()} />
              <CloudButton />
              <AboutButton />
            </>
          )}
        </header>
        <WorkflowRunner docked />

        <main className="relative min-h-0 flex-1">
          {develop ? (
            <Viewport onSwipe={onStep} />
          ) : photos.length === 0 ? (
            <div className="flex h-full items-center justify-center p-6 text-center text-sm text-dim">
              {!catalogEmpty && filtered ? "No photos match the filters." : "No photos here yet. Tap Import to add photos."}
            </div>
          ) : (
            <PhotoGrid photos={photos} stackSizes={stackSizes} onOpen={onOpen} />
          )}
          {sheet && (
            <>
              <button type="button" aria-label="Close panel" className="absolute inset-0 z-10 bg-black/40" onClick={() => setSheet(null)} />
              <section
                className="absolute inset-x-0 bottom-0 z-20 max-h-[65%] overflow-y-auto rounded-t-xl border-t border-line bg-panel pl-[env(safe-area-inset-left)] pr-[env(safe-area-inset-right)] shadow-2xl motion-safe:animate-[sheet-up_160ms_ease-out]"
                aria-label={sheet}
                data-testid="mobile-sheet"
              >
                <div className="sticky top-0 z-10 flex justify-center bg-panel py-1.5">
                  <span className="h-1 w-10 rounded-full bg-line-strong" />
                </div>
                {sheet === "sources" && <SourcesPanel />}
                {sheet === "filter" && <FilterBar count={photos.length} phone />}
                {sheet === "info" && <InfoPanel photo={active} selection={selection} />}
                {sheet === "adjust" && <DevelopPanel />}
                {sheet === "presets" && <PresetPanel />}
                {sheet === "history" && <HistoryPanel />}
              </section>
            </>
          )}
        </main>

        <nav className="flex h-[calc(3.5rem+env(safe-area-inset-bottom))] shrink-0 border-t border-line bg-panel pb-[env(safe-area-inset-bottom)] pl-[env(safe-area-inset-left)] pr-[env(safe-area-inset-right)]" aria-label="Main">
          {tabs.map((tab) => (
            <button
              key={tab.id}
              type="button"
              disabled={tab.disabled}
              onClick={tab.onClick}
              aria-pressed={tab.active}
              className={`flex flex-1 flex-col items-center justify-center gap-0.5 text-[10px] disabled:opacity-30 ${tab.active ? "text-accent" : "text-dim"}`}
              data-testid={`tab-${tab.id}`}
            >
              <Icon name={tab.icon} size={20} />
              {tab.label}
            </button>
          ))}
        </nav>
      </div>
    </SectionScope>
  );
}
