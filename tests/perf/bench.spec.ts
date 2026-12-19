import { execSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { expect, test, type Page } from "@playwright/test";
import { FIXTURES, importFiles, openApp } from "../e2e/helpers";

/**
 * Measurement run, not a pass/fail test: imports one RAW file, opens it in Develop, steps a
 * slider, zooms to 100 % and exports at full size, and records timings, GPU readbacks, long
 * tasks and memory. Results go to PERF_OUT (JSON lines).
 */

const FILES = (process.env.PERF_FILES ?? "sony.arw,canon-5d-mark-ii.cr2,nikon-iss030.nef").split(",");
const OUT = process.env.PERF_OUT ?? "/tmp/memory-fixes/perf.jsonl";

/**
 * Resident memory (MB) of the browser Playwright started and all its children (GPU, renderer,
 * utility processes), summed. Other Chrome windows on the machine are left out: the tree starts
 * at the process whose profile is Playwright's temporary one.
 */
function chromeRssMb(): number {
  const rows = execSync("ps -axo pid=,ppid=,rss=,args=", { maxBuffer: 64 * 1024 * 1024 })
    .toString()
    .split("\n")
    .map((line) => {
      const m = line.trim().match(/^(\d+)\s+(\d+)\s+(\d+)\s+(.*)$/);
      return m ? { pid: +m[1], ppid: +m[2], rss: +m[3], args: m[4] } : null;
    })
    .filter((r): r is { pid: number; ppid: number; rss: number; args: string } => r !== null);
  const roots = rows.filter((r) => /playwright_chromiumdev_profile/.test(r.args) && !/--type=/.test(r.args));
  const tree = new Set(roots.map((r) => r.pid));
  let grew = true;
  while (grew) {
    grew = false;
    for (const r of rows) if (!tree.has(r.pid) && tree.has(r.ppid)) (tree.add(r.pid), (grew = true));
  }
  return Math.round(rows.filter((r) => tree.has(r.pid)).reduce((a, r) => a + r.rss, 0) / 1024);
}

/** Hooks readPixels and long tasks before the app loads. */
async function instrument(page: Page) {
  await page.addInitScript(() => {
    const w = window as unknown as { __rp: { t: number; bytes: number; ms: number }[]; __draw: number[]; __long: number[] };
    w.__rp = [];
    w.__draw = [];
    w.__long = [];
    const proto = WebGL2RenderingContext.prototype;
    const orig = proto.readPixels;
    proto.readPixels = function (this: WebGL2RenderingContext, ...args: unknown[]) {
      const [, , width, height] = args as number[];
      const t = performance.now();
      const r = (orig as (...a: unknown[]) => void).apply(this, args);
      w.__rp.push({ t, bytes: width * height * 4, ms: performance.now() - t });
      return r;
    } as typeof orig;
    for (const name of ["drawArrays", "drawElements"] as const) {
      const fn = proto[name] as (...a: unknown[]) => void;
      (proto as unknown as Record<string, unknown>)[name] = function (this: WebGL2RenderingContext, ...args: unknown[]) {
        w.__draw.push(performance.now());
        return fn.apply(this, args);
      };
    }
    new PerformanceObserver((list) => {
      for (const e of list.getEntries()) w.__long.push(e.duration);
    }).observe({ type: "longtask", buffered: true });
  });
}

async function heapMb(page: Page): Promise<number> {
  const cdp = await page.context().newCDPSession(page);
  await cdp.send("Performance.enable");
  const { metrics } = await cdp.send("Performance.getMetrics");
  await cdp.detach();
  const used = metrics.find((m) => m.name === "JSHeapUsedSize")?.value ?? 0;
  return Math.round(used / 1024 / 1024);
}

/** Waits until no readPixels happened for `quietMs`, returns the time of the last one. */
async function settle(page: Page, since: number, quietMs = 400, timeoutMs = 30_000): Promise<number | null> {
  return page.evaluate(
    ({ since, quietMs, timeoutMs }) =>
      new Promise<number | null>((resolve) => {
        const w = window as unknown as { __rp: { t: number }[] };
        const start = performance.now();
        const tick = () => {
          const after = w.__rp.filter((r) => r.t > since);
          const last = after.length ? after[after.length - 1].t : null;
          const now = performance.now();
          if (last !== null && now - last > quietMs) return resolve(last);
          if (now - start > timeoutMs) return resolve(last);
          setTimeout(tick, 25);
        };
        tick();
      }),
    { since, quietMs, timeoutMs },
  );
}

const now = (page: Page) => page.evaluate(() => performance.now());
const median = (xs: number[]) => [...xs].sort((a, b) => a - b)[Math.floor(xs.length / 2)];

for (const file of FILES) {
  test(`perf: ${file}`, async ({ page, browserName }) => {
    test.setTimeout(600_000);
    const result: Record<string, unknown> = { file, browserName, project: test.info().project.name };
    await instrument(page);
    await openApp(page);
    result.renderer = await page.evaluate(() => {
      const gl = document.createElement("canvas").getContext("webgl2");
      const ext = gl?.getExtension("WEBGL_debug_renderer_info");
      return ext ? gl!.getParameter(ext.UNMASKED_RENDERER_WEBGL) : "unknown";
    });
    result.rssStartMb = chromeRssMb();

    let t = Date.now();
    await importFiles(page, [path.join(FIXTURES, "raw", file)]);
    result.importMs = Date.now() - t;
    result.rssAfterImportMb = chromeRssMb();

    let t0 = await now(page);
    t = Date.now();
    await page.getByTestId("photo-grid").locator("[data-photo-id]").first().dblclick();
    await expect(page.getByTestId("develop-canvas")).toBeVisible({ timeout: 120_000 });
    await settle(page, t0, 800, 120_000);
    result.openDevelopMs = Date.now() - t;
    result.rssDevelopMb = chromeRssMb();
    result.heapDevelopMb = await heapMb(page);

    // Single slider steps: time from key press to the last readback of that render.
    const exposure = page.getByRole("slider", { name: /^Exposure/ });
    await exposure.focus();
    const steps: number[] = [];
    const readbackBytes: number[] = [];
    const drawDone: number[] = [];
    const readbackStall: number[] = [];
    for (let i = 0; i < 12; i++) {
      t0 = await now(page);
      await page.keyboard.press(i % 2 ? "ArrowLeft" : "ArrowRight");
      const last = await settle(page, t0, 300);
      if (last !== null) steps.push(Math.round(last - t0));
      const m = await page.evaluate((s) => {
        const w = window as unknown as { __rp: { t: number; bytes: number; ms: number }[]; __draw: number[] };
        const rp = w.__rp.filter((r) => r.t > s);
        const firstRp = rp.length ? rp[0].t : Infinity;
        const draws = w.__draw.filter((d) => d > s && d < firstRp);
        return { bytes: rp.reduce((a, r) => a + r.bytes, 0), stall: rp.reduce((a, r) => a + r.ms, 0), lastDraw: draws.length ? draws[draws.length - 1] - s : null, n: rp.length };
      }, t0);
      readbackBytes.push(m.bytes);
      readbackStall.push(Math.round(m.stall));
      if (m.lastDraw !== null) drawDone.push(Math.round(m.lastDraw));
      if (i === 0) result.readbacksPerStep = m.n;
    }
    result.sliderStepMs = { median: median(steps), max: Math.max(...steps), all: steps };
    result.renderSubmittedMs = { median: median(drawDone), max: Math.max(...drawDone) };
    result.readbackStallMsPerStep = { median: median(readbackStall), max: Math.max(...readbackStall) };
    result.readbackMbPerStep = Math.round(median(readbackBytes) / 1024 / 102.4) / 10;

    // A fast "drag": 30 steps without waiting, then the time until the screen is settled.
    await page.evaluate(() => ((window as unknown as { __long: number[] }).__long.length = 0));
    t0 = await now(page);
    for (let i = 0; i < 30; i++) await page.keyboard.press("ArrowRight");
    const lastDrag = await settle(page, t0, 500);
    result.drag30SettleMs = lastDrag === null ? null : Math.round(lastDrag - t0);
    result.drag30LongTasks = await page.evaluate(() => {
      const l = (window as unknown as { __long: number[] }).__long;
      return { count: l.length, totalMs: Math.round(l.reduce((a, b) => a + b, 0)), maxMs: Math.round(Math.max(0, ...l)) };
    });
    result.rssAfterSlidersMb = chromeRssMb();
    result.heapAfterSlidersMb = await heapMb(page);

    // Zoom to 100 %: the full-resolution detail.
    t = Date.now();
    const vp = (await page.getByTestId("viewport").boundingBox())!;
    await page.mouse.dblclick(vp.x + vp.width / 2, vp.y + vp.height / 2);
    await expect(page.getByTestId("detail-canvas")).toBeVisible({ timeout: 120_000 });
    result.zoom100Ms = Date.now() - t;
    result.rssZoomedMb = chromeRssMb();
    result.heapZoomedMb = await heapMb(page);
    await page.mouse.dblclick(vp.x + vp.width / 2, vp.y + vp.height / 2); // back to fit
    await page.waitForTimeout(2000);
    result.rssBackToFitMb = chromeRssMb();

    // Full-size export (JPEG), sampling peak memory while it runs.
    let peak = 0;
    const sampler = setInterval(() => (peak = Math.max(peak, chromeRssMb())), 250);
    t = Date.now();
    await page.keyboard.press("Control+Shift+E");
    const dialog = page.getByRole("dialog", { name: /^Export/ });
    await expect(dialog).toBeVisible();
    const download = page.waitForEvent("download", { timeout: 300_000 });
    await dialog.getByTestId("start-export").click();
    await download;
    clearInterval(sampler);
    result.exportMs = Date.now() - t;
    result.rssExportPeakMb = peak;

    fs.appendFileSync(OUT, JSON.stringify(result) + "\n");
    console.log(JSON.stringify(result));
  });
}
