"use client";

import { useEffect, useMemo, useRef, useState } from "react";
import { aiMasks } from "@/modules/ai";
import { buildRenderParams, DetailRenderer, downscaleImage, FillPrefetcher, STATS_PROXY_SIZE, type DevelopSettings } from "@/modules/develop";
import type { FloatImage, PixelRect } from "@/modules/develop";
import { decodeForDevelop } from "@/modules/import";
import { useDevelop } from "@/state/developStore";
import { loadOriginal } from "@/state/originals";

/** Photos above this many pixels never get full-resolution detail. */
export const MAX_DETAIL_PIXELS = 50_000_000;
/** Bytes a decoded source takes per pixel (RGBA, 32-bit float). */
const BYTES_PER_PIXEL = 16;

/**
 * The largest photo (in pixels) whose full-resolution source this device may hold: at most an
 * eighth of its memory where the browser tells (Chromium: navigator.deviceMemory, in GiB, at
 * most 8); otherwise phones and tablets (coarse pointer) are counted as 2 GiB and others as 8.
 */
export function detailPixelLimit(deviceMemoryGiB: number | undefined, coarsePointer: boolean): number {
  const gib = deviceMemoryGiB ?? (coarsePointer ? 2 : 8);
  return Math.min(MAX_DETAIL_PIXELS, Math.floor((gib * 2 ** 30) / 8 / BYTES_PER_PIXEL));
}

function deviceDetailPixelLimit(): number {
  if (typeof window === "undefined") return 0;
  const memory = (navigator as Navigator & { deviceMemory?: number }).deviceMemory;
  return detailPixelLimit(memory, window.matchMedia?.("(pointer: coarse)").matches ?? false);
}
/** The detail is rendered this long after the view or the settings stop changing. */
const DETAIL_DELAY_MS = 150;

/** What a detail render was made for: a later change to any of these makes it stale. */
interface RenderedFor {
  photoId: string;
  /** The settings object itself: the store replaces it on every change. */
  settings: DevelopSettings;
  overlayMaskId: string | null;
}

interface Props {
  /** Where the whole output is drawn in the viewport (CSS pixels). */
  rect: { left: number; top: number; width: number; height: number };
  /** Size of the viewport (CSS pixels). */
  box: [number, number];
  /** Pixel size of the preview frame on screen. */
  previewSize: [number, number];
  /**
   * Whether the user zoomed in past "fit". At fit the full-resolution original is never loaded:
   * it costs up to a gigabyte or more per photo, for a sharpness gain hardly visible at that size.
   */
  zoomedIn: boolean;
  /** The settings shown, or null when no detail may be shown (before/after, crop tool, CPU preview…). */
  settings: DevelopSettings | null;
  overlayMaskId: string | null;
}

/**
 * Full-resolution detail over the Develop preview. The preview is rendered from a copy of at
 * most 2560 px; once the user zooms in past "fit" and the preview is enlarged on screen (beyond
 * one preview pixel per device pixel), the visible part is rendered again from the full-resolution original and drawn on top,
 * so what is checked at 100 % and above is the photo's own detail. The detail follows the view
 * as it pans and is rendered anew once the view and the settings rest; after a settings change
 * the stale detail is hidden at once.
 */
