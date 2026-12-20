"use client";

import { useMemo, useState } from "react";
import { cameraNames, dateRuleDay, dateRuleValue, formatShutter, lensNames, parseShutter, type SortKey } from "@/modules/catalog";
import type { ColorLabel, PhotoFilter } from "@/modules/catalog";
import { useCatalog } from "@/state/catalogStore";
import { useLabeling } from "@/state/labeling";
import { useView } from "@/state/viewStore";
import { IconButton } from "../ui/Button";
import { Icon } from "../ui/Icon";
import { LABEL_COLORS } from "./PhotoBadges";

const SORTS: ReadonlyArray<{ value: SortKey; label: string }> = [
  { value: "captureDate", label: "Capture time" },
  { value: "importedAt", label: "Import time" },
  { value: "fileName", label: "File name" },
  { value: "rating", label: "Rating" },
  { value: "fileSize", label: "File size" },
];

/** Filters of the "More filters" row, each with the fields it sets (a range: both ends). */
const EXPOSURE_FILTERS = [["lens"], ["isoMin", "isoMax"], ["apertureMin", "apertureMax"], ["shutterMin", "shutterMax"], ["focalMin", "focalMax"]] as const satisfies ReadonlyArray<
  ReadonlyArray<keyof PhotoFilter>
>;

/**
 * Search box, attribute filters, sort order and thumbnail size for the library. On a phone
 * (`phone`) it sits in a panel: the header shows the photo count, and the grid has no size slider.
 */
