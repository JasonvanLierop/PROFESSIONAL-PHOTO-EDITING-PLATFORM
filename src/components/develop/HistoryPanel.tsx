"use client";

import { useState } from "react";
import { PHOTO_SPECIFIC_GROUPS, SETTINGS_GROUPS, type SettingsGroupId } from "@/modules/develop";
import { pasteSettings, useDevelop } from "@/state/developStore";
import { useView } from "@/state/viewStore";
import { Button, IconButton } from "../ui/Button";
import { Dialog } from "../ui/Dialog";
import { Section } from "../ui/Section";

function time(ms: number): string {
  return new Date(ms).toLocaleTimeString(undefined, { hour: "2-digit", minute: "2-digit" });
}

/** Undo history (click a step to go back to it) and named snapshots. */
export function HistoryPanel() {
  const doc = useDevelop((s) => s.doc);
  const goToHistory = useDevelop((s) => s.goToHistory);
  const addSnapshot = useDevelop((s) => s.addSnapshot);
  const restoreSnapshot = useDevelop((s) => s.restoreSnapshot);
  const deleteSnapshot = useDevelop((s) => s.deleteSnapshot);

  if (!doc) return null;
  const newSnapshot = () => {
    const name = window.prompt("Snapshot name", `Snapshot ${doc.snapshots.length + 1}`);
    if (name?.trim()) void addSnapshot(name.trim());
  };

  return (
    <>
      <Section
        title="Snapshots"
        id="snapshots"
        actions={<IconButton icon="plus" label="New snapshot" onClick={newSnapshot} />}
        testId="snapshots-panel"
      >
        {doc.snapshots.length === 0 && <p className="text-xs text-faint">Save the current state under a name to return to it later.</p>}
        <ul>
          {doc.snapshots.map((s) => (
            <li key={s.id} className="group flex items-center rounded hover:bg-panel-2">
              <button type="button" className="flex-1 truncate px-2 py-1 text-left text-xs text-dim hover:text-text pointer-coarse:py-2.5" onClick={() => void restoreSnapshot(s.id)}>
                {s.name}
              </button>
              <span className="hidden group-hover:flex">
                <IconButton icon="trash" size={12} label={`Delete snapshot ${s.name}`} onClick={() => void deleteSnapshot(s.id)} />
              </span>
            </li>
          ))}
        </ul>
      </Section>
      <Section title="History" id="history" testId="history-panel">
        <ol className="max-h-72 overflow-y-auto" data-testid="history-list">
          {doc.history
            .map((entry, index) => ({ entry, index }))
            .reverse()
            .map(({ entry, index }) => (
              <li key={entry.id}>
                <button
                  type="button"
                  aria-current={index === doc.historyIndex ? "step" : undefined}
                  onClick={() => void goToHistory(index)}
                  className={`flex w-full items-center gap-2 rounded px-2 py-1 text-left text-xs pointer-coarse:py-2.5 ${
                    index === doc.historyIndex ? "bg-panel-3 text-text" : index > doc.historyIndex ? "text-faint hover:bg-panel-2" : "text-dim hover:bg-panel-2 hover:text-text"
                  }`}
                >
                  <span className="flex-1 truncate">{entry.label}</span>
                  <span className="text-[10px] text-faint">{time(entry.timestamp)}</span>
                </button>
              </li>
            ))}
        </ol>
      </Section>
    </>
  );
}

/** Copy the open photo's settings (chosen groups) and paste them onto the selection. */
export function CopyPasteSettings() {
  const doc = useDevelop((s) => s.doc);
  const clipboard = useDevelop((s) => s.clipboard);
  const copySettings = useDevelop((s) => s.copySettings);
  const reset = useDevelop((s) => s.reset);
  const selection = useView((s) => s.selection);
  const [choosing, setChoosing] = useState(false);
  const [groups, setGroups] = useState<SettingsGroupId[]>(SETTINGS_GROUPS.map((g) => g.id).filter((id) => !PHOTO_SPECIFIC_GROUPS.includes(id)));
  const [message, setMessage] = useState("");
  // Everything selected except the photo the settings were copied from.
  const targets = clipboard ? selection.filter((id) => id !== clipboard.sourceId) : [];

  return (
    <div className="flex flex-wrap items-center gap-1 border-b border-line p-2">
      <Button disabled={!doc} onClick={() => setChoosing(true)} data-testid="copy-settings">
        Copy settings…
      </Button>
      <Button

        disabled={!clipboard || targets.length === 0}
        title={targets.length === 0 ? "Copy settings, then select other photos (Ctrl/Shift-click in the filmstrip)" : undefined}
        onClick={async () => {
          try {
            const n = await pasteSettings(targets);
            setMessage(`Pasted onto ${n} photo${n === 1 ? "" : "s"}.`);
          } catch (error) {
            setMessage(`Paste failed: ${(error as Error).message}`);
          }
        }}
        data-testid="paste-settings"
      >
        Paste to {targets.length || ""} selected
      </Button>
      <Button disabled={!doc} onClick={() => void reset()} title="Back to the default settings (can be undone)" data-testid="reset-settings">
        Reset
      </Button>
      {message && <span className="text-[11px] text-faint">{message}</span>}
      {choosing && (
        <Dialog
          title="Copy settings"
          onClose={() => setChoosing(false)}
          footer={
            <>
              <Button onClick={() => setChoosing(false)}>Cancel</Button>
              <Button
                variant="primary"
                disabled={groups.length === 0}
                onClick={() => {
                  copySettings(groups);
                  setChoosing(false);
                  setMessage("Settings copied.");
                }}
              >
                Copy
              </Button>
            </>
          }
        >
          <div className="grid grid-cols-2 gap-1 text-xs">
            {SETTINGS_GROUPS.map((g) => (
              <label key={g.id} className="flex items-center gap-2">
                <input
                  type="checkbox"
                  checked={groups.includes(g.id)}
                  onChange={(e) => setGroups((gs) => (e.target.checked ? [...gs, g.id] : gs.filter((x) => x !== g.id)))}
                />
                {g.label}
              </label>
            ))}
          </div>
        </Dialog>
      )}
    </div>
  );
}
