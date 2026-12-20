"use client";

import { useCallback, useEffect, useLayoutEffect, useRef, useState, useSyncExternalStore } from "react";
import { aiMasks } from "@/modules/ai";
import { segmentationInput } from "@/modules/ai";
import { AI_TARGET_LABELS, type AiTarget } from "@/modules/ai";
import { developsAsRaw } from "@/modules/catalog";
import { FillPrefetcher } from "@/modules/develop";
import { computeHistogram } from "@/modules/develop";
import { buildRenderParams, type RenderParams } from "@/modules/develop";
import { createPreviewRenderer, previewRendererKind, type PreviewRenderer } from "@/modules/develop";
import { beforeSettings } from "@/modules/develop";
import { deepEqual } from "@/lib/deepEqual";
import { nativeEngine, type RgbaFrame } from "@/lib/nativeEngine";
import { useDevelop } from "@/state/developStore";
import { previewsAreStale, schedulePreviewSave } from "@/state/thumbnails";
import { useMaskEdit } from "@/state/maskEditStore";
import { useView } from "@/state/viewStore";
import { IconButton } from "../ui/Button";
import { CropOverlay } from "./CropOverlay";
import { DetailView } from "./DetailView";
import { MaskOverlay } from "./MaskOverlay";
import { PickOverlay } from "./PickOverlay";
import { RetouchOverlay } from "./RetouchOverlay";
import { SplitDivider } from "./SplitDivider";
import { NativePreview, previewDownscale, rendersNatively, sampleRgb, type Pixels } from "./nativePreview";
import { useRetouchEdit } from "@/state/retouchEditStore";
import { useCropEdit } from "@/state/cropEditStore";
import { addPointColor, usePointColorEdit } from "@/state/pointColorEditStore";

/** Delay after the last edit before the histogram is recomputed. */
const HISTOGRAM_DELAY_MS = 120;
/** Delay after the last committed edit before thumbnails/previews are regenerated. */
const MIN_ZOOM = 0.05;
/** Largest zoom: CSS pixels per pixel of the photo itself. */
const MAX_ZOOM = 8;

/**
 * Develop viewport: renders the open photo with the current settings (WebGL, or CPU fallback;
 * in the app the Rust engine renders RAW photos, see nativePreview.ts), supports zoom (wheel,
 * pinch, double-click), pan (drag), before/after and a before/after split view (the before
 * render is copied into a 2D canvas laid over the GPU canvas and clipped at the divider; it is
 * only rendered again when the before state itself changes).
 * Zoom is expressed relative to the rendered preview image.
 */
const noSubscribe = () => () => {};
const hasNativeEngine = () => nativeEngine() !== null;

/**
 * `onSwipe` is called for a quick horizontal one-finger swipe while the photo is shown at fit
 * size (when zoomed in, a drag pans instead). -1 = previous photo, +1 = next photo.
 */