export function FilterBar({ count, phone = false }: { count: number; phone?: boolean }) {
  const filter = useView((s) => s.filter);
  const setFilter = useView((s) => s.setFilter);
  const clearFilter = useView((s) => s.clearFilter);
  const sort = useView((s) => s.sort);
  const descending = useView((s) => s.descending);
  const setSort = useView((s) => s.setSort);
  const gridSize = useView((s) => s.gridSize);
  const setGridSize = useView((s) => s.setGridSize);
  const active = filterActive(filter);
  const labelling = useLabeling();
  const photos = useCatalog((s) => s.photos);
  const cameras = useMemo(() => cameraNames(photos), [photos]);
  const lenses = useMemo(() => lensNames(photos), [photos]);
  const [more, setMore] = useState(false);
  const exposureCount = EXPOSURE_FILTERS.filter((keys) => keys.some((k) => filter[k] !== undefined && filter[k] !== "")).length;

  return (
    <div className="flex min-h-10 shrink-0 flex-wrap items-center gap-x-2 gap-y-1.5 border-b border-line bg-panel px-3 py-1.5 text-xs">
      <label className="relative flex w-56 shrink-0 items-center">
        <Icon name="search" size={14} className="pointer-events-none absolute left-2 text-faint" />
        <input
          className="input pl-7"
          placeholder="Search name, camera, keyword, content…"
          value={filter.text ?? ""}
          onChange={(e) => setFilter({ text: e.target.value || undefined })}
          aria-label="Search photos"
          data-testid="search"
        />
      </label>
      <select
        className="input w-28 shrink-0"
        aria-label="Minimum rating"
        value={filter.minRating ?? ""}
        onChange={(e) => setFilter({ minRating: e.target.value ? Number(e.target.value) : undefined })}
      >
        <option value="">Any rating</option>
        {[1, 2, 3, 4, 5].map((n) => (
          <option key={n} value={n}>
            ≥ {n} ★
          </option>
        ))}
      </select>
      <select
        className="input w-28 shrink-0"
        aria-label="Flag"
        value={filter.flag ?? ""}
        onChange={(e) => setFilter({ flag: (e.target.value || undefined) as never })}
      >
        <option value="">Any flag</option>
        <option value="pick">Picked</option>
        <option value="unflagged">Unflagged</option>
        <option value="reject">Rejected</option>
      </select>
      <div className="flex items-center gap-1 pointer-coarse:gap-3" role="radiogroup" aria-label="Color label filter">
        {(Object.keys(LABEL_COLORS) as Array<Exclude<ColorLabel, null>>).map((label) => (
          <button
            key={label}
            type="button"
            role="radio"
            aria-checked={filter.colorLabel === label}
            aria-label={`${label} label`}
            className={`h-3.5 w-3.5 rounded-full pointer-coarse:h-8 pointer-coarse:w-8 ${LABEL_COLORS[label]} ${filter.colorLabel === label ? "ring-2 ring-text" : "opacity-60 hover:opacity-100"}`}
            onClick={() => setFilter({ colorLabel: filter.colorLabel === label ? undefined : label })}
          />
        ))}
      </div>
      <select
        className="input w-24 shrink-0"
        aria-label="File type"
        value={filter.kinds?.[0] ?? ""}
        onChange={(e) => setFilter({ kinds: e.target.value ? [e.target.value as never] : undefined })}
      >
        <option value="">All types</option>
        <option value="raw">RAW</option>
        <option value="jpeg">JPEG</option>
        <option value="png">PNG</option>
        <option value="tiff">TIFF</option>
        <option value="webp">WebP</option>
      </select>
      <select
        className="input w-40 shrink-0"
        aria-label="Camera"
        value={filter.camera ?? ""}
        onChange={(e) => setFilter({ camera: e.target.value || undefined })}
      >
        <option value="">Any camera</option>
        {/* A chosen camera stays listed even when no photo of it is left (the filter shows 0). */}
        {[...cameras, ...(filter.camera && !cameras.some((c) => c.toLowerCase() === filter.camera!.toLowerCase()) ? [filter.camera] : [])].map((c) => (
          <option key={c} value={c}>
            {c}
          </option>
        ))}
      </select>
      <label className="flex shrink-0 items-center gap-1 text-dim">
        Taken
        <input
          type="date"
          className="input w-32"
          aria-label="Taken on or after"
          value={filter.dateFrom !== undefined ? dateRuleDay(filter.dateFrom) : ""}
          max={filter.dateTo !== undefined ? dateRuleDay(filter.dateTo) : undefined}
          onChange={(e) => setFilter({ dateFrom: dateRuleValue(e.target.value, "gte") })}
        />
        –
        <input
          type="date"
          className="input w-32"
          aria-label="Taken on or before"
          value={filter.dateTo !== undefined ? dateRuleDay(filter.dateTo) : ""}
          min={filter.dateFrom !== undefined ? dateRuleDay(filter.dateFrom) : undefined}
          onChange={(e) => setFilter({ dateTo: dateRuleValue(e.target.value, "lte") })}
        />
      </label>
      <button type="button" className="text-accent hover:underline pointer-coarse:py-2" aria-expanded={more} aria-controls="exposure-filters" onClick={() => setMore(!more)}>
        {more ? "Fewer filters" : "More filters"}
        {exposureCount > 0 && ` (${exposureCount})`}
      </button>
      {active && (
        <button type="button" className="text-accent hover:underline pointer-coarse:py-2" onClick={clearFilter}>
          Clear filters
        </button>
      )}
      {labelling.error ? (
        <span className="ml-auto max-w-72 truncate text-danger" role="status" title={labelling.error} data-testid="labelling-status">
          Content search unavailable: {labelling.error}
        </span>
      ) : (
        labelling.remaining > 0 && (
          <span className="ml-auto whitespace-nowrap text-faint" role="status" data-testid="labelling-status">
            Finding content for search… {labelling.remaining} left
          </span>
        )
      )}
      {!phone && (
        <span className={`whitespace-nowrap text-dim ${labelling.error || labelling.remaining > 0 ? "" : "ml-auto"}`} data-testid="photo-count">
          {count} photo{count === 1 ? "" : "s"}
        </span>
      )}
      <select className="input w-36 shrink-0" aria-label="Sort by" value={sort} onChange={(e) => setSort(e.target.value as SortKey)}>
        {SORTS.map((s) => (
          <option key={s.value} value={s.value}>
            {s.label}
          </option>
        ))}
      </select>
      <IconButton
        icon={descending ? "chevronDown" : "chevronRight"}
        label={descending ? "Descending" : "Ascending"}
        onClick={() => setSort(sort, !descending)}
      />
      {!phone && (
        <input
          type="range"
          className="pro-slider w-24"
          min={80}
          max={400}
          value={gridSize}
          onChange={(e) => setGridSize(Number(e.target.value))}
          aria-label="Thumbnail size"
        />
      )}
      {more && (
        <div id="exposure-filters" className="flex basis-full flex-wrap items-center gap-x-3 gap-y-1.5" role="group" aria-label="Lens and exposure filters">
          <select className="input w-48 shrink-0" aria-label="Lens" value={filter.lens ?? ""} onChange={(e) => setFilter({ lens: e.target.value || undefined })}>
            <option value="">Any lens</option>
            {/* A chosen lens stays listed even when no photo with it is left (the filter shows 0). */}
            {[...lenses, ...(filter.lens && !lenses.some((l) => l.toLowerCase() === filter.lens!.toLowerCase()) ? [filter.lens] : [])].map((l) => (
              <option key={l} value={l}>
                {l}
              </option>
            ))}
          </select>
          <NumberRange label="ISO" min={filter.isoMin} max={filter.isoMax} step={1} onChange={(isoMin, isoMax) => setFilter({ isoMin, isoMax })} />
          <NumberRange label="Aperture" prefix="f/" min={filter.apertureMin} max={filter.apertureMax} step={0.1} onChange={(apertureMin, apertureMax) => setFilter({ apertureMin, apertureMax })} />
          <span className="flex shrink-0 items-center gap-1 text-dim">
            Shutter
            <ShutterInput label="Shutter from" placeholder="1/1000" value={filter.shutterMin} onChange={(shutterMin) => setFilter({ shutterMin })} />–
            <ShutterInput label="Shutter to" placeholder={'2"'} value={filter.shutterMax} onChange={(shutterMax) => setFilter({ shutterMax })} />
          </span>
          <NumberRange label="Focal length" suffix="mm" min={filter.focalMin} max={filter.focalMax} step={1} onChange={(focalMin, focalMax) => setFilter({ focalMin, focalMax })} />
        </div>
      )}
    </div>
  );
}

