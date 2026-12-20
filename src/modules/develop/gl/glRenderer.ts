import { conversionMatrix, type ColorSpaceId, type Mat3, type Vec3 } from "../color";
import { BACKGROUND_MODE_IDS } from "../pipeline/background";
import { checkerCell } from "../pipeline/convert";
import { darkChannelFactor, estimateAtmosphere } from "../pipeline/cpuRenderer";
import { creativeActive, Spread, TILT_RAMP, tiltNearSigma } from "../pipeline/creative";
import { blurPlan, gaussianKernel } from "../pipeline/filters";
import type { FloatImage, Plane } from "../pipeline/image";
import { OVERLAY_COLOR, OVERLAY_STRENGTH } from "../pipeline/maskOps";
import type { RenderParams } from "../pipeline/params";
import { RetouchPatcher } from "../pipeline/retouchOps";
import { LUT_SIZE } from "../toneLut";
import { MAX_POINT_COLORS, POINT_HUE_REACH, pointColorWidths, type PointColor } from "../pointColor";
import {
  BACKGROUND_DOWNSAMPLE_SHADER,
  BACKGROUND_SHADER,
  BLUR_PLANE_SHADER,
  BLUR_RGB_SHADER,
  COLOR_SHADER,
  CREATIVE_SHADER,
  DARK_DOWNSAMPLE_SHADER,
  DISPLAY_SHADER,
  FINAL_SHADER,
  GEOMETRY_LINEAR_SHADER,
  LIGHT_DOWNSAMPLE_SHADER,
  LOCAL_ADJUST_SHADER,
  LUMA_DOWNSAMPLE_SHADER,
  MASK_COMPONENT_SHADER,
  NOISE_REDUCTION_SHADER,
  TONE_SHADER,
  VERTEX_SHADER,
} from "./shaders";

/**
 * WebGL2 implementation of the develop pipeline (same passes as cpuRenderer.renderCpu).
 * Requires WebGL2 with EXT_color_buffer_float (render to RGBA16F); `isWebGlSupported` checks this.
 */

type Uniform = number | boolean | number[] | Float32Array | Vec3 | [number, number];

/** A rectangle of output (or source) pixels. */
export interface PixelRect {
  x: number;
  y: number;
  width: number;
  height: number;
}

/** Number of factor × factor blocks, counted from pixel 0, that cover `size` pixels from `origin` on (see u_origin in shaders.ts). */
export function blockCount(origin: number, size: number, factor: number): number {
  return Math.floor((origin + size - 1) / factor) - Math.floor(origin / factor) + 1;
}

interface Target {
  texture: WebGLTexture;
  framebuffer: WebGLFramebuffer;
  width: number;
  height: number;
}

/** Whether `canvas` (by default: this device) can run the renderer. */
export function isWebGlSupported(canvas?: HTMLCanvasElement | OffscreenCanvas): boolean {
  return canvas ? rendersToFloat(canvas, false) : createGpuCanvas() !== null;
}

/** Which kind of canvas the renderer runs on here; probed once per page. */
let gpuCanvasKind: "offscreen" | "element" | "none" | undefined;

/**
 * A new 1 × 1 canvas the renderer can run on, for renders off screen (exports), or null without
 * WebGL2 float support. An OffscreenCanvas where it works, else a canvas element: WebKitGTK (the
 * Linux app) offers WebGL2 on canvas elements only.
 */
export function createGpuCanvas(): HTMLCanvasElement | OffscreenCanvas | null {
  gpuCanvasKind ??=
    typeof OffscreenCanvas !== "undefined" && rendersToFloat(new OffscreenCanvas(1, 1), true)
      ? "offscreen"
      : typeof document !== "undefined" && rendersToFloat(document.createElement("canvas"), true)
        ? "element"
        : "none";
  if (gpuCanvasKind === "offscreen") return new OffscreenCanvas(1, 1);
  if (gpuCanvasKind === "element") return document.createElement("canvas");
  return null;
}

/**
 * Whether `canvas` offers WebGL2 with float render targets. `release` frees the context of a
 * probe canvas at once: browsers drop the oldest context (possibly the Develop viewport's) once
 * too many are alive, and garbage collection may come late.
 */
function rendersToFloat(canvas: HTMLCanvasElement | OffscreenCanvas, release: boolean): boolean {
  try {
    const gl = canvas.getContext("webgl2") as WebGL2RenderingContext | null;
    const ok = !!gl && !!gl.getExtension("EXT_color_buffer_float");
    if (release) gl?.getExtension("WEBGL_lose_context")?.loseContext();
    return ok;
  } catch {
    return false;
  }
}

