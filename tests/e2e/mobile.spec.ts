import type { Page } from "@playwright/test";
import { expect, test } from "./fixtures";
import { importFiles, JPEG_A, JPEG_B, openApp } from "./helpers";

test("mobile: import, edit in a slide-up panel and swipe between photos", async ({ page }) => {
  await openApp(page);
  await expect(page.getByTestId("mobile-shell")).toBeVisible();
  await importFiles(page, [JPEG_A, JPEG_B], page.getByTestId("tab-import"));
  await expect(page.getByTestId("photo-count")).toHaveText("2 photos");

  // Search and filters open in a panel of their own; the header shows the count and that filters are on.
  await page.getByRole("button", { name: "Search and filter" }).tap();
  const sheet = page.getByTestId("mobile-sheet");
  await expect(sheet.getByLabel("Thumbnail size")).toHaveCount(0); // the phone grid has its own size
  await sheet.getByTestId("search").fill("gradient-b");
  await expect(page.getByTestId("photo-count")).toHaveText("1 photo");
  await expect(page.locator("[data-photo-id]")).toHaveCount(1);
  // The lens and exposure filters wrap onto lines of their own; nothing sticks out sideways.
  await sheet.getByRole("button", { name: "More filters" }).tap();
  await expect(sheet.getByRole("group", { name: "Lens and exposure filters" })).toBeVisible();
  const overflow = await page.evaluate(() => {
    const out: string[] = [];
    if (document.documentElement.scrollWidth > window.innerWidth) out.push("page");
    for (const el of document.querySelectorAll('[data-testid="mobile-sheet"] *')) {
      const r = el.getBoundingClientRect();
      if (r.width > 0 && (r.right > window.innerWidth + 0.5 || r.left < -0.5)) out.push(el.getAttribute("aria-label") ?? el.tagName);
    }
    return out;
  });
  expect(overflow).toEqual([]);
  await page.getByRole("button", { name: "Close panel" }).click({ position: { x: 10, y: 10 } });
  await expect(page.getByRole("button", { name: "Search and filter (filters on)" })).toBeVisible();
  await page.getByRole("button", { name: "Search and filter (filters on)" }).tap();
  await sheet.getByRole("button", { name: "Clear filters" }).tap();
  await expect(page.getByTestId("photo-count")).toHaveText("2 photos");
  await page.getByRole("button", { name: "Close panel" }).click({ position: { x: 10, y: 10 } });
  await expect(page.getByRole("button", { name: "Search and filter", exact: true })).toBeVisible();

  await page.locator("[data-photo-id]").first().tap();
  await page.getByTestId("tab-edit").tap();
  await expect(page.getByTestId("develop-canvas")).toBeVisible({ timeout: 60_000 });
  const header = page.locator("header");
  const first = await header.innerText();

  await page.getByTestId("tab-adjust").tap();
  await expect(page.getByTestId("mobile-sheet")).toBeVisible();
  await expect(page.getByTestId("develop-panel")).toBeVisible();
  await page.getByTestId("tab-adjust").tap();
  await expect(page.getByTestId("mobile-sheet")).toHaveCount(0);

  // One-finger swipe to the left shows the next photo.
  const box = (await page.getByTestId("viewport").boundingBox())!;
  const cdp = await page.context().newCDPSession(page);
  const y = box.y + box.height / 2;
  const startX = box.x + box.width - 40;
  await cdp.send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: [{ x: startX, y }] });
  for (let i = 1; i <= 8; i++) {
    await cdp.send("Input.dispatchTouchEvent", { type: "touchMove", touchPoints: [{ x: startX - i * 30, y }] });
  }
  await cdp.send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
  await expect(header).not.toHaveText(first);
});

