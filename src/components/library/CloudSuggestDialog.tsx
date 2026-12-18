"use client";

import { useEffect, useRef, useState } from "react";
import {
  CLOUD_AI_KEY,
  CLOUD_AI_MODEL,
  CLOUD_AI_PROVIDER,
  CLOUD_IMAGE_SIZE,
  cloudAiReady,
  imageForCloud,
  readCloudAiSettings,
  suggestMetadata,
  type CloudAiSettings,
  type MetadataSuggestion,
} from "@/modules/ai";
import { applyKeywordChange, getPreviews, getValue, setValue, type Photo } from "@/modules/catalog";
import { useCatalog } from "@/state/catalogStore";
import { getDb } from "@/state/db";
import { Button } from "../ui/Button";
import { Dialog } from "../ui/Dialog";
import { Field } from "../ui/Field";

/**
 * Cloud AI suggestions for one photo's title, caption and keywords (opt-in). Without a saved API
 * key nothing can be sent; with a key, the user first agrees to what is sent. The suggestions are
 * shown for review and only what the user keeps is written to the photo.
 */
export function CloudSuggestDialog({ photo, onClose }: { photo: Photo; onClose(): void }) {
  const update = useCatalog((s) => s.update);
  const [settings, setSettings] = useState<CloudAiSettings | null | undefined>(undefined);
  const [keyText, setKeyText] = useState("");
  const [agreed, setAgreed] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [suggestion, setSuggestion] = useState<MetadataSuggestion | null>(null);
  const [keep, setKeep] = useState<{ title: boolean; caption: boolean; keywords: Set<string> }>({ title: true, caption: true, keywords: new Set() });
  const request = useRef<AbortController | null>(null);

  useEffect(() => {
    let live = true;
    void getDb()
      .then((db) => getValue(db, CLOUD_AI_KEY))
      .then((stored) => live && setSettings(readCloudAiSettings(stored)));
    return () => {
      live = false;
      request.current?.abort();
    };
  }, []);

  const store = async (next: CloudAiSettings | null) => {
    await setValue(await getDb(), CLOUD_AI_KEY, next);
    setSettings(next);
  };

  const suggest = async () => {
    if (!cloudAiReady(settings ?? null)) return;
    setBusy(true);
    setError(null);
    setSuggestion(null);
    const controller = new AbortController();
    request.current = controller;
    try {
      const previews = await getPreviews(await getDb(), photo.id);
      if (!previews) throw new Error("This photo has no preview yet.");
      const image = await imageForCloud(previews.preview);
      const result = await suggestMetadata(image, settings!, controller.signal);
      setSuggestion(result);
      // A title or caption the photo already has is replaced only if the user ticks it.
      setKeep({
        title: !!result.title && !photo.metadata.title,
        caption: !!result.caption && !photo.metadata.caption,
        keywords: new Set(result.keywords.filter((k) => !hasKeyword(photo, k))),
      });
    } catch (e) {
      if (!controller.signal.aborted) setError((e as Error).message || String(e));
    } finally {
      if (request.current === controller) request.current = null;
      setBusy(false);
    }
  };

  const apply = async () => {
    if (!suggestion) return;
    const added = suggestion.keywords.filter((k) => keep.keywords.has(k));
    // Keywords the photo has in another letter case are not added again.
    await update([photo.id], (p) => ({
      metadata: {
        ...p.metadata,
        ...(keep.title && suggestion.title ? { title: suggestion.title } : {}),
        ...(keep.caption && suggestion.caption ? { caption: suggestion.caption } : {}),
        keywords: applyKeywordChange(
          p.metadata.keywords ?? [],
          added.filter((k) => !hasKeyword(p, k)),
          [],
        ),
      },
    }));
    onClose();
  };

  const ready = cloudAiReady(settings ?? null);
  return (
    <Dialog
      title="Suggest title, caption and keywords"
      onClose={onClose}
      footer={
        <>
          {settings && (
            <Button
              variant="danger"
              className="mr-auto"
              onClick={() => {
                request.current?.abort();
                void store(null).then(() => setSuggestion(null));
              }}
            >
              Forget key
            </Button>
          )}
          <Button onClick={onClose}>{suggestion ? "Discard" : "Close"}</Button>
          {suggestion ? (
            <Button variant="primary" onClick={() => void apply()} data-testid="apply-suggestion">
              Apply to photo
            </Button>
          ) : (
            <Button variant="primary" disabled={!ready || busy} onClick={() => void suggest()} data-testid="request-suggestion">
              {busy ? "Asking…" : "Suggest"}
            </Button>
          )}
        </>
      }
    >
      <div className="space-y-3 text-xs">
        {settings === undefined ? (
          <p className="text-dim">Loading…</p>
        ) : !settings ? (
          <form
            className="space-y-2"
            onSubmit={(e) => {
              e.preventDefault();
              const next = readCloudAiSettings({ apiKey: keyText, consentedAt: null });
              if (next) void store(next);
            }}
          >
            <p className="text-dim">
              Cloud AI is off. It uses your own {CLOUD_AI_PROVIDER} API key (from the Claude Console); the key is kept in this browser only and is
              never synced.
            </p>
            <Field label="API key">
              <input className="input" type="password" autoComplete="off" aria-label="API key" value={keyText} onChange={(e) => setKeyText(e.target.value)} />
            </Field>
            <Button type="submit" disabled={!keyText.trim()}>
              Save key on this device
            </Button>
          </form>
        ) : !ready ? (
          <div className="space-y-2" data-testid="cloud-consent">
            <p>Before anything is sent, check what this does:</p>
            <ul className="list-disc space-y-1 pl-5 text-dim">
              <li>
                For each photo you ask about, one JPEG of the photo as edited, at most {CLOUD_IMAGE_SIZE} px, is sent to the {CLOUD_AI_PROVIDER} API
                (model {CLOUD_AI_MODEL}, or a fallback Claude model the API picks if that one declines) with your API key. No file name, metadata or location is sent.
              </li>
              <li>Requests are billed to your API account and handled under Anthropic&apos;s terms and data retention.</li>
              <li>Nothing is sent in the background: only when you press Suggest.</li>
            </ul>
            <label className="flex items-center gap-2">
              <input type="checkbox" checked={agreed} onChange={(e) => setAgreed(e.target.checked)} />I agree to send photos this way
            </label>
            <Button disabled={!agreed} onClick={() => void store({ ...settings, consentedAt: Date.now() })}>
              Turn on cloud AI
            </Button>
          </div>
        ) : suggestion ? (
          <div className="space-y-2" data-testid="cloud-suggestion">
            <p className="text-faint">Suggested by {CLOUD_AI_PROVIDER}. Keep what fits; it can be wrong.</p>
            {suggestion.title && (
              <label className="flex items-start gap-2">
                <input type="checkbox" checked={keep.title} onChange={(e) => setKeep({ ...keep, title: e.target.checked })} aria-label="Keep title" />
                <span>
                  <span className="text-faint">Title: </span>
                  {suggestion.title}
                  {photo.metadata.title && <span className="block text-faint">Replaces: {photo.metadata.title}</span>}
                </span>
              </label>
            )}
            {suggestion.caption && (
              <label className="flex items-start gap-2">
                <input type="checkbox" checked={keep.caption} onChange={(e) => setKeep({ ...keep, caption: e.target.checked })} aria-label="Keep caption" />
                <span>
                  <span className="text-faint">Caption: </span>
                  {suggestion.caption}
                  {photo.metadata.caption && <span className="block text-faint">Replaces: {photo.metadata.caption}</span>}
                </span>
              </label>
            )}
            <fieldset className="flex flex-wrap gap-1.5" aria-label="Suggested keywords">
              {suggestion.keywords.map((k) => (
                <label key={k} className={`flex items-center gap-1 rounded border px-1.5 py-0.5 ${keep.keywords.has(k) ? "border-accent" : "border-line text-faint"}`}>
                  <input
                    type="checkbox"
                    // A keyword the photo already has (in any letter case) is not added again.
                    disabled={hasKeyword(photo, k)}
                    checked={keep.keywords.has(k)}
                    onChange={(e) => {
                      const next = new Set(keep.keywords);
                      if (e.target.checked) next.add(k);
                      else next.delete(k);
                      setKeep({ ...keep, keywords: next });
                    }}
                  />
                  {k}
                  {hasKeyword(photo, k) && <span className="text-faint">(already on photo)</span>}
                </label>
              ))}
            </fieldset>
          </div>
        ) : (
          <p className="text-dim">Sends this photo to {CLOUD_AI_PROVIDER} and shows what it suggests; nothing is changed until you apply it.</p>
        )}
        {error && (
          <p className="text-danger" role="alert">
            {error}
          </p>
        )}
      </div>
    </Dialog>
  );
}

/** True when the photo already has this keyword, in any letter case. */
function hasKeyword(photo: Photo, keyword: string): boolean {
  const k = keyword.toLowerCase();
  return (photo.metadata.keywords ?? []).some((existing) => existing.toLowerCase() === k);
}