export class GlRenderer {
  readonly gl: WebGL2RenderingContext;
  private programs = new Map<string, { program: WebGLProgram; uniforms: Map<string, WebGLUniformLocation | null> }>();
  private quad: WebGLVertexArrayObject;
  private source: WebGLTexture | null = null;
  /** Size of the whole source, and where the uploaded part of it starts (all of it unless setSource got a region). */
  private sourceSize: [number, number] = [0, 0];
  private sourceOrigin: [number, number] = [0, 0];
  private proxy: FloatImage | null = null;
  /** Output pixel the current render's targets start at (see render's window). */
  private origin: [number, number] = [0, 0];
  /** Brings the source texture up to date with the retouch spots (uploads changed areas only). */
  private retouch: RetouchPatcher | null = null;
  private lut: WebGLTexture;
  private pool = new Map<string, Target[]>();
  /** Render count, and the count at which each pool key (size and format) was last acquired. */
  private frame = 0;
  private lastUsed = new Map<string, number>();
  /** Brush coverage textures by plane version (see maskOps.ComponentParams). */
  private brushes = new Map<string, WebGLTexture>();
  /** Brush versions drawn by the previous render. */
  private previousBrushes: ReadonlySet<string> = new Set();
  private inUse: Target[] = [];
  /** Encoded working-space result of the last render. */
  private result: Target | null = null;