export function Viewport({ onSwipe }: { onSwipe?: (direction: -1 | 1) => void } = {}) {
  const container = useRef<HTMLDivElement>(null);
  const canvasRef = useRef<HTMLCanvasElement>(null);
  /** Frames from the native engine are drawn here; the browser's renderer owns the other canvas. */
  const nativeCanvasRef = useRef<HTMLCanvasElement>(null);
  const beforeCanvasRef = useRef<HTMLCanvasElement>(null);
  /** What the before canvas holds, so it is only rendered again when that changes. */
  const beforeKey = useRef<{ image: unknown; settings: string } | null>(null);
  const renderer = useRef<PreviewRenderer | null>(null);
  /** Renders frames through the native engine (app only). */
  const native = useRef<NativePreview | null>(null);
  /** The native engine's frame on screen; null while the browser's is shown. */
  const nativeShown = useRef<RgbaFrame | null>(null);
  /** Which renderer drew the frame on screen. */
  const [shownBy, setShownBy] = useState<"native" | "browser">("browser");
  /** Computes remove-spot fills in the background; each finished fill renders again. */
  const fills = useRef<FillPrefetcher | null>(null);
  const [fillsDone, setFillsDone] = useState(0);
  /** Remove spots of the frame on screen are still being filled (they are not drawn yet). */
  const [fillsPending, setFillsPending] = useState(false);
  /** Bumped when an AI mask computation finishes (or fails), to render again. */
  const [aiDone, setAiDone] = useState(0);
  /** AI targets the frame on screen still waits for, or why they failed. */
  const [aiStatus, setAiStatus] = useState<{ pending: AiTarget[]; error: string | null }>({ pending: [], error: null });
  /** The image currently uploaded to the renderer. */
  const uploaded = useRef<unknown>(null);
  const rendererKind = useSyncExternalStore(noSubscribe, previewRendererKind, () => null);
  /** Inside the installable app, where the native engine can render the preview. */
  const inApp = useSyncExternalStore(noSubscribe, hasNativeEngine, () => false);
  const [error, setError] = useState<string | null>(null);
  const [outSize, setOutSize] = useState<[number, number]>([0, 0]);
  const [zoom, setZoom] = useState<number | "fit">("fit");
  const [pan, setPan] = useState<[number, number]>([0, 0]);
  const [box, setBox] = useState<[number, number]>([0, 0]);

  const status = useDevelop((s) => s.status);
  const loadError = useDevelop((s) => s.error);
  const source = useDevelop((s) => s.source);
  const settings = useDevelop((s) => s.settings);
  const preview = useDevelop((s) => s.preview);
  const saveError = useDevelop((s) => s.saveError);
  const docVersion = useDevelop((s) => s.doc?.updatedAt ?? 0);
  const photoId = useDevelop((s) => s.photo?.id ?? null);
  const setHistogram = useDevelop((s) => s.setHistogram);
  /** The mask drawn as a red overlay (the selected one, while "show overlay" is on). */
  const overlayMaskId = useMaskEdit((s) => (s.overlay ? s.maskId : null));
  /** Parameters of the frame on screen (mask handles are drawn in its coordinates). */
  const [frame, setFrame] = useState<{ params: RenderParams; srcSize: [number, number] } | null>(null);
  const spotTool = useRetouchEdit((s) => s.active);
  const pickingPoint = usePointColorEdit((s) => s.picking);
  const cancelPick = useCallback(() => usePointColorEdit.getState().setPicking(false), []);
  const showBefore = useView((s) => s.showBefore);
  const setShowBefore = useView((s) => s.setShowBefore);
  const splitView = useView((s) => s.splitView);
  const setSplitView = useView((s) => s.setSplitView);
  const splitPosition = useView((s) => s.splitPosition);
  const setSplitPosition = useView((s) => s.setSplitPosition);
  const nativeEnabled = useView((s) => s.nativePreview);
  const setNativePreview = useView((s) => s.setNativePreview);
  /** The crop tool shows the edit uncropped with the crop box on top (not the before state or a preview). */
  const cropping = useCropEdit((s) => s.active) && !showBefore && !preview;
  /** The split view is set aside while a preset preview is shown or the crop tool is on. */
  const splitShown = splitView && !preview && !cropping;
  /**
   * The before side follows the committed crop and geometry: while one of them is being dragged
   * it is hidden instead of being rendered again every frame (which would also make the shared
   * renderer redo every healing spot twice per frame).
   */
  const committed = useDevelop((s) => s.doc?.settings ?? null);
  const framingCommitted =
    !!settings && !!committed && deepEqual(settings.crop, committed.crop) && deepEqual(settings.geometry, committed.geometry);
  const [beforeReady, setBeforeReady] = useState(false);
  // Another photo: hide the before canvas at once, it still holds the previous photo.
  const [beforeSource, setBeforeSource] = useState(source);
  if (beforeSource !== source) {
    setBeforeSource(source);
    setBeforeReady(false);
  }

  // Create the renderer for the canvas React owns.
  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    const r = createPreviewRenderer(canvas);
    renderer.current = r;
    const engine = nativeEngine();
    const nativePreview = engine ? new NativePreview(engine) : null;
    native.current = nativePreview;
    const prefetcher = new FillPrefetcher(() => setFillsDone((n) => n + 1));
    fills.current = prefetcher;
    const onLost = (e: Event) => {
      e.preventDefault();
      setError("The graphics processor reset. Reload the page to continue editing.");
    };
    canvas.addEventListener("webglcontextlost", onLost);
    return () => {
      canvas.removeEventListener("webglcontextlost", onLost);
      r.dispose();
      nativePreview?.cancel();
      native.current = null;
      nativeShown.current = null;
      prefetcher.dispose();
      fills.current = null;
      renderer.current = null;
      uploaded.current = null;
      beforeKey.current = null;
    };
  }, []);

  // Track the viewport size for "fit" zoom.
  useEffect(() => {
    const el = container.current;
    if (!el) return;
    const observer = new ResizeObserver(() => setBox([el.clientWidth, el.clientHeight]));
    observer.observe(el);
    return () => observer.disconnect();
  }, []);

  // A newly opened photo starts fitted to the window (state reset during render, React's pattern
  // for "reset state when a prop changes").
  const [zoomSource, setZoomSource] = useState(source);
  if (zoomSource !== source) {
    setZoomSource(source);
    setZoom("fit");
    setPan([0, 0]);
  }

  /**
   * The frame on screen. While a mask overlay is shown, `clean` builds the same frame without
   * the overlay: the histogram, thumbnails and the colour picker must see the photo itself.
   */
  const shownFrame = useRef<{ params: RenderParams; clean: (() => RenderParams) | null } | null>(null);
  /**
   * Pixels of the frame on screen without the mask overlay (the browser renders twice when one
   * is shown; native frames never have one). A native frame may be downscaled (see sampleRgb).
   */
  const cleanPixels = useCallback((): Pixels | null => {
    if (nativeShown.current) return nativeShown.current;
    const r = renderer.current;
    const f = shownFrame.current;
    if (!r || !f?.clean) return r?.readPixels() ?? null;
    r.render(f.clean());
    const pixels = r.readPixels();
    r.render(f.params);
    return pixels;
  }, []);

  const fitScale = outSize[0] && box[0] ? Math.min(box[0] / outSize[0], box[1] / outSize[1]) * 0.96 : 1;
  const scale = zoom === "fit" ? fitScale : zoom;
  const width = outSize[0] * scale;
  const height = outSize[1] * scale;
  const left = (box[0] - width) / 2 + (zoom === "fit" ? 0 : pan[0]);
  const top = (box[1] - height) / 2 + (zoom === "fit" ? 0 : pan[1]);
  /** Preview pixels per pixel of the photo itself (the preview is decoded at most 2560 px). */
  const previewPerPhoto = source ? Math.max(source.image.width, source.image.height) / Math.max(source.fullWidth, source.fullHeight) : 1;
  /** Zoom as shown: 100 % is one pixel of the photo per CSS pixel. */
  const photoScale = scale * previewPerPhoto;
  const dpr = typeof window === "undefined" ? 1 : window.devicePixelRatio || 1;
  /** How much smaller than the frame the native engine may render it: no more pixels than shown. */
  const nativeDownscale = inApp && nativeEnabled && source?.native ? previewDownscale(outSize, [width * dpr, height * dpr]) : 1;

  // Render whenever settings or before/after change, at most once per animation frame.
  const histogramTimer = useRef<ReturnType<typeof setTimeout> | null>(null);
  /** Photo id whose committed edit still has to be captured for its thumbnail. */
  const pendingCapture = useRef<string | null>(null);
  /** Bumped to render (and so capture) again when a capture is requested without a settings change. */
  const [captureRequest, setCaptureRequest] = useState(0);
  useEffect(() => {
    const r = renderer.current;
    if (!r || !source || !settings) return;
    const frame = requestAnimationFrame(() => {
      if (uploaded.current !== source.image) {
        // Another photo: frames the native engine still renders are of the previous one.
        native.current?.cancel();
        nativeShown.current = null;
        if (nativeCanvasRef.current) nativeCanvasRef.current.width = 0;
        try {
          r.setSource(source.image);
          uploaded.current = source.image;
          setError(null);
        } catch (e) {
          setError((e as Error).message);
          return;
        }
      }
      const photoKey = useDevelop.getState().photo?.id;
      const baseCtx = useDevelop.getState().renderContext(r.sourceSize[0], r.sourceSize[1]);
      if (!baseCtx || !photoKey) return;
      const ctx = { ...baseCtx, ai: aiMasks.lookup(photoKey) };
      /**
       * Starts computing the AI planes a frame is missing (in a worker; a running computation is
       * not started twice). Masks that need them are left out of the frame until they arrive.
       */
      const requestAi = (targets: AiTarget[]) => {
        const error = aiMasks.error(photoKey, targets);
        setAiStatus((prev) => (prev.error === error && prev.pending.join() === targets.join() ? prev : { pending: targets, error }));
        if (error || targets.length === 0) return;
        const image = source.image;
        const isRaw = source.isRaw;
        aiMasks.ensure(photoKey, () => segmentationInput(image, isRaw), targets).then(
          () => setAiDone((n) => n + 1),
          (e: unknown) => {
            console.error("AI mask failed:", e);
            setAiDone((n) => n + 1);
          },
        );
      };
      /** The parameters without remove spots whose fill is still being computed (see FillPrefetcher). */
      const withFills = (params: RenderParams) => {
        const image = r.retouchSource;
        if (!image || !fills.current || params.retouch.length === 0) return { params, complete: true };
        const ready = fills.current.ready(image, params.retouch);
        return { params: ready.complete ? params : { ...params, retouch: [...ready.spots] }, complete: ready.complete };
      };
      try {
        if (splitShown && framingCommitted) {
          try {
            renderBefore(r, ctx);
          } catch (e) {
            // Only the before side is lost; the edit itself is still shown.
            console.error("Rendering the before side failed:", e);
          }
        }
        const shown = showBefore ? beforeSettings(settings, source.isRaw) : (preview?.settings ?? settings);
        const editing = shown === settings;
        // The crop tool needs the whole photo, unrotated: the box is drawn rotated on top of it.
        const framed = cropping ? { ...shown, crop: { ...shown.crop, left: 0, top: 0, right: 1, bottom: 1, angle: 0 } } : shown;
        const params = buildRenderParams(framed, editing && overlayMaskId && !cropping ? { ...ctx, overlayMaskId } : ctx);
        requestAi(params.aiPending);
        const overlay = params.masks.some((m) => m.overlay);
        const clean = overlay ? () => withFills(buildRenderParams(framed, ctx)).params : null;

        /** Once a frame of `shownParams` is on screen: overlays, thumbnail capture, histogram. */
        const onShown = (shownParams: RenderParams, complete: boolean, capturePixels: () => Pixels | null | Promise<Pixels | null>) => {
          setOutSize([shownParams.outWidth, shownParams.outHeight]);
          setFrame(editing ? { params: shownParams, srcSize: [r.sourceSize[0], r.sourceSize[1]] } : null);
          const state = useDevelop.getState();
          // A frame still missing remove fills is not captured: the next one, with them, is.
          // An uncropped frame (crop tool) is not what the thumbnail shows: the next cropped one is captured.
          if (
            complete &&
            !cropping &&
            pendingCapture.current &&
            pendingCapture.current === state.photo?.id &&
            state.source?.image === uploaded.current &&
            state.doc &&
            shown === settings &&
            deepEqual(settings, state.doc.settings)
          ) {
            const { id } = state.photo;
            const version = state.doc.updatedAt;
            pendingCapture.current = null;
            void Promise.resolve(capturePixels())
              .then((pixels) => pixels && schedulePreviewSave(id, pixels, version))
              .catch((e: unknown) => console.error("Capturing the preview failed:", e));
          }
          if (histogramTimer.current) clearTimeout(histogramTimer.current);
          histogramTimer.current = setTimeout(() => {
            const pixels = cleanPixels();
            if (pixels) setHistogram(computeHistogram(pixels.data, Math.max(1, Math.floor((pixels.width * pixels.height) / 250_000))));
          }, HISTOGRAM_DELAY_MS);
        };

        const renderInBrowser = () => {
          try {
            const filled = withFills(params);
            r.render(filled.params);
            nativeShown.current = null;
            setShownBy("browser");
            setFillsPending(!filled.complete);
            shownFrame.current = { params: filled.params, clean };
            // A frame without an AI mask that is still being computed is not complete either.
            onShown(filled.params, filled.complete && params.aiPending.length === 0, cleanPixels);
          } catch (e) {
            setError((e as Error).message);
          }
        };

        const photo = source.native;
        if (native.current && rendersNatively(nativeEngine(), nativeEnabled, photo, overlay)) {
          // The browser's renderer may work on a smaller copy than the engine (the CPU renderer).
          const downscale = Math.max(1, Math.floor((nativeDownscale * photo.previewWidth) / r.sourceSize[0]));
          native.current.request({
            photo,
            settings: framed,
            downscale,
            show: (f) => {
              const canvas = nativeCanvasRef.current;
              if (!canvas) return;
              if (canvas.width !== f.width || canvas.height !== f.height) [canvas.width, canvas.height] = [f.width, f.height];
              canvas.getContext("2d")?.putImageData(new ImageData(f.data, f.width, f.height), 0, 0);
              nativeShown.current = f;
              setShownBy("native");
              setFillsPending(false);
              shownFrame.current = { params, clean: null };
              // The catalog's previews need the frame at full size.
              const fullSize = async () => {
                if (downscale === 1) return f;
                const answer = await nativeEngine()!.render(photo, framed, 1);
                return "frame" in answer ? answer.frame : null;
              };
              onShown(params, true, fullSize);
            },
            fallBack: renderInBrowser,
          });
        } else {
          native.current?.cancel();
          renderInBrowser();
        }
      } catch (e) {
        setError((e as Error).message);
        return;
      }
    });
    return () => cancelAnimationFrame(frame);

    /** Renders the before state into the before canvas, unless it already holds it. */
    function renderBefore(r: PreviewRenderer, ctx: Parameters<typeof buildRenderParams>[1]) {
      const canvas = beforeCanvasRef.current;
      if (!canvas || !source || !settings) return;
      const before = beforeSettings(settings, source.isRaw);
      const key = { image: source.image, settings: JSON.stringify(before) };
      if (beforeKey.current?.image === key.image && beforeKey.current.settings === key.settings) return;
      // Nothing stale may stay visible if this render fails (it could even be another photo).
      beforeKey.current = null;
      setBeforeReady(false);
      canvas.width = 0;
      r.render(buildRenderParams(before, ctx));
      const pixels = r.readPixels();
      const context = canvas.getContext("2d");
      if (!pixels || !context) return;
      canvas.width = pixels.width;
      canvas.height = pixels.height;
      context.putImageData(new ImageData(new Uint8ClampedArray(pixels.data), pixels.width, pixels.height), 0, 0);
      beforeKey.current = key;
      setBeforeReady(true);
    }
  }, [source, settings, preview, showBefore, splitShown, cropping, framingCommitted, setHistogram, captureRequest, overlayMaskId, cleanPixels, fillsDone, aiDone, nativeEnabled, nativeDownscale]);

  // After a committed edit, the next frame that shows exactly the committed settings of this
  // photo is captured for its catalog thumbnail and preview. Opening a photo is not an edit, but
  // its stored previews may be out of date (settings pasted from another photo): then capture too.
  const seenDoc = useRef<{ photoId: string | null; version: number }>({ photoId: null, version: 0 });
  useEffect(() => {
    const previous = seenDoc.current;
    seenDoc.current = { photoId, version: docVersion };
    if (previous.photoId !== photoId) pendingCapture.current = null;
    if (!photoId || docVersion === 0) return;
    if (previous.photoId === photoId && previous.version !== 0) {
      if (docVersion !== previous.version) pendingCapture.current = photoId;
      return;
    }
    // The edit document of a newly opened photo just loaded.
    const { doc, photo } = useDevelop.getState();
    if (!doc || doc.photoId !== photoId) return;
    void previewsAreStale(doc, !!photo && developsAsRaw(photo))
      .then((stale) => {
        if (!stale || seenDoc.current.photoId !== photoId || seenDoc.current.version !== docVersion) return;
        pendingCapture.current = photoId;
        setCaptureRequest((n) => n + 1);
      })
      .catch(() => undefined);
  }, [docVersion, photoId]);

  /**
   * The view as last placed. Zoom events (wheel, trackpad, pinch) can arrive faster than the view
   * re-renders: placeAt updates this at once, and every render sets it to what is shown, so each
   * event builds on the newest view instead of a stale one.
   */
  const view = useRef({ scale, left, top });
  useLayoutEffect(() => {
    view.current = { scale, left, top };
  });

  /** Shows the image at `next` scale with image point (ix, iy) at viewport point (cx, cy). */
  const placeAt = useCallback(
    (next: number, ix: number, iy: number, cx: number, cy: number) => {
      const clamped = Math.min(MAX_ZOOM / previewPerPhoto, Math.max(MIN_ZOOM, next));
      const newLeft = cx - ix * clamped;
      const newTop = cy - iy * clamped;
      view.current = { scale: clamped, left: newLeft, top: newTop };
      setPan([newLeft - (box[0] - outSize[0] * clamped) / 2, newTop - (box[1] - outSize[1] * clamped) / 2]);
      setZoom(clamped);
    },
    [box, outSize, previewPerPhoto],
  );
  /** Zooms by `factor`, keeping the image point under (cx, cy) fixed. */
  const zoomAt = useCallback(
    (factor: number, cx: number, cy: number) => {
      const v = view.current;
      placeAt(v.scale * factor, (cx - v.left) / v.scale, (cy - v.top) / v.scale, cx, cy);
    },
    [placeAt],
  );

  // Pointer handling: one pointer pans, two pointers pinch-zoom.
  const pointers = useRef(new Map<number, { x: number; y: number }>());
  /**
   * A pinch is computed from its start (finger distance, scale and the image point between the
   * fingers), not step by step: moves can arrive faster than the view re-renders, and stepping
   * from a scale that is not yet rendered would lose zoom.
   */
  const pinch = useRef<{ distance: number; scale: number; ix: number; iy: number } | null>(null);
  const swipe = useRef<{ x: number; y: number; time: number } | null>(null);
  /** Starts a pinch from the two fingers down now (also when a third finger lifts). */
  const startPinch = () => {
    const [a, b] = [...pointers.current.values()];
    const rect = container.current!.getBoundingClientRect();
    const v = view.current;
    const mx = (a.x + b.x) / 2 - rect.left;
    const my = (a.y + b.y) / 2 - rect.top;
    pinch.current = { distance: Math.hypot(a.x - b.x, a.y - b.y), scale: v.scale, ix: (mx - v.left) / v.scale, iy: (my - v.top) / v.scale };
  };
  const onPointerDown = (e: React.PointerEvent) => {
    (e.currentTarget as Element).setPointerCapture(e.pointerId);
    pointers.current.set(e.pointerId, { x: e.clientX, y: e.clientY });
    swipe.current = pointers.current.size === 1 && e.pointerType === "touch" ? { x: e.clientX, y: e.clientY, time: e.timeStamp } : null;
    if (pointers.current.size === 2) startPinch();
    else if (pointers.current.size > 2) pinch.current = null;
  };
  const onPointerMove = (e: React.PointerEvent) => {
    const prev = pointers.current.get(e.pointerId);
    if (!prev) return;
    const point = { x: e.clientX, y: e.clientY };
    pointers.current.set(e.pointerId, point);
    if (pointers.current.size === 2 && pinch.current) {
      const [a, b] = [...pointers.current.values()];
      const distance = Math.hypot(a.x - b.x, a.y - b.y);
      const rect = container.current!.getBoundingClientRect();
      const start = pinch.current;
      placeAt(start.scale * (distance / start.distance), start.ix, start.iy, (a.x + b.x) / 2 - rect.left, (a.y + b.y) / 2 - rect.top);
    } else if (pointers.current.size === 1 && zoom !== "fit") {
      setPan(([x, y]) => [x + point.x - prev.x, y + point.y - prev.y]);
    }
  };
  const onPointerUp = (e: React.PointerEvent) => {
    const start = swipe.current;
    if (start && e.type === "pointerup" && pointers.current.size === 1 && zoom === "fit" && onSwipe) {
      const dx = e.clientX - start.x;
      const dy = e.clientY - start.y;
      if (Math.abs(dx) > 60 && Math.abs(dy) < Math.abs(dx) / 2 && e.timeStamp - start.time < 600) onSwipe(dx < 0 ? 1 : -1);
    }
    if (pointers.current.size > 1) swipe.current = null;
    pointers.current.delete(e.pointerId);
    if (pointers.current.size === 2) startPinch();
    else pinch.current = null;
  };

  // The wheel listener is attached once and calls the latest zoomAt through a ref: re-attaching
  // it after each change would leave events between a commit and the effect on the old one.
  const zoomAtRef = useRef(zoomAt);
  useLayoutEffect(() => {
    zoomAtRef.current = zoomAt;
  });
  useEffect(() => {
    const el = container.current;
    if (!el) return;
    const onWheel = (e: WheelEvent) => {
      e.preventDefault();
      const rect = el.getBoundingClientRect();
      zoomAtRef.current(Math.exp(-e.deltaY * 0.0015), e.clientX - rect.left, e.clientY - rect.top);
    };
    el.addEventListener("wheel", onWheel, { passive: false });
    return () => el.removeEventListener("wheel", onWheel);
  }, []);

  const message = error ?? (status === "error" ? loadError : null);
  const canvasStyle = { width, height, transform: `translate(${left}px, ${top}px)`, imageRendering: scale >= 2 ? "pixelated" : "auto" } as const;
  return (
    <div className="relative flex h-full flex-col">
      <div
        ref={container}
        className="relative min-h-0 flex-1 touch-none overflow-hidden bg-app"
        onPointerDown={onPointerDown}
        onPointerMove={onPointerMove}
        onPointerUp={onPointerUp}
        onPointerCancel={onPointerUp}
        onDoubleClick={(e) => {
          if (zoom === "fit") {
            const rect = container.current!.getBoundingClientRect();
            zoomAt(1 / photoScale, e.clientX - rect.left, e.clientY - rect.top); // 100 %
          } else {
            setZoom("fit");
            setPan([0, 0]);
          }
        }}
        data-testid="viewport"
        data-preview-engine={shownBy}
      >
        <canvas
          ref={canvasRef}
          data-testid="develop-canvas"
          className={`absolute left-0 top-0 origin-top-left ${status === "ready" && !message && shownBy === "browser" ? "" : "invisible"}`}
          style={canvasStyle}
        />
        <canvas
          ref={nativeCanvasRef}
          data-testid="native-canvas"
          className={`absolute left-0 top-0 origin-top-left ${status === "ready" && !message && shownBy === "native" ? "" : "invisible"}`}
          style={canvasStyle}
        />
        <DetailView
          rect={{ left, top, width, height }}
          box={box}
          previewSize={outSize}
          zoomedIn={zoom !== "fit"}
          settings={
            !showBefore && !splitShown && !cropping && !preview && status === "ready" && !message && rendererKind === "webgl" ? settings : null
          }
          overlayMaskId={overlayMaskId}
        />
        <canvas
          ref={beforeCanvasRef}
          data-testid="before-canvas"
          className={`pointer-events-none absolute left-0 top-0 origin-top-left ${splitShown && framingCommitted && beforeReady && status === "ready" && !message ? "" : "hidden"}`}
          style={{ ...canvasStyle, clipPath: `inset(0 ${(1 - splitPosition) * 100}% 0 0)` }}
        />
        {status === "ready" && !message && frame && cropping && <CropOverlay params={frame.params} srcSize={frame.srcSize} rect={{ left, top, width, height }} />}
        {status === "ready" && !message && frame && !cropping && spotTool && (
          <RetouchOverlay params={frame.params} srcSize={frame.srcSize} rect={{ left, top, width, height }} />
        )}
        {status === "ready" && !message && frame && !cropping && !spotTool && (
          <MaskOverlay
            params={frame.params}
            srcSize={frame.srcSize}
            rect={{ left, top, width, height }}
            samplePixel={(ox, oy) => {
              const pixels = cleanPixels();
              return pixels && sampleRgb(pixels, ox, oy, frame.params.outWidth);
            }}
          />
        )}
        {status === "ready" && !message && frame && pickingPoint && (
          <PickOverlay
            outSize={[frame.params.outWidth, frame.params.outHeight]}
            rect={{ left, top, width, height }}
            onCancel={cancelPick}
            onPick={(ox, oy) => {
              const pixels = cleanPixels();
              const rgb = pixels && sampleRgb(pixels, ox, oy, frame.params.outWidth);
              // Nothing to read (yet): stay in picking mode, so the next click can try again.
              if (rgb) void addPointColor(rgb);
            }}
          />
        )}
        {splitShown && status === "ready" && !message && (
          <SplitDivider rect={{ left, top, width, height }} position={splitPosition} onChange={setSplitPosition} />
        )}
        {status === "ready" && !message && fillsPending && (
          <div
            className="pointer-events-none absolute bottom-3 left-1/2 -translate-x-1/2 rounded bg-panel/90 px-3 py-1 text-xs text-dim"
            role="status"
            data-testid="fills-pending"
          >
            Filling removed areas…
          </div>
        )}
        {status === "ready" && !message && aiStatus.pending.length > 0 && (
          <div
            className={`pointer-events-none absolute left-1/2 top-3 max-w-[90%] -translate-x-1/2 rounded bg-panel/90 px-3 py-1 text-xs ${aiStatus.error ? "text-danger" : "text-dim"}`}
            role="status"
            data-testid="ai-pending"
          >
            {aiStatus.error
              ? `AI mask unavailable: ${aiStatus.error}`
              : `Finding ${aiStatus.pending.map((t) => AI_TARGET_LABELS[t].toLowerCase()).join(", ")}…`}
          </div>
        )}
        {status === "loading" && <Centered>Decoding photo…</Centered>}
        {message && (
          <Centered>
            <span className="text-danger" role="alert">
              {message}
            </span>
          </Centered>
        )}
        {showBefore && status === "ready" && <span className="absolute left-3 top-3 rounded bg-black/60 px-2 py-0.5 text-xs">Before</span>}
        {saveError && (
          <div className="absolute inset-x-3 bottom-3 rounded border border-danger/50 bg-black/80 px-3 py-2 text-xs text-danger" role="alert">
            Your latest edit could not be saved to the catalog: {saveError}. It is shown here but will be lost when you
            leave this photo.
          </div>
        )}
        {!showBefore && preview && status === "ready" && (
          <span className="absolute left-3 top-3 rounded bg-black/60 px-2 py-0.5 text-xs" data-testid="preview-label">
            Preview: {preview.label}
          </span>
        )}
      </div>
      <div className="flex h-9 shrink-0 items-center gap-1 border-t border-line bg-panel pl-[max(0.5rem,env(safe-area-inset-left))] pr-[max(0.5rem,env(safe-area-inset-right))] text-xs text-dim pointer-coarse:h-12">
        <IconButton icon="beforeAfter" label="Before / after (\\)" active={showBefore} onClick={() => setShowBefore(!showBefore)} />
        <IconButton icon="splitView" label="Split before / after (Y)" active={splitView} onClick={() => setSplitView(!splitView)} />
        <span className="mx-1 h-4 w-px bg-line" />
        <IconButton icon="fit" label="Fit to window" active={zoom === "fit"} onClick={() => (setZoom("fit"), setPan([0, 0]))} />
        <IconButton icon="zoomOut" label="Zoom out" onClick={() => zoomAt(1 / 1.25, box[0] / 2, box[1] / 2)} />
        <IconButton icon="zoomIn" label="Zoom in" onClick={() => zoomAt(1.25, box[0] / 2, box[1] / 2)} />
        <span className="w-12 shrink-0 tabular-nums" data-testid="zoom-level">
          {zoom === "fit" ? "Fit" : `${Math.round(photoScale * 100)} %`}
        </span>
        <span className="ml-auto min-w-0 truncate text-faint" title="Rendering engine">
          {shownBy === "native" ? "Rust engine" : rendererKind === "cpu" ? "CPU rendering (no WebGL2 float support)" : rendererKind === "webgl" ? "GPU" : ""}
          {outSize[0] > 0 && ` · ${outSize[0]}×${outSize[1]} preview`}
        </span>
        {inApp && (
          <button
            type="button"
            className={`rounded px-1.5 py-0.5 ${nativeEnabled ? "text-accent" : "text-dim"} hover:bg-panel-3`}
            aria-pressed={nativeEnabled}
            title="Render RAW photos with the Rust engine, as their exports are (off: in the browser)"
            onClick={() => setNativePreview(!nativeEnabled)}
            data-testid="native-preview-toggle"
          >
            Rust
          </button>
        )}
      </div>
    </div>
  );
}

function Centered({ children }: { children: React.ReactNode }) {
  return <div className="absolute inset-0 flex items-center justify-center p-6 text-center text-sm text-dim">{children}</div>;
}
