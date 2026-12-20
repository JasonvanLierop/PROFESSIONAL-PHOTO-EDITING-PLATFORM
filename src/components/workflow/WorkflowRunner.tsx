"use client";

import { useState } from "react";
import { STEP_TYPES } from "@/modules/workflow";
import { describe, useWorkflows } from "@/state/workflowStore";
import { Button, IconButton } from "../ui/Button";

/**
 * Panel for the running workflow: current step, Continue / Skip / Cancel, log. It floats over the
 * desktop layout; on a phone it is `docked` under the header, so a slide-up panel never covers it
 * and it never covers the panel (the manual steps are done in those panels). Docked, it is one
 * line (name, what the current step does, the main action) that opens to the details, so a phone
 * on its side keeps room for the photo. The details open by themselves for a step that asks before
 * it runs, so its full description is read before "Run step"; opening or closing them by hand holds
 * for the current step only.
 */
export function WorkflowRunner({ docked = false }: { docked?: boolean }) {
  const run = useWorkflows((s) => s.run);
  const continueRun = useWorkflows((s) => s.continueRun);
  const skipStep = useWorkflows((s) => s.skipStep);
  const cancelRun = useWorkflows((s) => s.cancelRun);
  const dismissRun = useWorkflows((s) => s.dismissRun);
  const [toggled, setToggled] = useState<{ step: string; open: boolean } | null>(null);
  if (!run) return null;
  const step = run.workflow.steps[run.index];
  const stepKey = `${run.workflow.id}\n${run.index}\n${run.status}\n${run.waitingFor ?? ""}`;
  const asks = run.status === "waiting" && run.waitingFor === "confirm";
  const expanded = toggled?.step === stepKey ? toggled.open : asks;
  const active = run.status === "running" || run.status === "waiting";
  const total = run.workflow.steps.length;
  const waiting = run.status === "waiting" && step;
  const continueButton = waiting && (
    <Button variant="primary" onClick={continueRun} data-testid="workflow-continue">
      {run.waitingFor === "confirm" ? "Run step" : "Continue"}
    </Button>
  );
  const closeButton = (
    <Button variant="ghost" onClick={dismissRun}>
      Close
    </Button>
  );
  const progress = `${Math.min(run.index + 1, total)}/${total} · ${run.photoIds.length} photo${run.photoIds.length === 1 ? "" : "s"}`;

  if (docked) {
    const summary = run.error
      ? run.error
      : waiting
        ? describe(step)
        : run.status === "running"
          ? "Running…"
          : run.status === "done"
            ? "Workflow finished."
            : "Workflow cancelled.";
    return (
      <section
        aria-label="Running workflow"
        data-testid="workflow-runner"
        data-status={run.status}
        className="shrink-0 border-b border-line bg-panel py-1 pl-[max(0.75rem,env(safe-area-inset-left))] pr-[max(0.5rem,env(safe-area-inset-right))] text-xs"
      >
        <header className="flex items-center gap-2">
          <p className="min-w-0 flex-1 truncate" role="status">
            <span className="font-semibold">{run.workflow.name}</span>
            <span className="text-faint"> · {progress} · </span>
            <span className={run.error ? "text-danger" : run.status === "done" ? "text-ok" : "text-dim"}>{summary}</span>
          </p>
          {continueButton}
          {!active && closeButton}
          <IconButton
            icon={expanded ? "chevronDown" : "chevronRight"}
            label={expanded ? "Hide workflow details" : "Show workflow details"}
            active={expanded}
            onClick={() => setToggled({ step: stepKey, open: !expanded })}
          />
        </header>
        {expanded && (
          <div className="space-y-2 pb-2">
            {waiting && <p className="text-dim">{run.waitingFor === "confirm" ? `Run this step now? ${describe(step)}.` : describe(step)}</p>}
            {run.status === "running" && step && <p className="text-dim">Running: {describe(step)}…</p>}
            <Log lines={run.log} className="max-h-24" />
            {active && (
              <div className="flex justify-end gap-1">
                {waiting && <Button onClick={skipStep}>Skip</Button>}
                <Button variant="ghost" onClick={cancelRun}>
                  Cancel workflow
                </Button>
              </div>
            )}
          </div>
        )}
      </section>
    );
  }

  return (
    <section
      aria-label="Running workflow"
      data-testid="workflow-runner"
      data-status={run.status}
      className="fixed bottom-32 left-1/2 z-40 w-80 max-w-[calc(100vw-1.5rem)] -translate-x-1/2 space-y-2 rounded-lg border border-line bg-panel p-3 text-xs shadow-2xl"
    >
      <header className="flex items-center gap-2">
        <span className="flex-1 truncate font-semibold">{run.workflow.name}</span>
        <span className="text-faint">{progress}</span>
      </header>
      {waiting && (
        <div className="space-y-2 rounded bg-panel-2 p-2" role="status">
          <p className="font-medium">{STEP_TYPES[step.type].label}</p>
          <p className="text-dim">{run.waitingFor === "confirm" ? `Run this step now? ${describe(step)}.` : describe(step)}</p>
          <div className="flex gap-1">
            {continueButton}
            <Button onClick={skipStep}>Skip</Button>
          </div>
        </div>
      )}
      {run.status === "running" && step && <p className="text-dim">Running: {describe(step)}…</p>}
      {run.status === "done" && <p className="text-ok">Workflow finished.</p>}
      {run.status === "cancelled" && <p className="text-dim">Workflow cancelled.</p>}
      {run.error && <p className="text-danger">{run.error}</p>}
      <Log lines={run.log} className="max-h-28" />
      <div className="flex justify-end">
        {active ? (
          <Button variant="ghost" onClick={cancelRun}>
            Cancel workflow
          </Button>
        ) : (
          closeButton
        )}
      </div>
    </section>
  );
}

function Log({ lines, className }: { lines: string[]; className: string }) {
  if (lines.length === 0) return null;
  return (
    <ol className={`${className} list-decimal space-y-0.5 overflow-auto pl-5 text-dim`} data-testid="workflow-log">
      {lines.map((line, i) => (
        <li key={i}>{line}</li>
      ))}
    </ol>
  );
}
