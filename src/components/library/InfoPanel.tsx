"use client";

import { useState } from "react";
import { isLocalBuild } from "@/lib/buildTarget";
import { cameraName } from "@/modules/catalog";
import { applyKeywordChange, parseKeywords } from "@/modules/catalog";
import type { ColorLabel, Photo } from "@/modules/catalog";
import { useCatalog } from "@/state/catalogStore";
import { exposureSummary, formatBytes, formatCaptureDate } from "../format";
import { IconButton } from "../ui/Button";
import { Section } from "../ui/Section";
import { CloudSuggestDialog } from "./CloudSuggestDialog";
import { LABEL_COLORS, RatingInput } from "./PhotoBadges";

/** Library right panel: rating, flags, labels, keywords and metadata of the active photo. */
export function InfoPanel({ photo, selection }: { photo: Photo | undefined; selection: string[] }) {
  const update = useCatalog((s) => s.update);
  const [suggesting, setSuggesting] = useState(false);
  if (!photo) return <p className="p-4 text-xs text-dim">Select a photo to see its details.</p>;
  // Quick edits apply to the whole selection, like Lightroom's Library module.
  const targets = selection.includes(photo.id) ? selection : [photo.id];
  const m = photo.metadata;

  return (
    <div data-testid="info-panel">
      <Section title="Quick tags" id="info">
        <div className="space-y-2 text-xs">
          {targets.length > 1 && <p className="text-faint">Changes apply to {targets.length} selected photos.</p>}
          <div className="flex items-center justify-between">
            <span className="text-dim">Rating</span>
            <RatingInput rating={photo.rating} onChange={(rating) => void update(targets, () => ({ rating }))} />
          </div>
          <div className="flex items-center justify-between">
            <span className="text-dim">Flag</span>
            <span className="flex">
              <IconButton icon="flag" label="Pick (P)" active={photo.flag === "pick"} onClick={() => void update(targets, () => ({ flag: photo.flag === "pick" ? null : "pick" }))} />
              <IconButton icon="reject" label="Reject (X)" active={photo.flag === "reject"} onClick={() => void update(targets, () => ({ flag: photo.flag === "reject" ? null : "reject" }))} />
              <IconButton icon="heart" label="Favorite" active={photo.favorite} onClick={() => void update(targets, () => ({ favorite: !photo.favorite }))} />
            </span>
          </div>
          <div className="flex items-center justify-between">
            <span className="text-dim">Label</span>
            <span className="flex gap-1.5 pointer-coarse:gap-3">
              {(Object.keys(LABEL_COLORS) as Array<Exclude<ColorLabel, null>>).map((label) => (
                <button
                  key={label}
                  type="button"
                  aria-label={`${label} label`}
                  aria-pressed={photo.colorLabel === label}
                  className={`h-4 w-4 rounded-full pointer-coarse:h-8 pointer-coarse:w-8 ${LABEL_COLORS[label]} ${photo.colorLabel === label ? "ring-2 ring-text" : "opacity-50 hover:opacity-100"}`}
                  onClick={() => void update(targets, () => ({ colorLabel: photo.colorLabel === label ? null : label }))}
                />
              ))}
            </span>
          </div>
          <KeywordEditor
            // Restarts when the keywords change elsewhere (e.g. cloud suggestions), so the field never
            // holds stale text that would undo that change when it is saved.
            key={`${photo.id}\n${(m.keywords ?? []).join("\n")}`}
            photo={photo}
            multiple={targets.length > 1}
            onSave={({ added, removed }) =>
              void update(targets, (p) => ({ metadata: { ...p.metadata, keywords: applyKeywordChange(p.metadata.keywords ?? [], added, removed) } }))
            }
          />
          {!isLocalBuild() && (
            <button type="button" className="text-left text-accent hover:underline pointer-coarse:py-2" onClick={() => setSuggesting(true)}>
              Suggest title, caption and keywords (cloud AI)…
            </button>
          )}
          {suggesting && <CloudSuggestDialog key={photo.id} photo={photo} onClose={() => setSuggesting(false)} />}
        </div>
      </Section>
      <Section title="Metadata" id="metadata">
        <dl className="grid grid-cols-[88px_1fr] gap-x-2 gap-y-1 text-xs">
          <Item label="File" value={photo.copyName ? `${photo.fileName} (${photo.copyName})` : photo.fileName} />
          <Item label="Folder" value={photo.folder} />
          <Item label="Captured" value={formatCaptureDate(m.captureDate)} />
          <Item label="Camera" value={cameraName(photo)} />
          <Item label="Lens" value={m.lens} />
          <Item label="Exposure" value={exposureSummary(photo)} />
          <Item label="Dimensions" value={photo.width ? `${photo.width} × ${photo.height}` : undefined} />
          <Item label="Type" value={photo.rawFormat ? `RAW (${photo.rawFormat.toUpperCase()})` : photo.kind.toUpperCase()} />
          <Item label="Size" value={formatBytes(photo.fileSize)} />
          <Item label="Title" value={m.title} testId="photo-title" />
          <Item label="Caption" value={m.caption} testId="photo-caption" />
          <Item label="Artist" value={m.artist} />
          <Item label="Copyright" value={m.copyright} />
          <Item label="GPS" value={m.gps ? `${m.gps.latitude.toFixed(5)}, ${m.gps.longitude.toFixed(5)}` : undefined} />
          <Item
            label="Content"
            value={photo.aiLabelsVersion === undefined ? undefined : photo.aiLabels?.length ? photo.aiLabels.join(", ") : "nothing recognised"}
            testId="content-labels"
          />
        </dl>
        {photo.aiLabelsVersion !== undefined && (
          <p className="mt-1 text-[11px] text-faint">Content is recognised on this device and used by search; it can be wrong.</p>
        )}
      </Section>
    </div>
  );
}

function Item({ label, value, testId }: { label: string; value?: string; testId?: string }) {
  if (!value) return null;
  return (
    <>
      <dt className="text-faint">{label}</dt>
      <dd className="break-words text-dim" data-testid={testId}>
        {value}
      </dd>
    </>
  );
}

/**
 * Edits the active photo's keywords. Only real changes are saved, as additions and removals,
 * so with several photos selected each photo keeps its own other keywords.
 */
function KeywordEditor({ photo, multiple, onSave }: { photo: Photo; multiple: boolean; onSave(change: { added: string[]; removed: string[] }): void }) {
  const original = photo.metadata.keywords ?? [];
  const [text, setText] = useState(original.join(", "));
  const save = () => {
    const next = parseKeywords(text);
    const added = next.filter((k) => !original.includes(k));
    const removed = original.filter((k) => !next.includes(k));
    if (added.length || removed.length) onSave({ added, removed });
  };
  return (
    <label className="block space-y-1">
      <span className="text-dim">Keywords</span>
      <input className="input" value={text} onChange={(e) => setText(e.target.value)} onBlur={save} onKeyDown={(e) => e.key === "Enter" && save()} placeholder="Comma separated" />
      {multiple && <span className="block text-[11px] text-faint">Added and removed keywords apply to all selected photos.</span>}
    </label>
  );
}