  constructor(readonly canvas: HTMLCanvasElement | OffscreenCanvas) {
    const gl = canvas.getContext("webgl2", { premultipliedAlpha: false, preserveDrawingBuffer: true, antialias: false }) as
      | WebGL2RenderingContext
      | null;
    if (!gl) throw new Error("WebGL2 is not available.");
    if (!gl.getExtension("EXT_color_buffer_float")) throw new Error("Rendering to float textures is not supported.");
    this.gl = gl;

    const vao = gl.createVertexArray();
    const buffer = gl.createBuffer();
    if (!vao || !buffer) throw new Error("Could not allocate WebGL buffers.");
    gl.bindVertexArray(vao);
    gl.bindBuffer(gl.ARRAY_BUFFER, buffer);
    gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1, -1, 1, -1, -1, 1, 1, 1]), gl.STATIC_DRAW);
    gl.enableVertexAttribArray(0);
    gl.vertexAttribPointer(0, 2, gl.FLOAT, false, 0, 0);
    this.quad = vao;

    this.lut = this.createTexture(LUT_SIZE, 4, gl.R32F, gl.RED, gl.FLOAT, null);

    const shaders: Record<string, string> = {
      geometry: GEOMETRY_LINEAR_SHADER,
      nr: NOISE_REDUCTION_SHADER,
      dark: DARK_DOWNSAMPLE_SHADER,
      lumaDown: LUMA_DOWNSAMPLE_SHADER,
      blur: BLUR_PLANE_SHADER,
      tone: TONE_SHADER,
      color: COLOR_SHADER,
      maskComponent: MASK_COMPONENT_SHADER,
      localAdjust: LOCAL_ADJUST_SHADER,
      final: FINAL_SHADER,
      display: DISPLAY_SHADER,
      lightDown: LIGHT_DOWNSAMPLE_SHADER,
      blurRgb: BLUR_RGB_SHADER,
      creative: CREATIVE_SHADER,
      backgroundDown: BACKGROUND_DOWNSAMPLE_SHADER,
      background: BACKGROUND_SHADER,
    };
    for (const [name, source] of Object.entries(shaders)) this.programs.set(name, this.compile(source));
  }

  /** Largest texture side this GPU accepts. */
  get maxTextureSize(): number {
    return this.gl.getParameter(this.gl.MAX_TEXTURE_SIZE) as number;
  }

  /**
   * Uploads a linear working-space image. `proxy` (small copy of the whole image) is used for
   * image statistics. With `region`, `image` is only the part of a larger source that starts at
   * `region.origin` (see windowSourceRect); that part must already show the retouch spots
   * (retouchOps.applyRetouch on the whole source), as they are not applied here.
   */
  setSource(image: FloatImage, proxy?: FloatImage, region?: { origin: [number, number]; fullSize: [number, number] }): void {
    const gl = this.gl;
    const max = this.maxTextureSize;
    if (image.width > max || image.height > max) {
      throw new Error(`Image ${image.width}×${image.height} exceeds the GPU texture limit (${max}).`);
    }
    if (this.source) gl.deleteTexture(this.source);
    this.source = this.createTexture(image.width, image.height, gl.RGBA32F, gl.RGBA, gl.FLOAT, image.data);
    this.sourceSize = region ? region.fullSize : [image.width, image.height];
    this.sourceOrigin = region ? region.origin : [0, 0];
    this.proxy = proxy ?? image;
    this.retouch = region ? null : new RetouchPatcher(image);
  }

  /** Applies the retouch spots on the CPU and uploads the area that changed. */
  private syncRetouch(spots: RenderParams["retouch"]): void {
    if (!this.retouch || !this.source) return;
    const patches = this.retouch.update(spots);
    if (patches.length === 0) return;
    const gl = this.gl;
    gl.bindTexture(gl.TEXTURE_2D, this.source);
    gl.pixelStorei(gl.UNPACK_ALIGNMENT, 1);
    for (const p of patches) gl.texSubImage2D(gl.TEXTURE_2D, 0, p.x0, p.y0, p.x1 - p.x0, p.y1 - p.y0, gl.RGBA, gl.FLOAT, p.data);
  }

  get hasSource(): boolean {
    return this.source !== null;
  }

  /**
   * Runs the full pipeline. The result stays on the GPU until `present` or `readPixels`.
   *
   * With `window`, only those output pixels are rendered (the result is window-sized). Pixels
   * within windowPadding(p) of a window edge that is not an image edge can differ from a whole
   * render, as filters there miss their neighbours: render a padded window (padWindow) and keep
   * its middle.
   */
  render(p: RenderParams, window?: PixelRect): void {
    if (!this.source) throw new Error("No source image.");
    this.releaseAll();
    this.trimPool();
    this.syncRetouch(p.retouch);
    const gl = this.gl;

    gl.bindTexture(gl.TEXTURE_2D, this.lut);
    gl.texSubImage2D(gl.TEXTURE_2D, 0, 0, 0, LUT_SIZE, 4, gl.RED, gl.FLOAT, p.toneLut);

    const win = window ?? { x: 0, y: 0, width: p.outWidth, height: p.outHeight };
    this.origin = [win.x, win.y];
    const W = win.width;
    const H = win.height;

    const base = this.acquire(W, H);
    this.draw("geometry", base, { u_src: this.source }, {
      u_outSize: [p.outWidth, p.outHeight],
      u_srcSize: this.sourceSize,
      u_srcOrigin: this.sourceOrigin,
      u_cropCenter: p.cropCenter,
      u_cropSize: p.cropSize,
      u_cropRotation: [Math.cos(p.cropAngle), Math.sin(p.cropAngle)],
      u_invH: p.inverseHomography,
      u_distK: p.distortionK,
      u_caR: p.caScaleRed,
      u_caB: p.caScaleBlue,
      u_lensVig: p.lensVignette,
      u_linear: p.linearMatrix,
    });

    let denoised = base;
    if (p.nrLuma > 0 || p.nrColor > 0) {
      denoised = this.acquire(W, H);
      this.draw("nr", denoised, { u_img: base.texture }, {
        u_radius: p.nrRadius,
        u_lumaSigma: p.nrLumaSigma,
        u_colorSigma: p.nrColorSigma,
        u_colorSpread: p.nrColorSpread,
        u_lumaMix: Math.min(1, p.nrLuma * 1.5),
        u_colorMix: Math.min(1, p.nrColor * 1.5),
      });
    }

    const atmosphere: Vec3 = p.dehaze !== 0 && this.proxy ? estimateAtmosphere(this.proxy, p.linearMatrix) : [1, 1, 1];
    let dark: Target | null = null;
    let darkFactor = 1;
    if (p.dehaze > 0) {
      darkFactor = darkChannelFactor(p.outWidth, p.outHeight);
      const small = this.acquireBlocks(W, H, darkFactor);
      this.draw("dark", small, { u_img: denoised.texture }, { u_factor: darkFactor, u_atm: atmosphere });
      dark = this.blurPlane(small, 1.5);
    }

    const toned = this.acquire(W, H);
    this.draw("tone", toned, { u_img: denoised.texture, u_lut: this.lut, u_dark: (dark ?? base).texture }, {
      u_darkFactor: darkFactor,
      u_dehaze: p.dehaze,
      u_atm: atmosphere,
    });

    const clarity = p.clarity !== 0 ? this.blurredLuma(toned, p.claritySigma) : null;
    const texture = p.texture !== 0 ? this.blurredLuma(toned, p.textureSigma) : null;
    const colored = this.acquire(W, H);
    this.draw(
      "color",
      colored,
      { u_img: toned.texture, u_clarityPlane: (clarity?.target ?? toned).texture, u_texturePlane: (texture?.target ?? toned).texture },
      {
        u_clarityFactor: clarity?.factor ?? 1,
        u_textureFactor: texture?.factor ?? 1,
        u_clarity: p.clarity,
        u_texture: p.texture,
        u_hslActive: p.hslActive,
        u_hslHue: p.hslHue,
        u_hslSat: p.hslSat,
        u_hslLum: p.hslLum,
        u_pointCount: p.pointColors.length,
        u_point: packPointColors(p.pointColors),
        u_bw: p.bwEnabled,
        u_bwMix: p.bwMix,
        u_saturation: p.saturation,
        u_vibrance: p.vibrance,
        u_gradeActive: p.gradeActive,
        u_gradeS: [...p.gradeShadows.tint, p.gradeShadows.lum],
        u_gradeM: [...p.gradeMidtones.tint, p.gradeMidtones.lum],
        u_gradeH: [...p.gradeHighlights.tint, p.gradeHighlights.lum],
        u_gradeG: [...p.gradeGlobal.tint, p.gradeGlobal.lum],
        u_gradePivot: p.gradePivot,
        u_gradeWidth: p.gradeWidth,
        u_shadowTint: p.shadowTint,
      },
    );

    const usedPlanes = new Set<string>();
    let local = colored;
    if (p.masks.length > 0) local = this.masksPass(colored, p, usedPlanes);
    if (creativeActive(p)) local = this.creativePass(local, p);

    const sharp = p.sharpenAmount > 0 ? this.blurredLuma(local, p.sharpenSigma) : null;
    const final = this.acquire(W, H);
    this.draw("final", final, { u_img: local.texture, u_sharpPlane: (sharp?.target ?? local).texture }, {
      u_sharpFactor: sharp?.factor ?? 1,
      u_sharpAmount: p.sharpenAmount,
      u_sharpDetail: p.sharpenDetail,
      u_sharpMasking: p.sharpenMasking,
      u_outSize: [p.outWidth, p.outHeight],
      u_vigAmount: p.vignetteAmount,
      u_vigMidpoint: p.vignetteMidpoint,
      u_vigRoundness: p.vignetteRoundness,
      u_vigFeather: p.vignetteFeather,
      u_vigHighlights: p.vignetteHighlights,
      u_grainAmount: p.grainAmount,
      u_grainSize: p.grainSize,
      u_grainRoughness: p.grainRoughness,
    });
    this.result = p.bgMode !== 0 ? this.backgroundPass(final, p, usedPlanes) : final;
    this.freeBrushesExcept(usedPlanes);
  }

  /** Size of the last rendered result. */
  get resultSize(): [number, number] {
    return this.result ? [this.result.width, this.result.height] : [0, 0];
  }

  /**
   * Draws the last result (or the part `rect` of it) to the canvas, resizing the canvas to it, in
   * the given colour space.
   */
  present(space: ColorSpaceId = "srgb", rect?: PixelRect): void {
    if (!this.result) return;
    const gl = this.gl;
    const { x, y, width, height } = rect ?? { x: 0, y: 0, width: this.result.width, height: this.result.height };
    if (this.canvas.width !== width || this.canvas.height !== height) {
      this.canvas.width = width;
      this.canvas.height = height;
    }
    gl.bindFramebuffer(gl.FRAMEBUFFER, null);
    gl.viewport(0, 0, width, height);
    this.runProgram("display", { u_img: this.result.texture }, {
      u_toOutput: conversionMatrix("rec2020", space),
      u_flipY: true,
      u_checkerCell: checkerCell(this.result.width, this.result.height),
      u_rectOrigin: [x, y],
      u_rectSize: [width, height],
    });
  }

  /** Reads the last result (or the part `rect` of it) as encoded working-space floats (RGBA, top row first). */
  readEncodedWorking(rect?: PixelRect): FloatImage {
    if (!this.result) throw new Error("Nothing rendered yet.");
    const gl = this.gl;
    const { x, y, width, height } = rect ?? { x: 0, y: 0, width: this.result.width, height: this.result.height };
    const data = new Float32Array(width * height * 4);
    gl.bindFramebuffer(gl.FRAMEBUFFER, this.result.framebuffer);
    gl.readPixels(x, y, width, height, gl.RGBA, gl.FLOAT, data);
    // WebGL reports out-of-memory and context loss through flags, not exceptions; a failed
    // render would otherwise read back as a black image.
    const error = gl.getError();
    if (gl.isContextLost() || error !== gl.NO_ERROR) throw new Error(`WebGL rendering failed (error 0x${error.toString(16)}).`);
    return { width, height, data };
  }

  /** Reads the last result converted to an output space as 8-bit RGBA (top row first). */
  readOutput8(space: ColorSpaceId = "srgb"): Uint8ClampedArray {
    if (!this.result) throw new Error("Nothing rendered yet.");
    const gl = this.gl;
    const { width, height } = this.result;
    const target = this.acquire(width, height, gl.RGBA8);
    this.draw("display", target, { u_img: this.result.texture }, {
      u_toOutput: conversionMatrix("rec2020", space),
      u_flipY: false,
      u_checkerCell: checkerCell(width, height),
      u_rectOrigin: [0, 0],
      u_rectSize: [width, height],
    });
    const out = new Uint8ClampedArray(width * height * 4);
    gl.bindFramebuffer(gl.FRAMEBUFFER, target.framebuffer);
    gl.readPixels(0, 0, width, height, gl.RGBA, gl.UNSIGNED_BYTE, out);
    return out;
  }

  dispose(): void {
    const gl = this.gl;
    this.releaseAll();
    for (const list of this.pool.values()) {
      for (const t of list) {
        gl.deleteTexture(t.texture);
        gl.deleteFramebuffer(t.framebuffer);
      }
    }
    this.pool.clear();
    if (this.source) gl.deleteTexture(this.source);
    this.retouch = null;
    for (const tex of this.brushes.values()) gl.deleteTexture(tex);
    this.brushes.clear();
    gl.deleteTexture(this.lut);
    for (const { program } of this.programs.values()) gl.deleteProgram(program);
    this.source = null;
  }

  // ---------------------------------------------------------------------------------------

  /** Uniforms that map output pixels to the source for mask components. */
  private maskGeometry(p: RenderParams) {
    return {
      u_outSize: [p.outWidth, p.outHeight] as [number, number],
      u_cropCenter: p.cropCenter,
      u_cropSize: p.cropSize,
      u_cropRotation: [Math.cos(p.cropAngle), Math.sin(p.cropAngle)] as [number, number],
      u_invH: p.inverseHomography,
      u_distK: p.distortionK,
      u_srcSize: this.sourceSize,
      u_aspect: p.maskAspect,
    };
  }

  /** Same as cpuRenderer.masksPass: one draw per mask component, then one per mask. Adds the brush planes it draws to `usedBrushes`. */
  private masksPass(colored: Target, p: RenderParams, usedBrushes: Set<string>): Target {
    const W = colored.width;
    const H = colored.height;
    const blur = p.masks.some((m) => m.adjust.clarity !== 0) ? this.blurredLuma(colored, p.claritySigma) : null;
    const geometry = this.maskGeometry(p);
    let current = colored;
    for (const mask of p.masks) {
      let weight = colored; // ignored by the first component ("replace")
      for (const c of mask.components) {
        const next = this.acquire(W, H);
        const brush = c.brush ? this.brushTexture(c.brushVersion, c.brush) : colored.texture;
        if (c.brush) usedBrushes.add(c.brushVersion);
        this.draw("maskComponent", next, { u_prev: weight.texture, u_img: colored.texture, u_brush: brush }, {
          ...geometry,
          u_type: c.type,
          u_mode: c.mode,
          u_invert: c.invert,
          u_p0: c.p0,
          u_p1: c.p1,
        });
        if (weight !== colored) this.release(weight);
        weight = next;
      }
      const out = this.acquire(W, H);
      const a = mask.adjust;
      this.draw("localAdjust", out, { u_img: current.texture, u_weight: weight.texture, u_blurPlane: (blur?.target ?? colored).texture }, {
        u_blurFactor: blur?.factor ?? 1,
        u_invert: mask.invert,
        u_opacity: mask.opacity,
        u_wb: a.wbGains,
        u_exposure: a.exposure,
        u_contrast: a.contrast,
        u_highlights: a.highlights,
        u_shadows: a.shadows,
        u_whites: a.whites,
        u_blacks: a.blacks,
        u_clarity: a.clarity,
        u_saturation: a.saturation,
        u_overlay: mask.overlay,
        u_overlayColor: OVERLAY_COLOR,
        u_overlayStrength: OVERLAY_STRENGTH,
      });
      if (weight !== colored) this.release(weight);
      if (current !== colored) this.release(current);
      current = out;
    }
    return current;
  }

  /** Same as background.ts backgroundPass: subject coverage, background buffers, then one combining draw. */
  private backgroundPass(img: Target, p: RenderParams, usedPlanes: Set<string>): Target {
    const subject = p.bgSubject;
    if (!subject?.brush) throw new Error("No subject selection to replace the background of.");
    const W = img.width;
    const H = img.height;
    const coverage = this.acquire(W, H);
    usedPlanes.add(subject.brushVersion);
    this.draw("maskComponent", coverage, { u_prev: img.texture, u_img: img.texture, u_brush: this.brushTexture(subject.brushVersion, subject.brush) }, {
      ...this.maskGeometry(p),
      u_type: subject.type,
      u_mode: subject.mode,
      u_invert: subject.invert,
      u_p0: subject.p0,
      u_p1: subject.p1,
    });
    const buffer = (sigma: number) => {
      const plan = blurPlan(sigma);
      const small = this.acquireBlocks(W, H, plan.factor);
      this.draw("backgroundDown", small, { u_img: img.texture, u_cover: coverage.texture }, { u_factor: plan.factor });
      return { target: this.blurRgb(small, plan.sigma), factor: plan.factor };
    };
    const edge = buffer(p.bgEdgeSigma);
    const blur = p.bgMode === BACKGROUND_MODE_IDS.blur ? buffer(p.bgBlurSigma) : null;
    const out = this.acquire(W, H);
    this.draw(
      "background",
      out,
      { u_img: img.texture, u_cover: coverage.texture, u_edge: edge.target.texture, u_blur: (blur ?? edge).target.texture },
      { u_edgeFactor: edge.factor, u_blurFactor: (blur ?? edge).factor, u_mode: p.bgMode, u_color: p.bgColor },
    );
    return out;
  }

  /**
   * Frees brush planes that neither this render nor the one before drew. Keeping one render of
   * slack avoids re-uploads when renders alternate (Develop draws a frame without the mask
   * overlay for the histogram, which can leave out an overlay-only mask).
   */
  private freeBrushesExcept(used: ReadonlySet<string>): void {
    const previous = this.previousBrushes;
    this.previousBrushes = used;
    for (const [version, tex] of this.brushes) {
      if (!used.has(version) && !previous.has(version)) {
        this.gl.deleteTexture(tex);
        this.brushes.delete(version);
      }
    }
  }

  /** GPU copy of a brush coverage plane, uploaded once per plane version. */
  private brushTexture(version: string, plane: Plane): WebGLTexture {
    let tex = this.brushes.get(version);
    if (!tex) {
      tex = this.createTexture(plane.width, plane.height, this.gl.R32F, this.gl.RED, this.gl.FLOAT, plane.data);
      this.brushes.set(version, tex);
    }
    return tex;
  }

  /** Creative looks (creative.ts): light buffers for glow, halation and soft focus, then one combining pass. */
  private creativePass(img: Target, p: RenderParams): Target {
    const buffer = (kind: Spread, sigma: number, threshold: number) => {
      const plan = blurPlan(sigma);
      const small = this.acquireBlocks(img.width, img.height, plan.factor);
      this.draw("lightDown", small, { u_img: img.texture }, { u_factor: plan.factor, u_kind: kind, u_threshold: threshold });
      return { target: this.blurRgb(small, plan.sigma), factor: plan.factor };
    };
    const glow = p.glowAmount > 0 ? buffer(Spread.Glow, p.glowSigma, p.glowThreshold) : null;
    const hal = p.halationAmount > 0 ? buffer(Spread.Halation, p.halationSigma, 0) : null;
    const soft = p.softAmount > 0 ? buffer(Spread.All, p.softSigma, 0) : null;
    const tiltNear = p.tiltSigma > 0 ? buffer(Spread.All, tiltNearSigma(p.tiltSigma), 0) : null;
    const tiltFar = p.tiltSigma > 0 ? buffer(Spread.All, p.tiltSigma, 0) : null;
    const out = this.acquire(img.width, img.height);
    this.draw(
      "creative",
      out,
      {
        u_img: img.texture,
        u_glow: (glow?.target ?? img).texture,
        u_hal: (hal?.target ?? img).texture,
        u_soft: (soft?.target ?? img).texture,
        u_tiltNear: (tiltNear?.target ?? img).texture,
        u_tiltFar: (tiltFar?.target ?? img).texture,
      },
      {
        u_glowFactor: glow?.factor ?? 1,
        u_halFactor: hal?.factor ?? 1,
        u_softFactor: soft?.factor ?? 1,
        u_tiltNearFactor: tiltNear?.factor ?? 1,
        u_tiltFarFactor: tiltFar?.factor ?? 1,
        u_tiltOn: p.tiltSigma > 0 ? 1 : 0,
        u_tiltCenter: p.tiltCenter,
        u_tiltNormal: p.tiltNormal,
        u_tiltHalf: p.tiltHalf,
        u_tiltRamp: TILT_RAMP,
        u_outSize: [p.outWidth, p.outHeight],
        u_glowAmount: p.glowAmount,
        u_halAmount: p.halationAmount,
        u_softAmount: p.softAmount,
        u_leakAmount: p.leakAmount,
        u_leakColor: p.leakColor,
        u_leakDir: p.leakDir,
        u_flareAmount: p.flareAmount,
        u_flareCenter: p.flareCenter,
        u_duoAmount: p.duoAmount,
        u_duoShadow: p.duoShadow,
        u_duoHighlight: p.duoHighlight,
      },
    );
    return out;
  }

  /** Separable Gaussian blur of all four channels (creative.ts blurBuffer). */
  private blurRgb(img: Target, sigma: number): Target {
    const kernel = gaussianKernel(sigma);
    const radius = (kernel.length - 1) / 2;
    const padded = new Float32Array(49);
    padded.set(kernel);
    const tmp = this.acquire(img.width, img.height);
    this.draw("blurRgb", tmp, { u_plane: img.texture }, { u_dir: [1, 0], u_radius: radius, u_kernel: padded });
    const out = this.acquire(img.width, img.height);
    this.draw("blurRgb", out, { u_plane: tmp.texture }, { u_dir: [0, 1], u_radius: radius, u_kernel: padded });
    return out;
  }

  private blurredLuma(img: Target, sigma: number): { target: Target; factor: number } {
    const plan = blurPlan(sigma);
    const small = this.acquireBlocks(img.width, img.height, plan.factor);
    this.draw("lumaDown", small, { u_img: img.texture }, { u_factor: plan.factor });
    return { target: this.blurPlane(small, plan.sigma), factor: plan.factor };
  }

  private blurPlane(plane: Target, sigma: number): Target {
    const kernel = gaussianKernel(sigma);
    const radius = (kernel.length - 1) / 2;
    const padded = new Float32Array(49);
    padded.set(kernel);
    const tmp = this.acquire(plane.width, plane.height);
    this.draw("blur", tmp, { u_plane: plane.texture }, { u_dir: [1, 0], u_radius: radius, u_kernel: padded });
    const out = this.acquire(plane.width, plane.height);
    this.draw("blur", out, { u_plane: tmp.texture }, { u_dir: [0, 1], u_radius: radius, u_kernel: padded });
    return out;
  }

  private createTexture(
    width: number,
    height: number,
    internalFormat: number,
    format: number,
    type: number,
    data: ArrayBufferView | null,
  ): WebGLTexture {
    const gl = this.gl;
    const tex = gl.createTexture();
    if (!tex) throw new Error("Could not allocate a texture.");
    gl.bindTexture(gl.TEXTURE_2D, tex);
    gl.pixelStorei(gl.UNPACK_ALIGNMENT, 1);
    gl.texImage2D(gl.TEXTURE_2D, 0, internalFormat, width, height, 0, format, type, data);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.NEAREST);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, gl.NEAREST);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE);
    return tex;
  }

  /** Gets a render target of the given size from the pool (RGBA16F unless specified). */
  private acquire(width: number, height: number, internalFormat?: number): Target {
    const gl = this.gl;
    const fmt = internalFormat ?? gl.RGBA16F;
    const key = `${width}x${height}:${fmt}`;
    this.lastUsed.set(key, this.frame);
    const free = this.pool.get(key) ?? [];
    let target = free.pop();
    if (!target) {
      const type = fmt === gl.RGBA8 ? gl.UNSIGNED_BYTE : gl.HALF_FLOAT;
      const texture = this.createTexture(width, height, fmt, gl.RGBA, type, null);
      const framebuffer = gl.createFramebuffer();
      if (!framebuffer) throw new Error("Could not allocate a framebuffer.");
      gl.bindFramebuffer(gl.FRAMEBUFFER, framebuffer);
      gl.framebufferTexture2D(gl.FRAMEBUFFER, gl.COLOR_ATTACHMENT0, gl.TEXTURE_2D, texture, 0);
      const status = gl.checkFramebufferStatus(gl.FRAMEBUFFER);
      if (status !== gl.FRAMEBUFFER_COMPLETE) throw new Error(`Framebuffer incomplete (0x${status.toString(16)}).`);
      target = { texture, framebuffer, width, height };
      (target as Target & { key: string }).key = key;
    }
    this.pool.set(key, free);
    this.inUse.push(target);
    return target;
  }

  /** Returns one target to the pool before the end of the render (memory for large exports). */
  private release(target: Target): void {
    const index = this.inUse.indexOf(target);
    if (index < 0) return;
    this.inUse.splice(index, 1);
    const key = (target as Target & { key: string }).key;
    const list = this.pool.get(key) ?? [];
    list.push(target);
    this.pool.set(key, list);
  }

  /**
   * Starts a new render and frees the pooled targets of every size the previous render (and
   * what was read or presented after it) did not use. Panning a detail window or changing the
   * crop gives each render a new size; without this every size seen would stay allocated on the
   * GPU, which on most laptops is system memory.
   */
  private trimPool(): void {
    const gl = this.gl;
    this.frame++;
    for (const [key, list] of this.pool) {
      if ((this.lastUsed.get(key) ?? -1) >= this.frame - 1) continue;
      for (const t of list) {
        gl.deleteTexture(t.texture);
        gl.deleteFramebuffer(t.framebuffer);
      }
      this.pool.delete(key);
      this.lastUsed.delete(key);
    }
  }

  private releaseAll(): void {
    for (const t of this.inUse) {
      const key = (t as Target & { key: string }).key;
      const list = this.pool.get(key) ?? [];
      list.push(t);
      this.pool.set(key, list);
    }
    this.inUse = [];
    this.result = null;
  }

  /** A target for the factor × factor blocks of a window-sized image (see blockCount). */
  private acquireBlocks(width: number, height: number, factor: number): Target {
    return this.acquire(blockCount(this.origin[0], width, factor), blockCount(this.origin[1], height, factor));
  }

  private draw(name: string, target: Target, textures: Record<string, WebGLTexture>, uniforms: Record<string, Uniform>): void {
    const gl = this.gl;
    gl.bindFramebuffer(gl.FRAMEBUFFER, target.framebuffer);
    gl.viewport(0, 0, target.width, target.height);
    this.runProgram(name, textures, uniforms);
  }

  private runProgram(name: string, textures: Record<string, WebGLTexture>, uniforms: Record<string, Uniform>): void {
    const gl = this.gl;
    const entry = this.programs.get(name);
    if (!entry) throw new Error(`Unknown program ${name}`);
    gl.useProgram(entry.program);
    const loc = (uniform: string) => {
      if (!entry.uniforms.has(uniform)) entry.uniforms.set(uniform, gl.getUniformLocation(entry.program, uniform));
      return entry.uniforms.get(uniform) ?? null;
    };
    let unit = 0;
    for (const [uniform, tex] of Object.entries(textures)) {
      gl.activeTexture(gl.TEXTURE0 + unit);
      gl.bindTexture(gl.TEXTURE_2D, tex);
      gl.uniform1i(loc(uniform), unit);
      unit++;
    }
    this.setUniform(entry.program, "u_origin", loc("u_origin"), this.origin);
    for (const [uniform, value] of Object.entries(uniforms)) this.setUniform(entry.program, uniform, loc(uniform), value);
    gl.bindVertexArray(this.quad);
    gl.drawArrays(gl.TRIANGLE_STRIP, 0, 4);
  }

  private setUniform(program: WebGLProgram, name: string, location: WebGLUniformLocation | null, value: Uniform): void {
    if (location === null) return;
    const gl = this.gl;
    if (typeof value === "boolean") {
      gl.uniform1i(location, value ? 1 : 0);
      return;
    }
    const info = this.uniformInfo(program, name);
    if (typeof value === "number") {
      if (info?.type === gl.INT || info?.type === gl.BOOL) gl.uniform1i(location, Math.round(value));
      else gl.uniform1f(location, value);
      return;
    }
    const arr = Array.from(value as ArrayLike<number>);
    switch (info?.type) {
      case gl.INT_VEC2:
        gl.uniform2i(location, arr[0], arr[1]);
        break;
      case gl.FLOAT_VEC2:
        gl.uniform2f(location, arr[0], arr[1]);
        break;
      case gl.FLOAT_VEC3:
        gl.uniform3f(location, arr[0], arr[1], arr[2]);
        break;
      case gl.FLOAT_VEC4:
        gl.uniform4f(location, arr[0], arr[1], arr[2], arr[3]);
        break;
      default:
        gl.uniform1fv(location, new Float32Array(arr));
    }
  }

  private uniformCache = new Map<WebGLProgram, Map<string, WebGLActiveInfo>>();

  private uniformInfo(program: WebGLProgram, name: string): WebGLActiveInfo | undefined {
    let cache = this.uniformCache.get(program);
    if (!cache) {
      cache = new Map();
      const gl = this.gl;
      const count = gl.getProgramParameter(program, gl.ACTIVE_UNIFORMS) as number;
      for (let i = 0; i < count; i++) {
        const info = gl.getActiveUniform(program, i);
        if (info) cache.set(info.name.replace(/\[0\]$/, ""), info);
      }
      this.uniformCache.set(program, cache);
    }
    return cache.get(name);
  }

  private compile(fragmentSource: string) {
    const gl = this.gl;
    const compileShader = (type: number, source: string) => {
      const shader = gl.createShader(type);
      if (!shader) throw new Error("Could not create shader.");
      gl.shaderSource(shader, source);
      gl.compileShader(shader);
      if (!gl.getShaderParameter(shader, gl.COMPILE_STATUS)) {
        throw new Error(`Shader compile error: ${gl.getShaderInfoLog(shader)}`);
      }
      return shader;
    };
    const program = gl.createProgram();
    if (!program) throw new Error("Could not create program.");
    gl.attachShader(program, compileShader(gl.VERTEX_SHADER, VERTEX_SHADER));
    gl.attachShader(program, compileShader(gl.FRAGMENT_SHADER, fragmentSource));
    gl.bindAttribLocation(program, 0, "a_position");
    gl.linkProgram(program);
    if (!gl.getProgramParameter(program, gl.LINK_STATUS)) {
      throw new Error(`Program link error: ${gl.getProgramInfoLog(program)}`);
    }
    return { program, uniforms: new Map<string, WebGLUniformLocation | null>() };
  }
}

/** Matrix from encoded working values to a display space, exported for UI code. */
export function displayMatrix(space: ColorSpaceId): Mat3 {
  return conversionMatrix("rec2020", space);
}

/** The Point Color swatches as the color shader reads them: 9 floats each, 8 swatches. */
export function packPointColors(swatches: readonly PointColor[]): Float32Array {
  const out = new Float32Array(MAX_POINT_COLORS * 9);
  swatches.slice(0, MAX_POINT_COLORS).forEach((sw, i) => {
    const widths = pointColorWidths(sw.range);
    out.set(
      [sw.hue, sw.saturation, sw.value, widths.hue, widths.saturation, widths.value, (sw.hueShift / 100) * POINT_HUE_REACH, sw.saturationShift / 100, sw.luminanceShift / 100],
      i * 9,
    );
  });
  return out;
}
