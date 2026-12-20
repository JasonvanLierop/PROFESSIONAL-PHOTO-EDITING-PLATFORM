"use client";

import { useMemo, useState } from "react";
import { OUTPUT_SPACES, type OutputSpace } from "@/modules/export";
import { METADATA_MODES, type MetadataMode } from "@/modules/export";
import { exportFileName } from "@/modules/export";
import type { OutputSharpening } from "@/modules/export";
import type { ResizeMode } from "@/modules/export";
import {
  BUILT_IN_EXPORT_PRESETS,
  DEFAULT_EXPORT_SETTINGS,
  EXPORT_FORMATS,
  effectiveBitDepth,
  type ExportFormat,
  type ExportSettings,
  type WatermarkPosition,
} from "@/modules/export";
import { useCatalog } from "@/state/catalogStore";
import { canExportToFolder, useExport, type ExportDestination } from "@/state/exportStore";
import { Button } from "../ui/Button";
import { Dialog } from "../ui/Dialog";
import { Field } from "../ui/Field";
import { Segmented } from "../ui/Segmented";

const RESIZE_MODES: Record<ResizeMode, { label: string; unit: string }> = {
  none: { label: "Original size", unit: "" },
  longEdge: { label: "Long edge", unit: "px" },
  shortEdge: { label: "Short edge", unit: "px" },
  width: { label: "Width", unit: "px" },
  height: { label: "Height", unit: "px" },
  megapixels: { label: "Megapixels", unit: "MP" },
};

const SHARPENING: Record<OutputSharpening, string> = { off: "Off", low: "Low", standard: "Standard", high: "High" };

const POSITIONS: Record<WatermarkPosition, string> = {
  topLeft: "Top left",
  topRight: "Top right",
  bottomLeft: "Bottom left",
  bottomRight: "Bottom right",
  center: "Center",
};

declare global {
  interface Window {
    showDirectoryPicker?(options?: { mode?: "read" | "readwrite"; id?: string }): Promise<FileSystemDirectoryHandle>;
  }
}

