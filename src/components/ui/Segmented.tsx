"use client";

/** Small segmented control (tabs / mode switches). */
export function Segmented<const T extends string>({
  options,
  value,
  onChange,
  label,
}: {
  options: ReadonlyArray<{ value: T; label: string }>;
  value: NoInfer<T>;
  onChange(value: NoInfer<T>): void;
  label: string;
}) {
  return (
    <div role="radiogroup" aria-label={label} className="inline-flex rounded border border-line bg-panel-2 p-0.5">
      {options.map((o) => (
        <button
          key={o.value}
          type="button"
          role="radio"
          aria-checked={o.value === value}
          onClick={() => onChange(o.value)}
          className={`rounded-sm px-2 py-0.5 text-xs pointer-coarse:px-3 pointer-coarse:py-2 ${o.value === value ? "bg-panel-3 text-text" : "text-dim hover:text-text"}`}
        >
          {o.label}
        </button>
      ))}
    </div>
  );
}
