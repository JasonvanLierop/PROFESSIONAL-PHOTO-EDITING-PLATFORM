import { aiMasks } from "@/modules/ai/aiMasks";
import { segmentationInput } from "@/modules/ai/input";
import { analyzeImage } from "@/modules/develop/auto";
import { prepareFills } from "@/modules/develop/fillTask";
import { createGpuCanvas, GlRenderer } from "@/modules/develop/gl/glRenderer";
import { renderTiled } from "@/modules/develop/gl/windowRender";
import { backgroundTarget, BACKGROUND_MODE_IDS } from "@/modules/develop/pipeline/background";
import { renderCpu } from "@/modules/develop/pipeline/cpuRenderer";
import { downscaleImage } from "@/modules/develop/pipeline/convert";
import type { FloatImage } from "@/modules/develop/pipeline/image";
import { buildRenderParams, type RenderContext } from "@/modules/develop/pipeline/params";
import { aiTargetsUsed } from "@/modules/develop/masks";
import type { DevelopSettings } from "@/modules/develop/settings";
import { developsAsRaw, type Photo } from "@/modules/catalog/types";
import { decodeForDevelop, DEVELOP_PREVIEW_SIZE } from "@/modules/import/decode";
import { STATS_PROXY_SIZE } from "@/modules/develop/previewRenderer";
import { encodedWorkingToLinear } from "./output";
import { resample, targetSize, type ResizeOptions } from "./resize";

/**
 * Renders a photo with its develop settings for export (browser only).
 *
 * The source is decoded at the resolution the export needs (full size, or twice the target
 * size when downsizing, so the final Lanczos step still has detail to work with). The develop
 * pipeline runs on the GPU when it can and on the CPU otherwise; both produce the same result
 * (see tests/browser/engine.spec.ts). Large images are rendered on the GPU in tiles, which give
 * the same result as one piece (same test file). The result is resampled in linear light.
 */

export interface RenderedForExport {
  /** Linear Rec.2020 working-space image at the final export size (straight alpha). */
  image: FloatImage;
  /** True when the background was removed (the image has transparent parts). */
  transparent: boolean;
  renderer: "webgl" | "cpu";
}

/** Long side of the source needed to render an output of `scale` × the full-size output. */
export function sourceSizeForScale(fullLongSide: number, scale: number): number {
  // Render at twice the target (but never above full size) and finish with Lanczos.
  const renderScale = Math.min(1, scale * 2);
  return renderScale >= 1 ? Infinity : Math.ceil(fullLongSide * renderScale);
}

/**
 * Long side to decode a photo at for an export (Infinity: full size). Downsizing exports need the
 * final size, after the crop, before decoding; without a known photo size they decode full size.
 */
export function exportSourceSize(photo: Photo, settings: DevelopSettings, resize: ResizeOptions): number {
  if (!(photo.width > 0 && photo.height > 0)) return Infinity;
  const { width, height } = photo;
  const full = buildRenderParams(settings, { isRaw: developsAsRaw(photo), srcWidth: width, srcHeight: height, fullWidth: width, fullHeight: height });
  const scale = targetSize(full.outWidth, full.outHeight, resize)[0] / full.outWidth;
  return sourceSizeForScale(Math.max(width, height), scale);
}

/** Above this many output pixels, or when the source or output exceeds the texture limit, the GPU renders in tiles. */
export const ONE_PIECE_PIXELS = 16_000_000;
/** Edge of the tiles (before their margins). */
export const EXPORT_TILE = 2048;

/** Whether a GPU render of this size is done in one piece or in tiles. */
export function gpuRenderPlan(outWidth: number, outHeight: number, srcWidth: number, srcHeight: number, maxTexture: number): "one piece" | "tiles" {
  const fits = Math.max(outWidth, outHeight, srcWidth, srcHeight) <= maxTexture;
  return fits && outWidth * outHeight <= ONE_PIECE_PIXELS ? "one piece" : "tiles";
}

async function renderOnGpu(
  canvas: HTMLCanvasElement | OffscreenCanvas,
  source: FloatImage,
  proxy: FloatImage,
  params: ReturnType<typeof buildRenderParams>,
  signal?: AbortSignal,
): Promise<FloatImage> {
  const renderer = new GlRenderer(canvas);
  try {
    if (gpuRenderPlan(params.outWidth, params.outHeight, source.width, source.height, renderer.maxTextureSize) === "tiles") {
      return await renderTiled(renderer, source, proxy, params, Math.min(EXPORT_TILE, Math.floor(renderer.maxTextureSize / 2)), signal);
    }
    renderer.setSource(source, proxy);
    renderer.render(params);
    return renderer.readEncodedWorking();
  } finally {
    renderer.dispose();
    // Release the context now: browsers drop the oldest context (possibly the Develop
    // viewport's) once too many are alive, and garbage collection may come late.
    renderer.gl.getExtension("WEBGL_lose_context")?.loseContext();
  }
}