export function DetailView({ rect, box, previewSize, zoomedIn, settings, overlayMaskId }: Props) {
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const renderer = useRef<DetailRenderer | null>(null);
  const fills = useRef<FillPrefetcher | null>(null);
  const [fillsDone, setFillsDone] = useState(0);
  const photo = useDevelop((s) => s.photo);
  const previewSource = useDevelop((s) => s.source);
  const [full, setFull] = useState<{ photoId: string; image: FloatImage | null } | null>(null);
  /** What the canvas shows: the output pixels it holds, of an output of `outSize`, rendered for `of`. */
  const [shown, setShown] = useState<{ win: PixelRect; outSize: [number, number]; of: RenderedFor } | null>(null);

  const dpr = typeof window === "undefined" ? 1 : window.devicePixelRatio || 1;
  const enlarged = previewSize[0] > 0 && (rect.width / previewSize[0]) * dpr > 1.01;
  const wanted = !!settings && !!photo && zoomedIn && enlarged;
  const photoId = photo?.id ?? null;
  const fullImage = full && full.photoId === photoId ? full.image : null;

  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    try {
      renderer.current = new DetailRenderer(canvas);
    } catch (e) {
      console.warn("No full-resolution detail:", e);
      return;
    }
    const prefetcher = new FillPrefetcher(() => setFillsDone((n) => n + 1));
    fills.current = prefetcher;
    return () => {
      renderer.current?.dispose();
      renderer.current = null;
      prefetcher.dispose();
      fills.current = null;
    };
  }, []);

  // Another photo: let the previous photo's full-resolution source and detail go at once.
  if (full && full.photoId !== photoId) setFull(null);
  if (shown && shown.of.photoId !== photoId) setShown(null);
  const currentPhoto = useRef(photoId);
  useEffect(() => {
    currentPhoto.current = photoId;
    // The fill prefetcher holds on to the last image it was given (the previous photo's).
    fills.current?.dispose();
  }, [photoId]);

  // Decode the full-resolution original the first time the detail is wanted for a photo. A
  // decode that has started is let finish even when the view zooms out meanwhile (zooming in
  // again would otherwise start another); only another photo makes its result unwanted.
  const loading = useRef<string | null>(null);
  useEffect(() => {
    if (!wanted || !photo || full?.photoId === photo.id || loading.current === photo.id) return;
    loading.current = photo.id;
    void (async () => {
      let image: FloatImage | null = null;
      try {
        if (photo.width * photo.height <= deviceDetailPixelLimit()) {
          const original = await loadOriginal(photo);
          if (original && currentPhoto.current === photo.id) image = (await decodeForDevelop(original, photo.kind, Infinity)).image;
        }
      } catch (e) {
        console.warn("The full-resolution original could not be decoded:", e);
      }
      if (loading.current === photo.id) loading.current = null;
      if (currentPhoto.current !== photo.id) return;
      // Not larger than the preview: the preview is the photo's full resolution already.
      const preview = useDevelop.getState().source;
      const larger = image && preview && image.width > preview.image.width;
      setFull({ photoId: photo.id, image: larger ? image : null });
    })();
  }, [wanted, photo, full]);

  // Image statistics come from the same small copy as the preview's, so both look the same.
  const proxy = useMemo(() => (previewSource ? downscaleImage(previewSource.image, STATS_PROXY_SIZE) : null), [previewSource]);

  // Stale settings must not stay visible (the detail would contradict the preview around it).
  const current = shown && shown.of.photoId === photoId && shown.of.settings === settings && shown.of.overlayMaskId === overlayMaskId;
  const visible = current && wanted && fullImage ? shown : null;

  const left = Math.round(rect.left);
  const top = Math.round(rect.top);
  const width = Math.round(rect.width);
  useEffect(() => {
    const r = renderer.current;
    if (!r || !wanted || !fullImage || !settings || !proxy || !photoId) return;
    const timer = setTimeout(() => {
      try {
        const ctx = useDevelop.getState().renderContext(fullImage.width, fullImage.height);
        if (!ctx) return;
        const ai = aiMasks.lookup(photoId);
        let params = buildRenderParams(settings, overlayMaskId ? { ...ctx, ai, overlayMaskId } : { ...ctx, ai });
        // AI masks still being computed: the preview asks for them and shows when they arrive.
        if (params.aiPending.length > 0) return;
        if (params.retouch.length > 0 && fills.current) {
          const ready = fills.current.ready(fullImage, params.retouch);
          if (!ready.complete) return; // rendered again when the fills arrive (fillsDone)
          params = { ...params, retouch: [...ready.spots] };
        }
        // The visible output pixels of the full-resolution output.
        const s = width / params.outWidth;
        const x0 = Math.max(0, Math.floor(-left / s));
        const y0 = Math.max(0, Math.floor(-top / s));
        const x1 = Math.min(params.outWidth, Math.ceil((box[0] - left) / s));
        const y1 = Math.min(params.outHeight, Math.ceil((box[1] - top) / s));
        if (x1 <= x0 || y1 <= y0) return;
        const win = { x: x0, y: y0, width: x1 - x0, height: y1 - y0 };
        if (r.render(fullImage, proxy, params, win)) setShown({ win, outSize: [params.outWidth, params.outHeight], of: { photoId, settings, overlayMaskId } });
      } catch (e) {
        console.warn("The full-resolution detail could not be rendered:", e);
        setShown(null);
      }
    }, DETAIL_DELAY_MS);
    return () => clearTimeout(timer);
  }, [wanted, fullImage, settings, overlayMaskId, proxy, photoId, left, top, width, box, fillsDone]);

  // Placed on whole device pixels: at 100 % each output pixel then lands on one screen pixel,
  // not blurred across two.
  const s = visible ? rect.width / visible.outSize[0] : 0;
  const snap = (v: number) => Math.round(v * dpr) / dpr;
  return (
    <canvas
      ref={canvasRef}
      data-testid="detail-canvas"
      data-window={visible ? `${visible.win.x},${visible.win.y},${visible.win.width},${visible.win.height}` : undefined}
      data-output={visible ? `${visible.outSize[0]},${visible.outSize[1]}` : undefined}
      className={`pointer-events-none absolute left-0 top-0 origin-top-left ${visible ? "" : "hidden"}`}
      style={
        visible
          ? {
              width: snap(visible.win.width * s),
              height: snap(visible.win.height * s),
              transform: `translate(${snap(rect.left + visible.win.x * s)}px, ${snap(rect.top + visible.win.y * s)}px)`,
              imageRendering: s * dpr >= 2 ? "pixelated" : "auto",
            }
          : undefined
      }
    />
  );
}