const toNumber = (text: string) => (text.trim() === "" || !Number.isFinite(Number(text)) ? undefined : Number(text));

/** "label  [min] – [max]", both optional; ends are included. */
function NumberRange(props: {
  label: string;
  prefix?: string;
  suffix?: string;
  min?: number;
  max?: number;
  step: number;
  onChange(min: number | undefined, max: number | undefined): void;
}) {
  const { label, prefix, suffix, min, max, step, onChange } = props;
  return (
    <span className="flex shrink-0 items-center gap-1 text-dim">
      {label}
      {prefix}
      <input type="number" className="input w-20" min={0} step={step} aria-label={`${label} from`} value={min ?? ""} onChange={(e) => onChange(toNumber(e.target.value), max)} />–{prefix}
      <input type="number" className="input w-20" min={0} step={step} aria-label={`${label} to`} value={max ?? ""} onChange={(e) => onChange(min, toNumber(e.target.value))} />
      {suffix}
    </span>
  );
}

/**
 * An exposure time typed as photographers write it (1/250, 0.5, 2"). The text is kept while it is
 * typed; the filter gets the time once the text reads as one (and none while it does not).
 */
function ShutterInput({ label, placeholder, value, onChange }: { label: string; placeholder: string; value?: number; onChange(seconds: number | undefined): void }) {
  const [text, setText] = useState(value !== undefined ? formatShutter(value) : "");
  // Cleared elsewhere (Clear filters): empty the field too.
  if (value === undefined && parseShutter(text) !== undefined) setText("");
  return (
    <input
      className="input w-20"
      aria-label={label}
      placeholder={placeholder}
      value={text}
      onChange={(e) => {
        setText(e.target.value);
        onChange(parseShutter(e.target.value));
      }}
    />
  );
}

/** True when any filter of the filter bar is set. */
export function filterActive(filter: PhotoFilter): boolean {
  return Object.values(filter).some((v) => v !== undefined && v !== "");
}