test("mobile: two fingers pinch-zoom the photo around the point between them", async ({ page }) => {
  await openApp(page);
  await importFiles(page, [JPEG_A], page.getByTestId("tab-import"));
  await page.locator("[data-photo-id]").first().tap();
  await page.getByTestId("tab-edit").tap();
  const canvas = page.getByTestId("develop-canvas");
  await expect(canvas).toBeVisible({ timeout: 60_000 });
  await expect(page.getByTestId("zoom-level")).toHaveText("Fit");
  // The preview uses the full width of the phone.
  const viewport = (await page.getByTestId("viewport").boundingBox())!;
  expect(viewport.width).toBeCloseTo(page.viewportSize()!.width, 0);
  const before = (await canvas.boundingBox())!;

  // Spread two fingers from 60 px to 240 px apart, a little left of the photo's centre.
  const cx = before.x + before.width * 0.4;
  const cy = before.y + before.height * 0.5;
  const cdp = await page.context().newCDPSession(page);
  const fingers = (half: number) => [
    { x: cx - half, y: cy, id: 1 },
    { x: cx + half, y: cy, id: 2 },
  ];
  await cdp.send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: fingers(30) });
  for (let half = 40; half <= 120; half += 10) await cdp.send("Input.dispatchTouchEvent", { type: "touchMove", touchPoints: fingers(half) });
  await cdp.send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });

  // The fingers moved 4× apart, so the photo is shown 4× larger …
  await expect(page.getByTestId("zoom-level")).not.toHaveText("Fit");
  const after = (await canvas.boundingBox())!;
  expect(after.width / before.width).toBeCloseTo(4, 1);
  // … and the point of the photo between the fingers stayed under them.
  expect((cx - after.x) / after.width).toBeCloseTo((cx - before.x) / before.width, 2);
  expect((cy - after.y) / after.height).toBeCloseTo((cy - before.y) / before.height, 2);
});

test("mobile: a workflow is opened from the library and run, its manual step done through the Info panel", async ({ page }) => {
  await openApp(page);
  await importFiles(page, [JPEG_A, JPEG_B], page.getByTestId("tab-import"));
  await page.getByRole("button", { name: "Workflows" }).tap();
  const dialog = page.getByRole("dialog", { name: "Workflows" });
  await expect(dialog).toBeVisible();
  // The dialog fits the phone's screen.
  const width = page.viewportSize()!.width;
  const box = (await dialog.boundingBox())!;
  expect(box.x).toBeGreaterThanOrEqual(0);
  expect(box.x + box.width).toBeLessThanOrEqual(width);
  await dialog.getByRole("button", { name: "Quick cull" }).tap();
  await dialog.getByTestId("run-workflow").tap();
  await expect(dialog).toHaveCount(0);

  // The manual cull step waits; the photo is picked in the Info panel, then the run continues.
  const runner = page.getByTestId("workflow-runner");
  await expect(runner).toHaveAttribute("data-status", "waiting");
  await expect(page.locator("[data-photo-id]")).toHaveCount(2);
  await page.locator("[data-photo-id]").first().tap();
  await page.getByTestId("tab-info").tap();
  await page.getByTestId("mobile-sheet").getByRole("button", { name: "Pick (P)" }).tap();
  await expect(page.getByTestId("mobile-sheet").getByRole("button", { name: "Pick (P)" })).toHaveAttribute("aria-pressed", "true");
  await page.getByTestId("tab-info").tap();
  await runner.getByTestId("workflow-continue").tap();
  await expect(runner).toHaveAttribute("data-status", "done");
  // On the phone the panel is one line; the log is in its details.
  await expect(runner.getByTestId("workflow-log")).toHaveCount(0);
  await runner.getByRole("button", { name: "Show workflow details" }).tap();
  await expect(runner.getByTestId("workflow-log")).toContainText("1 photo of 2 kept");
  await expect(runner.getByTestId("workflow-log")).toContainText("1 photo added to “Selects”");
  await runner.getByRole("button", { name: "Close" }).tap();
  await expect(runner).toHaveCount(0);
});

