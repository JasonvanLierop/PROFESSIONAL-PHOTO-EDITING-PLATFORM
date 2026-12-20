"use client";

import { useRef, useState } from "react";
import { createId } from "@/lib/id";
import { downloadBlob } from "@/lib/download";
import { BUILT_IN_EXPORT_PRESETS } from "@/modules/export";
import {
  moveStep,
  newStep,
  parseWorkflowFile,
  serializeWorkflow,
  STEP_TYPES,
  type StepType,
  type Workflow,
  type WorkflowStep,
} from "@/modules/workflow";
import { useCatalog } from "@/state/catalogStore";
import { useExport } from "@/state/exportStore";
import { useView } from "@/state/viewStore";
import { describe, isEditedBuiltIn, listWorkflows, useWorkflows } from "@/state/workflowStore";
import { Button, IconButton } from "../ui/Button";
import { Dialog } from "../ui/Dialog";
import { Field } from "../ui/Field";

const LABELS = ["red", "yellow", "green", "blue", "purple"] as const;

/** Workflow library and builder: pick, create, edit, import/export and run workflows. */
export function WorkflowDialog({ visiblePhotoIds, onClose }: { visiblePhotoIds: string[]; onClose(): void }) {
  const custom = useWorkflows((s) => s.custom);
  const save = useWorkflows((s) => s.save);
  const remove = useWorkflows((s) => s.remove);
  const start = useWorkflows((s) => s.start);
  const running = useWorkflows((s) => s.run !== null && (s.run.status === "running" || s.run.status === "waiting"));
  const selection = useView((s) => s.selection);
  const workflows = listWorkflows(custom);
  const [selectedId, setSelectedId] = useState(workflows[0]?.id ?? "");
  const selected = workflows.find((w) => w.id === selectedId) ?? workflows[0];
  const [draft, setDraft] = useState<Workflow | null>(null);
  const [error, setError] = useState("");
  const fileInput = useRef<HTMLInputElement>(null);
  const editing = draft !== null;
  const current = draft ?? selected;
  // Workflows run on the selection, or on every photo in view when nothing is selected.
  const targets = selection.length > 0 ? selection : visiblePhotoIds;
  const startsWithImport = current?.steps[0]?.type === "import";

  const choose = (id: string) => {
    setSelectedId(id);
    setDraft(null);
    setError("");
  };
  const create = () => {
    const w: Workflow = { id: createId(), name: "New workflow", description: "", steps: [] };
    setSelectedId(w.id);
    setDraft(w);
  };

  const onImportFile = async (file: File) => {
    try {
      const w = save(parseWorkflowFile(await file.text(), createId()));
      choose(w.id);
    } catch (e) {
      setError((e as Error).message);
    }
  };

  return (
    <Dialog
      title="Workflows"
      onClose={onClose}
      wide
      footer={
        editing ? (
          <>
            <Button onClick={() => setDraft(null)}>Cancel</Button>
            <Button
              variant="primary"
              data-testid="save-workflow"
              onClick={() => {
                const saved = save(draft);
                choose(saved.id);
              }}
            >
              Save workflow
            </Button>
          </>
        ) : (
          <>
            {error && <span className="mr-auto self-center text-xs text-danger">{error}</span>}
            <Button onClick={onClose}>Close</Button>
            <Button
              variant="primary"
              icon="wand"
              data-testid="run-workflow"
              disabled={!current || running || (targets.length === 0 && !startsWithImport) || current.steps.length === 0}
              onClick={() => current && start(current.id, startsWithImport ? [] : targets)}
            >
              {startsWithImport ? "Run" : `Run on ${targets.length} photo${targets.length === 1 ? "" : "s"}`}
            </Button>
          </>
        )
      }
    >
      <div className="grid gap-4 text-xs sm:grid-cols-[200px_1fr]">
        <section aria-label="Workflow library" className="space-y-1">
          <ul className="space-y-0.5">
            {workflows.map((w) => (
              <li key={w.id}>
                <button
                  type="button"
                  aria-pressed={w.id === current?.id}
                  disabled={editing && w.id !== current?.id}
                  onClick={() => choose(w.id)}
                  className={`w-full truncate rounded px-2 py-1 text-left disabled:opacity-40 pointer-coarse:py-2.5 ${w.id === current?.id ? "bg-panel-3 text-text" : "text-dim hover:bg-panel-2 hover:text-text"}`}
                >
                  {w.name}
                  {w.builtIn && isEditedBuiltIn(custom, w.id) && <span className="text-faint"> (edited)</span>}
                </button>
              </li>
            ))}
          </ul>
          <div className="flex flex-wrap gap-1 pt-2">
            <Button icon="plus" disabled={editing} onClick={create}>
              New
            </Button>
            <Button disabled={editing} onClick={() => fileInput.current?.click()}>
              Import…
            </Button>
            <input
              ref={fileInput}
              type="file"
              accept=".peworkflow,application/json"
              hidden
              data-testid="workflow-file-input"
              onChange={(e) => {
                const file = e.target.files?.[0];
                e.target.value = "";
                if (file) void onImportFile(file);
              }}
            />
          </div>
        </section>

        {current && (
          <section aria-label="Workflow" className="space-y-3">
            {editing ? (
              <>
                <Field label="Name">
                  <input className="input" aria-label="Workflow name" value={draft.name} onChange={(e) => setDraft({ ...draft, name: e.target.value })} />
                </Field>
                <Field label="Description">
                  <input className="input" aria-label="Workflow description" value={draft.description} onChange={(e) => setDraft({ ...draft, description: e.target.value })} />
                </Field>
                <StepEditor steps={draft.steps} onChange={(steps) => setDraft({ ...draft, steps })} />
              </>
            ) : (
              <>
                <div>
                  <h3 className="text-sm font-semibold">{current.name}</h3>
                  {current.description && <p className="text-dim">{current.description}</p>}
                </div>
                <ol className="list-decimal space-y-1 pl-5" data-testid="workflow-steps">
                  {current.steps.map((s) => (
                    <li key={s.id}>
                      {describe(s)}
                      <span className="ml-1 text-faint">
                        {STEP_TYPES[s.type].manual ? "· manual" : "confirm" in s && s.confirm ? "· asks first" : "· automatic"}
                      </span>
                    </li>
                  ))}
                </ol>
                {current.steps.length === 0 && <p className="text-faint">No steps yet.</p>}
                <div className="flex flex-wrap gap-1">
                  <Button onClick={() => setDraft(structuredClone(current))}>Edit</Button>
                  <Button
                    onClick={() => {
                      const copy = save({ ...structuredClone(current), id: createId(), name: `${current.name} copy` });
                      choose(copy.id);
                    }}
                  >
                    Duplicate
                  </Button>
                  <Button onClick={() => downloadBlob(new Blob([serializeWorkflow(current)], { type: "application/json" }), `${current.name}.peworkflow`)}>Export…</Button>
                  {current.builtIn ? (
                    isEditedBuiltIn(custom, current.id) && <Button onClick={() => remove(current.id)}>Reset to default</Button>
                  ) : (
                    <Button
                      variant="danger"
                      onClick={() => {
                        if (window.confirm(`Delete the workflow “${current.name}”?`)) {
                          remove(current.id);
                          choose(workflows[0].id);
                        }
                      }}
                    >
                      Delete
                    </Button>
                  )}
                </div>
                {!startsWithImport && <p className="text-faint">Runs on the {selection.length > 0 ? "selected photos" : "photos in view"}.</p>}
              </>
            )}
          </section>
        )}
      </div>
    </Dialog>
  );
}