/** True when the settings use measurements of the image (Auto WB, auto CA, Dehaze). */
export function needsImageStatistics(s: DevelopSettings): boolean {
  return s.whiteBalance.mode === "auto" || s.optics.chromaticAberration > 0 || s.effects.dehaze !== 0;
}

export async function renderForExport(
  photo: Photo,
  original: Blob,
  settings: DevelopSettings,
  resize: ResizeOptions,
  options: { allowGpu?: boolean; signal?: AbortSignal } = {},
): Promise<RenderedForExport> {
  const isRaw = developsAsRaw(photo);
  const sizeKnown = photo.width > 0 && photo.height > 0;
  const decoded = await decodeForDevelop(original, photo.kind, exportSourceSize(photo, settings, resize));
  options.signal?.throwIfAborted();
  const source = decoded.image;
  const fullWidth = sizeKnown ? photo.width : decoded.fullWidth;
  const fullHeight = sizeKnown ? photo.height : decoded.fullHeight;
  const full = buildRenderParams(settings, { isRaw, srcWidth: fullWidth, srcHeight: fullHeight, fullWidth, fullHeight });
  const [width, height] = targetSize(full.outWidth, full.outHeight, resize);
  // Image statistics are measured exactly as in Develop (same decode, same proxy), so Auto
  // white balance, auto CA and Dehaze match the screen. That costs a second, smaller decode.
  // AI masks are computed from that decode too, so they select what Develop showed.
  let developImage: FloatImage | null = null;
  const developDecode = async (): Promise<FloatImage> => {
    if (!developImage) {
      // A non-RAW image no larger than the Develop decode was just decoded the same way.
      const sameDecode = photo.kind !== "raw" && source.width === decoded.fullWidth && Math.max(source.width, source.height) <= DEVELOP_PREVIEW_SIZE;
      developImage = sameDecode ? source : (await decodeForDevelop(original, photo.kind, DEVELOP_PREVIEW_SIZE)).image;
      options.signal?.throwIfAborted();
    }
    return developImage;
  };
  let proxy = downscaleImage(source, STATS_PROXY_SIZE);
  let analysis: ReturnType<typeof analyzeImage> | undefined;
  if (needsImageStatistics(settings)) {
    const image = await developDecode();
    analysis = analyzeImage(image);
    proxy = downscaleImage(image, STATS_PROXY_SIZE);
  }
  const aiTargets = [...aiTargetsUsed(settings.masks)];
  const subject = backgroundTarget(settings);
  if (subject && !aiTargets.includes(subject)) aiTargets.push(subject);
  const cached = aiMasks.lookup(photo.id);
  if (aiTargets.some((t) => !cached(t))) {
    const image = await developDecode();
    try {
      await aiMasks.ensure(photo.id, () => segmentationInput(image, isRaw), aiTargets, { retryFailed: true, signal: options.signal });
    } catch (error) {
      options.signal?.throwIfAborted(); // a cancelled export stays a cancellation
      throw new Error(`An AI mask of this photo could not be computed: ${(error as Error).message || String(error)}`);
    }
    options.signal?.throwIfAborted();
  }
  const ctx: RenderContext = {
    isRaw,
    srcWidth: source.width,
    srcHeight: source.height,
    fullWidth,
    fullHeight,
    autoWhiteBalance: analysis?.whiteBalance,
    autoCa: analysis?.lateralCa,
    ai: aiMasks.lookup(photo.id),
  };
  const params = buildRenderParams(settings, ctx);
  // Never export a photo with a mask silently left out.
  if (params.aiPending.length > 0) throw new Error("An AI mask of this photo is missing.");
  // Remove-spot fills are computed in a worker first, so rendering does not compute them on the
  // main thread (40 large ones take seconds).
  await prepareFills(source, params.retouch, options.signal);
  options.signal?.throwIfAborted();

  let encoded: FloatImage | null = null;
  let renderer: RenderedForExport["renderer"] = "cpu";
  // Null without WebGL2 float support; probed on the kind of canvas this browser offers it on.
  const canvas = options.allowGpu === false ? null : createGpuCanvas();
  if (canvas) {
    try {
      encoded = await renderOnGpu(canvas, source, proxy, params, options.signal);
      renderer = "webgl";
    } catch (error) {
      options.signal?.throwIfAborted(); // a cancelled export stays a cancellation
      // The GPU ran out of memory or lost its context: the CPU path is exact too.
      console.warn("Export falls back to the CPU renderer:", error);
    }
  }
  encoded ??= renderCpu({ source, params, proxy });
  options.signal?.throwIfAborted();

  const linear = encodedWorkingToLinear(encoded);
  return { image: resample(linear, width, height), transparent: params.bgMode === BACKGROUND_MODE_IDS.remove, renderer };
}