/** Controls in the phone's bars and slide-up panel smaller than a fingertip, and text fields that make iOS zoom. */
async function touchProblems(page: Page): Promise<string[]> {
  return page.evaluate(() => {
    const out: string[] = [];
    const scope = document.querySelectorAll('[data-testid="mobile-shell"] header, nav[aria-label="Main"], [data-testid="mobile-sheet"]');
    for (const root of scope) {
      for (const el of root.querySelectorAll<HTMLElement>("button, a, select, input, textarea")) {
        const r = el.getBoundingClientRect();
        if (!r.width || !r.height) continue;
        const type = el.getAttribute("type");
        const name = el.getAttribute("aria-label") ?? el.textContent?.trim().slice(0, 30) ?? el.tagName;
        if (type !== "checkbox" && type !== "radio" && type !== "range" && (r.width < 32 || r.height < 32)) out.push(`${name} ${Math.round(r.width)}×${Math.round(r.height)}`);
        if (el.matches("select, textarea, input:not([type=range], [type=checkbox], [type=radio], [type=file])") && parseFloat(getComputedStyle(el).fontSize) < 16) out.push(`${name} text under 16 px`);
      }
    }
    return out;
  });
}

test("mobile: every control in the bars and panels is big enough for a finger", async ({ page }) => {
  await openApp(page);
  await importFiles(page, [JPEG_A], page.getByTestId("tab-import"));
  expect(await touchProblems(page)).toEqual([]);
  await page.locator("[data-photo-id]").first().tap();
  const close = () => page.getByRole("button", { name: "Close panel" }).click({ position: { x: 10, y: 10 } });

  await page.getByTestId("tab-info").tap();
  await page.getByTestId("mobile-sheet").getByRole("button", { name: "Metadata" }).tap();
  expect(await touchProblems(page)).toEqual([]);
  await close();
  await page.getByTestId("tab-sources").tap();
  expect(await touchProblems(page)).toEqual([]);
  await close();
  await page.getByRole("button", { name: "Search and filter" }).tap();
  await page.getByTestId("mobile-sheet").getByRole("button", { name: "More filters" }).tap();
  expect(await touchProblems(page)).toEqual([]);
  await close();

  await page.getByTestId("tab-edit").tap();
  await expect(page.getByTestId("develop-canvas")).toBeVisible({ timeout: 60_000 });
  expect(await touchProblems(page)).toEqual([]);
  for (const tab of ["adjust", "presets", "history"]) {
    await page.getByTestId(`tab-${tab}`).tap();
    await expect(page.getByTestId("mobile-sheet")).toBeVisible();
    expect(await touchProblems(page), tab).toEqual([]);
    await page.getByTestId(`tab-${tab}`).tap();
  }
});

test("mobile: the one-line workflow bar says what each step does, and a step that asks first shows its details", async ({ page }) => {
  await openApp(page);
  await importFiles(page, [JPEG_A], page.getByTestId("tab-import"));
  await page.getByRole("button", { name: "Workflows" }).tap();
  const dialog = page.getByRole("dialog", { name: "Workflows" });
  await dialog.getByRole("button", { name: "Client delivery" }).tap();
  await dialog.getByTestId("run-workflow").tap();
  const runner = page.getByTestId("workflow-runner");
  const summary = runner.getByRole("status");
  const toggle = (name: string) => runner.getByRole("button", { name }).tap();

  // A manual step: its instruction is on the bar; the details stay closed.
  await expect(runner).toHaveAttribute("data-status", "waiting");
  await expect(summary).toContainText("Rate and flag the photos, then continue.");
  await expect(runner.getByRole("button", { name: "Show workflow details" })).toBeVisible();
  await page.locator("[data-photo-id]").first().tap();
  await page.getByTestId("tab-info").tap();
  await page.getByTestId("mobile-sheet").getByRole("button", { name: "Pick (P)" }).tap();
  await page.getByTestId("tab-info").tap();
  await runner.getByTestId("workflow-continue").tap();
  await expect(summary).toContainText("Edit the photos, then continue.");
  await runner.getByTestId("workflow-continue").tap();

  // The export asks first: its details open by themselves, naming the export preset.
  await expect(runner.getByTestId("workflow-continue")).toHaveText("Run step");
  await expect(runner).toContainText("Run this step now? Export with “Full size JPEG (sRGB)”.");
  await toggle("Hide workflow details");
  await expect(runner).not.toContainText("Run this step now?");
  await toggle("Show workflow details");
  await runner.getByRole("button", { name: "Cancel workflow" }).tap();
  await expect(runner).toHaveAttribute("data-status", "cancelled");
  // The finished run's details start closed.
  await expect(runner.getByRole("button", { name: "Show workflow details" })).toBeVisible();
});