/** Ordered step list: drag or use the arrows to reorder; each step has its own options. */
function StepEditor({ steps, onChange }: { steps: WorkflowStep[]; onChange(steps: WorkflowStep[]): void }) {
  const [dragging, setDragging] = useState<number | null>(null);
  const [adding, setAdding] = useState<StepType>("filter");
  const presets = useCatalog((s) => s.presets);
  const exportPresets = [...BUILT_IN_EXPORT_PRESETS, ...useExport((s) => s.userPresets)];
  const update = (index: number, patch: Partial<WorkflowStep>) => onChange(steps.map((s, i) => (i === index ? ({ ...s, ...patch } as WorkflowStep) : s)));

  return (
    <div className="space-y-2">
      <ol className="space-y-1" data-testid="workflow-step-editor">
        {steps.map((s, i) => (
          <li
            key={s.id}
            draggable
            onDragStart={(e) => {
              setDragging(i);
              e.dataTransfer.effectAllowed = "move";
              // Firefox starts a drag only when it carries data; a type of our own is dropped nowhere else.
              e.dataTransfer.setData("application/x-workflow-step", String(i));
            }}
            onDragOver={(e) => dragging !== null && e.preventDefault()}
            onDrop={(e) => {
              e.preventDefault();
              if (dragging !== null) onChange(moveStep(steps, dragging, i));
              setDragging(null);
            }}
            onDragEnd={() => setDragging(null)}
            className={`space-y-1 rounded border p-2 ${dragging === i ? "border-accent opacity-60" : "border-line"}`}
            data-testid="workflow-step"
          >
            <div className="flex items-center gap-1">
              <span className="cursor-grab select-none text-faint" aria-hidden>
                ⋮⋮
              </span>
              <span className="flex-1 font-medium">
                {i + 1}. {STEP_TYPES[s.type].label}
                <span className="ml-1 font-normal text-faint">{STEP_TYPES[s.type].manual ? "manual" : "automatic"}</span>
              </span>
              <IconButton icon="chevronDown" className="rotate-180" size={12} label={`Move step ${i + 1} up`} disabled={i === 0} onClick={() => onChange(moveStep(steps, i, i - 1))} />
              <IconButton icon="chevronDown" size={12} label={`Move step ${i + 1} down`} disabled={i === steps.length - 1} onClick={() => onChange(moveStep(steps, i, i + 1))} />
              <IconButton icon="close" size={12} label={`Remove step ${i + 1}`} onClick={() => onChange(steps.filter((_, j) => j !== i))} />
            </div>
            <StepOptions step={s} index={i} update={update} presets={presets} exportPresets={exportPresets} />
          </li>
        ))}
      </ol>
      <div className="flex items-center gap-1">
        <select className="input" aria-label="Step type" value={adding} onChange={(e) => setAdding(e.target.value as StepType)}>
          {(Object.keys(STEP_TYPES) as StepType[]).map((t) => (
            <option key={t} value={t}>
              {STEP_TYPES[t].label}
            </option>
          ))}
        </select>
        <Button icon="plus" className="shrink-0 whitespace-nowrap" onClick={() => onChange([...steps, newStep(adding, createId())])}>
          Add step
        </Button>
      </div>
    </div>
  );
}