/** Export Studio: format, colour space, size, sharpening, metadata, watermark, naming, presets. */
export function ExportDialog({ photoIds, onClose }: { photoIds: string[]; onClose(): void }) {
  const lastSettings = useExport((s) => s.lastSettings);
  const userPresets = useExport((s) => s.userPresets);
  const savePreset = useExport((s) => s.savePreset);
  const deletePreset = useExport((s) => s.deletePreset);
  const start = useExport((s) => s.start);
  const allPhotos = useCatalog((s) => s.photos);
  const photos = useMemo(() => {
    const byId = new Map(allPhotos.map((p) => [p.id, p]));
    return photoIds.map((id) => byId.get(id)).filter((p) => p !== undefined);
  }, [allPhotos, photoIds]);

  const [settings, setSettings] = useState<ExportSettings>(() => structuredClone(lastSettings ?? DEFAULT_EXPORT_SETTINGS));
  const [presetId, setPresetId] = useState("");
  const [toFolder, setToFolder] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const presets = [...BUILT_IN_EXPORT_PRESETS, ...userPresets];

  const patch = (change: Partial<ExportSettings>) => {
    setSettings((s) => ({ ...s, ...change }));
    setPresetId("");
  };
  const format = EXPORT_FORMATS[settings.format];
  const rendered = settings.format !== "original";
  const example = photos[0] ? exportFileName(photos[0], settings, 1) : "";
  const minResize = settings.resize.mode === "megapixels" ? 0.1 : 1;
  const resizeInvalid = rendered && settings.resize.mode !== "none" && !(settings.resize.value >= minResize);
  // Lossless batches are held in memory until the ZIP is saved; a folder avoids that.
  const largeZip = !toFolder && photos.length > 10 && (settings.format === "tiff" || settings.format === "png");

  const choosePreset = (id: string) => {
    const preset = presets.find((p) => p.id === id);
    if (preset) setSettings(structuredClone(preset.settings));
    setPresetId(id);
  };

  const onExport = async () => {
    setError(null);
    let destination: ExportDestination = { kind: "download" };
    if (toFolder && window.showDirectoryPicker) {
      try {
        destination = { kind: "folder", handle: await window.showDirectoryPicker({ mode: "readwrite", id: "export" }) };
      } catch (e) {
        if ((e as DOMException).name === "AbortError") return; // the user closed the folder picker
        setError((e as Error).message);
        return;
      }
    }
    start(photoIds, settings, destination);
    onClose();
  };

  return (
    <Dialog
      title={`Export ${photos.length} photo${photos.length === 1 ? "" : "s"}`}
      onClose={onClose}
      wide
      footer={
        <>
          {(error || resizeInvalid) && (
            <span className="mr-auto self-center text-xs text-danger" role="alert">
              {error ?? `Enter a size of at least ${minResize} ${RESIZE_MODES[settings.resize.mode].unit}.`}
            </span>
          )}
          <Button onClick={onClose}>Cancel</Button>
          <Button variant="primary" icon="export" disabled={photos.length === 0 || resizeInvalid} onClick={() => void onExport()} data-testid="start-export">
            Export
          </Button>
        </>
      }
    >
      <div className="grid gap-4 text-xs sm:grid-cols-[180px_1fr]">
        <section aria-label="Export presets" className="space-y-1">
          <h3 className="pb-1 text-[10px] font-semibold uppercase tracking-wider text-faint">Presets</h3>
          <ul className="space-y-0.5">
            {presets.map((p) => (
              <li key={p.id} className="group flex items-center">
                <button
                  type="button"
                  aria-pressed={presetId === p.id}
                  onClick={() => choosePreset(p.id)}
                  className={`min-w-0 flex-1 truncate rounded px-2 py-1 text-left pointer-coarse:py-2.5 ${presetId === p.id ? "bg-panel-3 text-text" : "text-dim hover:bg-panel-2 hover:text-text"}`}
                >
                  {p.name}
                </button>
                {!p.builtIn && (
                  <button
                    type="button"
                    aria-label={`Delete preset ${p.name}`}
                    className="px-1 text-faint opacity-0 hover:text-danger group-hover:opacity-100 focus:opacity-100"
                    onClick={() => void deletePreset(p.id)}
                  >
                    ×
                  </button>
                )}
              </li>
            ))}
          </ul>
          <Button
            icon="plus"
            className="mt-2 w-full"
            onClick={() => {
              const name = window.prompt("Export preset name");
              if (name?.trim()) void savePreset(name.trim(), settings).then((p) => setPresetId(p.id));
            }}
          >
            Save as preset
          </Button>
        </section>

        <div className="space-y-4">
          <fieldset className="space-y-2">
            <legend className="pb-1 font-semibold">File</legend>
            <Field label="Format">
              <select
                className="input"
                aria-label="Format"
                value={settings.format}
                onChange={(e) => patch({ format: e.target.value as ExportFormat })}
              >
                {(Object.keys(EXPORT_FORMATS) as ExportFormat[]).map((f) => (
                  <option key={f} value={f}>
                    {EXPORT_FORMATS[f].label}
                  </option>
                ))}
              </select>
            </Field>
            {format.lossy && (
              <Field label={`Quality: ${settings.quality}`}>
                <input
                  type="range"
                  className="pro-slider w-full"
                  aria-label="Quality"
                  min={1}
                  max={100}
                  value={settings.quality}
                  onChange={(e) => patch({ quality: Number(e.target.value) })}
                />
              </Field>
            )}
            {format.bitDepths.length > 1 && (
              <div className="flex items-center gap-2">
                <span className="text-dim">Bit depth</span>
                <Segmented
                  label="Bit depth"
                  options={[
                    { value: "8", label: "8-bit" },
                    { value: "16", label: "16-bit" },
                  ]}
                  value={String(effectiveBitDepth(settings)) as "8" | "16"}
                  onChange={(v) => patch({ bitDepth: v === "16" ? 16 : 8 })}
                />
              </div>
            )}
            {!rendered && <p className="text-faint">The imported files are copied unchanged, without edits.</p>}
          </fieldset>

          {rendered && (
            <>
              <fieldset className="space-y-2">
                <legend className="pb-1 font-semibold">Colour</legend>
                <Field label="Colour space" hint="The ICC profile is always embedded.">
                  <select className="input" aria-label="Colour space" value={settings.colorSpace} onChange={(e) => patch({ colorSpace: e.target.value as OutputSpace })}>
                    {(Object.keys(OUTPUT_SPACES) as OutputSpace[]).map((s) => (
                      <option key={s} value={s}>
                        {OUTPUT_SPACES[s].label}
                      </option>
                    ))}
                  </select>
                </Field>
              </fieldset>

              <fieldset className="space-y-2">
                <legend className="pb-1 font-semibold">Size &amp; sharpening</legend>
                <div className="grid grid-cols-2 gap-2">
                  <Field label="Resize">
                    <select
                      className="input"
                      aria-label="Resize"
                      value={settings.resize.mode}
                      onChange={(e) => {
                        const mode = e.target.value as ResizeMode;
                        patch({ resize: { ...settings.resize, mode, value: mode === "megapixels" ? 12 : settings.resize.mode === "megapixels" ? 2048 : settings.resize.value } });
                      }}
                    >
                      {(Object.keys(RESIZE_MODES) as ResizeMode[]).map((m) => (
                        <option key={m} value={m}>
                          {RESIZE_MODES[m].label}
                        </option>
                      ))}
                    </select>
                  </Field>
                  {settings.resize.mode !== "none" && (
                    <Field label={`Size (${RESIZE_MODES[settings.resize.mode].unit})`}>
                      <input
                        className="input"
                        type="number"
                        aria-label="Resize value"
                        min={minResize}
                        step={settings.resize.mode === "megapixels" ? 0.1 : 1}
                        value={settings.resize.value}
                        onChange={(e) => patch({ resize: { ...settings.resize, value: Number(e.target.value) } })}
                      />
                    </Field>
                  )}
                </div>
                {settings.resize.mode !== "none" && (
                  <label className="flex items-center gap-2">
                    <input
                      type="checkbox"
                      checked={settings.resize.dontEnlarge}
                      onChange={(e) => patch({ resize: { ...settings.resize, dontEnlarge: e.target.checked } })}
                    />
                    Don&apos;t enlarge
                  </label>
                )}
                <div className="flex items-center gap-2">
                  <span className="text-dim">Output sharpening</span>
                  <Segmented
                    label="Output sharpening"
                    options={(Object.keys(SHARPENING) as OutputSharpening[]).map((v) => ({ value: v, label: SHARPENING[v] }))}
                    value={settings.sharpening}
                    onChange={(sharpening) => patch({ sharpening })}
                  />
                </div>
              </fieldset>

              <fieldset className="space-y-2">
                <legend className="pb-1 font-semibold">Metadata</legend>
                <select className="input" aria-label="Metadata" value={settings.metadata} onChange={(e) => patch({ metadata: e.target.value as MetadataMode })}>
                  {(Object.keys(METADATA_MODES) as MetadataMode[]).map((m) => (
                    <option key={m} value={m}>
                      {METADATA_MODES[m]}
                    </option>
                  ))}
                </select>
              </fieldset>

              <fieldset className="space-y-2">
                <legend className="pb-1 font-semibold">Watermark</legend>
                <label className="flex items-center gap-2">
                  <input
                    type="checkbox"
                    checked={settings.watermark.enabled}
                    onChange={(e) => patch({ watermark: { ...settings.watermark, enabled: e.target.checked } })}
                  />
                  Add a text watermark
                </label>
                {settings.watermark.enabled && (
                  <div className="grid grid-cols-2 gap-2">
                    <Field label="Text">
                      <input
                        className="input"
                        aria-label="Watermark text"
                        value={settings.watermark.text}
                        onChange={(e) => patch({ watermark: { ...settings.watermark, text: e.target.value } })}
                      />
                    </Field>
                    <Field label="Position">
                      <select
                        className="input"
                        value={settings.watermark.position}
                        onChange={(e) => patch({ watermark: { ...settings.watermark, position: e.target.value as WatermarkPosition } })}
                      >
                        {(Object.keys(POSITIONS) as WatermarkPosition[]).map((p) => (
                          <option key={p} value={p}>
                            {POSITIONS[p]}
                          </option>
                        ))}
                      </select>
                    </Field>
                    <Field label={`Size: ${settings.watermark.size} %`}>
                      <input
                        type="range"
                        className="pro-slider w-full"
                        min={1}
                        max={25}
                        value={settings.watermark.size}
                        onChange={(e) => patch({ watermark: { ...settings.watermark, size: Number(e.target.value) } })}
                      />
                    </Field>
                    <Field label={`Opacity: ${settings.watermark.opacity} %`}>
                      <input
                        type="range"
                        className="pro-slider w-full"
                        min={5}
                        max={100}
                        value={settings.watermark.opacity}
                        onChange={(e) => patch({ watermark: { ...settings.watermark, opacity: Number(e.target.value) } })}
                      />
                    </Field>
                    <div className="flex items-center gap-2">
                      <span className="text-dim">Colour</span>
                      <Segmented
                        label="Watermark colour"
                        options={[
                          { value: "white", label: "White" },
                          { value: "black", label: "Black" },
                        ]}
                        value={settings.watermark.color}
                        onChange={(color) => patch({ watermark: { ...settings.watermark, color } })}
                      />
                    </div>
                  </div>
                )}
              </fieldset>
            </>
          )}

          <fieldset className="space-y-2">
            <legend className="pb-1 font-semibold">File naming &amp; destination</legend>
            <Field label="File name" hint={`Tokens: {name} {seq:3} {date:YYYY-MM-DD} {camera} {folder} {title}. Example: ${example}`}>
              <input className="input" aria-label="File name" value={settings.fileName} onChange={(e) => patch({ fileName: e.target.value })} />
            </Field>
            <div className="flex items-center gap-2">
              <span className="text-dim">Save to</span>
              <Segmented
                label="Destination"
                options={[
                  { value: "download", label: photos.length > 1 ? "Download (ZIP)" : "Download" },
                  ...(canExportToFolder() ? [{ value: "folder" as const, label: "Choose folder…" }] : []),
                ]}
                value={toFolder ? "folder" : "download"}
                onChange={(v) => setToFolder(v === "folder")}
              />
            </div>
            {largeZip && (
              <p className="text-warn">
                {photos.length} {EXPORT_FORMATS[settings.format].label} files are collected in memory for the ZIP. For large batches, choose a folder
                {canExportToFolder() ? "" : " (needs a Chromium-based desktop browser)"}.
              </p>
            )}
          </fieldset>
        </div>
      </div>
    </Dialog>
  );
}
