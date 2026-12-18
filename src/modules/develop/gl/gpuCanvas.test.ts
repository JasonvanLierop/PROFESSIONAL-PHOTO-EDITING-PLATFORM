import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

/** A canvas whose WebGL2 context renders to float (`float`), or has no WebGL2 at all (null). */
function fakeCanvas(float: boolean | null) {
  const loseContext = vi.fn();
  const gl = { getExtension: (name: string) => (name === "EXT_color_buffer_float" ? (float ? {} : null) : name === "WEBGL_lose_context" ? { loseContext } : null) };
  return { canvas: { getContext: (type: string) => (type === "webgl2" && float !== null ? gl : null) }, loseContext };
}

/** Puts OffscreenCanvas and canvas elements with the given support on the page; returns their fakes. */
function page(offscreen: boolean | null | "missing", element: boolean | null | "missing") {
  const made = { offscreen: [] as ReturnType<typeof fakeCanvas>[], element: [] as ReturnType<typeof fakeCanvas>[] };
  if (offscreen !== "missing") {
    vi.stubGlobal(
      "OffscreenCanvas",
      vi.fn(function () {
        const fake = fakeCanvas(offscreen);
        made.offscreen.push(fake);
        return fake.canvas;
      }),
    );
  }
  if (element !== "missing") {
    vi.stubGlobal("document", {
      createElement: () => {
        const fake = fakeCanvas(element);
        made.element.push(fake);
        return fake.canvas;
      },
    });
  }
  return made;
}

/** glRenderer probes once per page: a fresh module is a fresh page. */
const load = () => import("./glRenderer");

describe("createGpuCanvas", () => {
  beforeEach(() => vi.resetModules());
  afterEach(() => vi.unstubAllGlobals());

  it("prefers an OffscreenCanvas when WebGL2 renders to float on it", async () => {
    const made = page(true, true);
    const { createGpuCanvas } = await load();
    expect(createGpuCanvas()).toBe(made.offscreen[1].canvas);
    expect(made.element).toHaveLength(0);
  });

  it("uses a canvas element where only those offer WebGL2 (WebKitGTK, the Linux app)", async () => {
    const made = page(null, true);
    const { createGpuCanvas, isWebGlSupported } = await load();
    expect(createGpuCanvas()).toBe(made.element[1].canvas);
    expect(isWebGlSupported()).toBe(true);
    // Probed once: later canvases are made without probing again.
    expect(made.offscreen).toHaveLength(1);
  });

  it("releases the contexts of its probes at once", async () => {
    const made = page(false, true);
    const { createGpuCanvas } = await load();
    createGpuCanvas();
    expect(made.offscreen[0].loseContext).toHaveBeenCalledOnce();
    expect(made.element[0].loseContext).toHaveBeenCalledOnce();
  });

  it("is null without WebGL2 float support, or without canvases (a worker without OffscreenCanvas)", async () => {
    page(false, null);
    const { createGpuCanvas, isWebGlSupported } = await load();
    expect(createGpuCanvas()).toBeNull();
    expect(isWebGlSupported()).toBe(false);

    vi.resetModules();
    vi.unstubAllGlobals();
    page("missing", "missing");
    expect((await load()).createGpuCanvas()).toBeNull();
  });

  it("leaves the context of a canvas it is given in place", async () => {
    const { canvas, loseContext } = fakeCanvas(true);
    const { isWebGlSupported } = await load();
    expect(isWebGlSupported(canvas as unknown as HTMLCanvasElement)).toBe(true);
    expect(loseContext).not.toHaveBeenCalled();
  });
});