function StepOptions({
  step: s,
  index: i,
  update,
  presets,
  exportPresets,
}: {
  step: WorkflowStep;
  index: number;
  update(index: number, patch: Partial<WorkflowStep>): void;
  presets: { id: string; name: string }[];
  exportPresets: { id: string; name: string }[];
}) {
  const confirm = "confirm" in s || !STEP_TYPES[s.type].manual ? (
    <label className="flex items-center gap-2 text-dim">
      <input type="checkbox" checked={"confirm" in s && s.confirm === true} onChange={(e) => update(i, { confirm: e.target.checked } as Partial<WorkflowStep>)} />
      Ask before running this step
    </label>
  ) : null;
  switch (s.type) {
    case "import":
      return <p className="text-faint">Opens the import dialog. The imported photos become the photo set for the next steps.</p>;
    case "cull":
    case "develop":
      return <input className="input" aria-label={`Instruction for step ${i + 1}`} value={s.instruction} onChange={(e) => update(i, { instruction: e.target.value })} />;
    case "filter":
      return (
        <div className="flex gap-1">
          <select className="input" aria-label={`Filter of step ${i + 1}`} value={s.by} onChange={(e) => update(i, { by: e.target.value as typeof s.by })}>
            <option value="picked">Picked photos</option>
            <option value="rating">Rating at least</option>
            <option value="label">Colour label</option>
          </select>
          {s.by === "rating" && (
            <select className="input" aria-label={`Minimum rating of step ${i + 1}`} value={s.rating} onChange={(e) => update(i, { rating: Number(e.target.value) })}>
              {[1, 2, 3, 4, 5].map((r) => (
                <option key={r} value={r}>
                  {r}★
                </option>
              ))}
            </select>
          )}
          {s.by === "label" && (
            <select className="input" aria-label={`Label of step ${i + 1}`} value={s.label} onChange={(e) => update(i, { label: e.target.value as typeof s.label })}>
              {LABELS.map((l) => (
                <option key={l} value={l}>
                  {l}
                </option>
              ))}
            </select>
          )}
        </div>
      );
    case "applyPreset":
      return (
        <>
          <div className="flex gap-1">
            <select className="input" aria-label={`Preset of step ${i + 1}`} value={s.presetId} onChange={(e) => update(i, { presetId: e.target.value })}>
              <option value="">Choose a preset…</option>
              {presets.map((p) => (
                <option key={p.id} value={p.id}>
                  {p.name}
                </option>
              ))}
            </select>
            <input
              className="input w-20"
              type="number"
              min={0}
              max={200}
              aria-label={`Amount of step ${i + 1} (%)`}
              value={Math.round(s.amount * 100)}
              onChange={(e) => update(i, { amount: Math.min(2, Math.max(0, Number(e.target.value) / 100)) })}
            />
          </div>
          {confirm}
        </>
      );
    case "setRating":
      return (
        <>
          <select className="input" aria-label={`Rating of step ${i + 1}`} value={s.rating} onChange={(e) => update(i, { rating: Number(e.target.value) })}>
            {[0, 1, 2, 3, 4, 5].map((r) => (
              <option key={r} value={r}>
                {r === 0 ? "No rating" : `${r}★`}
              </option>
            ))}
          </select>
          {confirm}
        </>
      );
    case "setFlag":
      return (
        <>
          <select
            className="input"
            aria-label={`Flag of step ${i + 1}`}
            value={s.flag ?? "none"}
            onChange={(e) => update(i, { flag: e.target.value === "none" ? null : (e.target.value as "pick" | "reject") })}
          >
            <option value="pick">Picked</option>
            <option value="reject">Rejected</option>
            <option value="none">No flag</option>
          </select>
          {confirm}
        </>
      );
    case "setLabel":
      return (
        <>
          <select
            className="input"
            aria-label={`Label of step ${i + 1}`}
            value={s.label ?? "none"}
            onChange={(e) => update(i, { label: e.target.value === "none" ? null : (e.target.value as (typeof LABELS)[number]) })}
          >
            {LABELS.map((l) => (
              <option key={l} value={l}>
                {l}
              </option>
            ))}
            <option value="none">No label</option>
          </select>
          {confirm}
        </>
      );
    case "addKeywords":
      return (
        <>
          <input
            className="input"
            aria-label={`Keywords of step ${i + 1}`}
            placeholder="Comma separated"
            defaultValue={s.keywords.join(", ")}
            onBlur={(e) => update(i, { keywords: [...new Set(e.target.value.split(",").map((k) => k.trim()).filter(Boolean))] })}
          />
          {confirm}
        </>
      );
    case "addToAlbum":
      return (
        <>
          <input
            className="input"
            aria-label={`Album of step ${i + 1}`}
            value={s.albumName}
            onChange={(e) => update(i, { albumName: e.target.value })}
            title="Created when it does not exist"
          />
          {confirm}
        </>
      );
    case "export":
      return (
        <>
          <select className="input" aria-label={`Export preset of step ${i + 1}`} value={s.exportPresetId} onChange={(e) => update(i, { exportPresetId: e.target.value })}>
            {exportPresets.map((p) => (
              <option key={p.id} value={p.id}>
                {p.name}
              </option>
            ))}
          </select>
          {confirm}
        </>
      );
  }
}