test.describe("phone on its side", () => {
  test.use({ viewport: { width: 863, height: 360 } });
  test("mobile: a phone turned on its side keeps the phone layout", async ({ page }) => {
    await openApp(page);
    await expect(page.getByTestId("mobile-shell")).toBeVisible();
    await importFiles(page, [JPEG_A], page.getByTestId("tab-import"));
    await page.locator("[data-photo-id]").first().tap();
    await page.getByTestId("tab-edit").tap();
    await expect(page.getByTestId("develop-canvas")).toBeVisible({ timeout: 60_000 });
    // The photo gets the whole width between the bars.
    const viewport = (await page.getByTestId("viewport").boundingBox())!;
    expect(viewport.width).toBeCloseTo(863, 0);
  });

  test("mobile: with the notch on the left, no control or text sits under it", async ({ page }) => {
    const cdp = await page.context().newCDPSession(page);
    await cdp.send("Emulation.setSafeAreaInsetsOverride", { insets: { top: 0, bottom: 21, left: 59, right: 0 } });
    await openApp(page);
    // The on-screen keyboard overlays the page, so focusing a field cannot switch the layout.
    await expect(page.locator('meta[name="viewport"]')).toHaveAttribute("content", /interactive-widget=resizes-visual/);
    await importFiles(page, [JPEG_A], page.getByTestId("tab-import"));
    await page.getByRole("button", { name: "Workflows" }).tap();
    const dialog = page.getByRole("dialog", { name: "Workflows" });
    await dialog.getByRole("button", { name: "Quick cull" }).tap();
    await dialog.getByTestId("run-workflow").tap();
    await expect(page.getByTestId("workflow-runner")).toHaveAttribute("data-status", "waiting");
    await page.locator("[data-photo-id]").first().tap();
    await page.getByTestId("tab-edit").tap();
    await expect(page.getByTestId("develop-canvas")).toBeVisible({ timeout: 60_000 });
    // The running workflow takes one line, so the photo keeps most of the short screen.
    expect((await page.getByTestId("workflow-runner").boundingBox())!.height).toBeLessThanOrEqual(56);
    expect((await page.getByTestId("viewport").boundingBox())!.height).toBeGreaterThan(120);
    const under = await page.evaluate(() => {
      const out: string[] = [];
      for (const el of document.querySelectorAll('[data-testid="mobile-shell"] button, [data-testid="workflow-runner"] p, [data-testid="workflow-runner"] span')) {
        const r = el.getBoundingClientRect();
        if (r.width && r.left < 59) out.push(`${el.getAttribute("aria-label") ?? el.textContent?.trim().slice(0, 30)} at ${Math.round(r.left)}`);
      }
      return out;
    });
    expect(under).toEqual([]);
  });
});

test("mobile: on a phone with a notch and a home indicator the bars make room instead of squeezing", async ({ page }) => {
  const cdp = await page.context().newCDPSession(page);
  await cdp.send("Emulation.setSafeAreaInsetsOverride", { insets: { top: 59, bottom: 34, left: 0, right: 0 } });
  await openApp(page);
  const height = page.viewportSize()!.height;
  const search = (await page.getByRole("button", { name: "Search and filter" }).boundingBox())!;
  expect(search.y).toBeGreaterThanOrEqual(59);
  expect(search.height).toBeGreaterThanOrEqual(40);
  const tab = (await page.getByTestId("tab-import").boundingBox())!;
  expect(tab.y + tab.height).toBeLessThanOrEqual(height - 34 + 0.5);
  expect(tab.height).toBeGreaterThanOrEqual(48);
});
