"use client";

import { useId, useState, type CSSProperties } from "react";

export interface SliderProps {
  label: string;
  value: number;
  min: number;
  max: number;
  step?: number;
  /** Value restored by double-clicking the label or the thumb. */
  defaultValue?: number;
  /** CSS background for the track (e.g. a temperature gradient). */
  track?: string;
  /** Digits shown after the decimal point. */
  precision?: number;
  unit?: string;
  /** Called continuously while dragging (live preview). */
  onChange(value: number): void;
  /** Called once when the user finishes a change (history step). */
  onCommit(value: number): void;
  disabled?: boolean;
}

/**
 * Professional slider: label left, value right (click to type), thin track.
 * Double-click resets to the default. Live changes go to `onChange`; the final value is
 * reported once through `onCommit` so one drag becomes one history step.
 */
export function Slider({
  label,
  value,
  min,
  max,
  step = 1,
  defaultValue = 0,
  track,
  precision,
  unit = "",
  onChange,
  onCommit,
  disabled,
}: SliderProps) {
  const id = useId();
  const [editing, setEditing] = useState<string | null>(null);
  const digits = precision ?? (step < 1 ? Math.min(2, String(step).split(".")[1]?.length ?? 2) : 0);
  const shown = value.toFixed(digits);
  const display = value > 0 && min < 0 ? `+${shown}` : shown;
  const clamp = (v: number) => Math.min(max, Math.max(min, v));

  const reset = () => {
    if (disabled || value === defaultValue) return;
    onChange(defaultValue);
    onCommit(defaultValue);
  };

  const finishTyping = () => {
    if (editing === null) return;
    const parsed = Number(editing.replace(",", "."));
    setEditing(null);
    if (Number.isFinite(parsed)) {
      const v = clamp(parsed);
      onChange(v);
      onCommit(v);
    }
  };

  return (
    <div className={`group py-0.5 ${disabled ? "opacity-40" : ""}`}>
      <div className="flex items-center justify-between text-xs">
        <label htmlFor={id} className="cursor-default text-dim group-hover:text-text" onDoubleClick={reset} title="Double-click to reset">
          {label}
        </label>
        {editing !== null ? (
          <input
            autoFocus
            className="w-14 rounded bg-panel-3 px-1 text-right text-xs tabular-nums outline-none ring-1 ring-accent"
            value={editing}
            onChange={(e) => setEditing(e.target.value)}
            onBlur={finishTyping}
            onKeyDown={(e) => {
              if (e.key === "Enter") finishTyping();
              if (e.key === "Escape") setEditing(null);
            }}
            aria-label={`${label} value`}
          />
        ) : (
          <button
            type="button"
            disabled={disabled}
            className="min-w-10 rounded px-1 text-right text-xs pointer-coarse:py-2 tabular-nums text-dim hover:bg-panel-3 hover:text-text"
            onClick={() => setEditing(shown)}
            aria-label={`Edit ${label} value`}
          >
            {display}
            {unit}
          </button>
        )}
      </div>
      <input
        id={id}
        type="range"
        className="pro-slider"
        style={track ? ({ "--track": track } as CSSProperties) : undefined}
        min={min}
        max={max}
        step={step}
        value={value}
        disabled={disabled}
        onChange={(e) => onChange(Number(e.target.value))}
        onPointerUp={(e) => onCommit(Number((e.target as HTMLInputElement).value))}
        onKeyUp={(e) => {
          if (e.key.startsWith("Arrow") || e.key === "PageUp" || e.key === "PageDown" || e.key === "Home" || e.key === "End") {
            onCommit(Number((e.target as HTMLInputElement).value));
          }
        }}
        onDoubleClick={reset}
      />
    </div>
  );
}
