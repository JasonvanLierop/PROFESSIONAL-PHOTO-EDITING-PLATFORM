"use client";

import { canRedo, canUndo } from "@/modules/develop";
import { useDevelop } from "@/state/developStore";
import { useView } from "@/state/viewStore";
import { useState } from "react";
import { BUILT_IN_WORKSPACES, visiblePanels } from "@/modules/workspace";
import { useActiveWorkspace, useWorkspaces } from "@/state/workspaceStore";
import { useWorkflows } from "@/state/workflowStore";
import { WorkspaceDialog } from "../workspace/WorkspaceDialog";
import { CloudButton } from "../cloud/CloudButton";
import { Button, IconButton } from "../ui/Button";
import { AboutButton } from "./AboutButton";
import { exportSelection } from "./photoActions";

/** Application bar: module switch, import, undo/redo and panel toggles. */
export function TopBar({ onImport, onHelp }: { onImport(): void; onHelp(): void }) {
  const activeModule = useView((s) => s.module);
  const workspace = useActiveWorkspace();
  // A column without panels for this module is not shown, so its toggle has nothing to do.
  const leftEmpty = visiblePanels(workspace, "left", activeModule).length === 0;
  const rightEmpty = visiblePanels(workspace, "right", activeModule).length === 0;
  const setModule = useView((s) => s.setModule);
  const activeId = useView((s) => s.activeId);
  const leftOpen = useView((s) => s.leftOpen);
  const rightOpen = useView((s) => s.rightOpen);
  const filmstripOpen = useView((s) => s.filmstripOpen);
  const togglePanel = useView((s) => s.togglePanel);
  const doc = useDevelop((s) => s.doc);
  const undo = useDevelop((s) => s.undo);
  const redo = useDevelop((s) => s.redo);
  const workspaceId = useWorkspaces((s) => s.activeId);
  const customWorkspaces = useWorkspaces((s) => s.custom);
  const applyWorkspace = useWorkspaces((s) => s.apply);
  const [customizing, setCustomizing] = useState(false);

  return (
    <header className="flex h-11 shrink-0 items-center gap-2 border-b border-line bg-panel px-3">
      <span className="mr-2 select-none text-xs font-semibold tracking-[0.18em] text-dim">PHOTO EDITING PLATFORM</span>
      <nav className="flex items-center gap-0.5 rounded bg-panel-2 p-0.5" aria-label="Modules">
        {(["library", "develop"] as const).map((m) => (
          <button
            key={m}
            type="button"
            aria-current={activeModule === m ? "page" : undefined}
            disabled={m === "develop" && !activeId}
            onClick={() => setModule(m)}
            className={`rounded px-3 py-1 text-xs capitalize disabled:opacity-40 ${activeModule === m ? "bg-panel-3 text-text" : "text-dim hover:text-text"}`}
            data-testid={`module-${m}`}
          >
            {m}
          </button>
        ))}
      </nav>
      <Button icon="import" onClick={onImport} data-testid="open-import">
        Import
      </Button>
      <Button icon="export" onClick={exportSelection} disabled={!activeId} data-testid="open-export" title="Export (Ctrl+Shift+E)">
        Export
      </Button>
      <Button icon="wand" onClick={() => useWorkflows.getState().openDialog()} data-testid="open-workflows">
        Workflows
      </Button>
      <div className="ml-auto flex items-center gap-0.5">
        {activeModule === "develop" && (
          <>
            <IconButton icon="undo" label="Undo (Ctrl+Z)" disabled={!doc || !canUndo(doc)} onClick={() => void undo()} />
            <IconButton icon="redo" label="Redo (Ctrl+Shift+Z)" disabled={!doc || !canRedo(doc)} onClick={() => void redo()} />
            <span className="mx-1 h-4 w-px bg-line" />
          </>
        )}
        <select
          className="input mr-1 h-7 w-40 py-0"
          aria-label="Workspace"
          value={workspaceId}
          onChange={(e) => {
            applyWorkspace(e.target.value);
            // Hand the keyboard back to the app: a focused select would swallow the shortcuts
            // (and arrow keys / letters would switch the workspace again).
            e.currentTarget.blur();
          }}
          data-testid="workspace-select"
        >
          <optgroup label="Workspaces">
            {BUILT_IN_WORKSPACES.map((w) => (
              <option key={w.id} value={w.id}>
                {w.name}
              </option>
            ))}
          </optgroup>
          {customWorkspaces.length > 0 && (
            <optgroup label="My workspaces">
              {customWorkspaces.map((w) => (
                <option key={w.id} value={w.id}>
                  {w.name}
                </option>
              ))}
            </optgroup>
          )}
        </select>
        <CloudButton />
        <AboutButton />
        <IconButton icon="settings" label="Customize workspace" onClick={() => setCustomizing(true)} />
        <IconButton icon="info" label="Keyboard shortcuts (?)" onClick={onHelp} />
        <IconButton icon="panelLeft" label="Left panel" active={leftOpen && !leftEmpty} disabled={leftEmpty} onClick={() => togglePanel("left")} />
        <IconButton icon="filmstrip" label="Filmstrip" active={filmstripOpen} onClick={() => togglePanel("filmstrip")} />
        <IconButton icon="panelRight" label="Right panel" active={rightOpen && !rightEmpty} disabled={rightEmpty} onClick={() => togglePanel("right")} />
      </div>
      {customizing && <WorkspaceDialog onClose={() => setCustomizing(false)} />}
    </header>
  );
}
