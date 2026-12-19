import { existsSync, readFileSync } from "node:fs";
import { expect, test } from "./fixtures";
import { CR2, FIXTURES, importFiles, JPEG_A, JPEG_B, openApp } from "./helpers";

test.beforeEach(async ({ page }) => {
  await openApp(page);
});

test("imports JPEGs, reads metadata and organises them by date", async ({ page }) => {
  await expect(page.getByText("Your catalog is empty.")).toBeVisible();
  await importFiles(page, [JPEG_A, JPEG_B]);
  const grid = page.getByTestId("photo-grid");
  await expect(grid.locator("[data-photo-id]")).toHaveCount(2);
  await expect(page.getByTestId("photo-count")).toHaveText("2 photos");
  // Folder template {date:YYYY}/{date:YYYY-MM-DD} uses the EXIF capture date.
  await expect(page.getByRole("button", { name: /2024-06-15/ })).toBeVisible();

  await grid.locator("[data-photo-id]").first().click();
  await page.getByRole("button", { name: "Metadata" }).click();
  await expect(page.getByTestId("info-panel")).toContainText("TestCam");
  await expect(page.getByTestId("info-panel")).toContainText("f/2.8");

  // Re-importing the same files skips duplicates.
  await page.getByTestId("open-import").click();
  await page.locator('input[type=file]:not([webkitdirectory])').setInputFiles([JPEG_A]);
  await page.getByRole("button", { name: "Import 1 photo" }).click();
  await expect(page.getByTestId("import-report")).toContainText("0 imported");
  await expect(page.getByTestId("import-report")).toContainText(/duplicate/i);
});

test("rates, flags, labels, filters, makes virtual copies and trashes", async ({ page }) => {
  await importFiles(page, [JPEG_A, JPEG_B]);
  const tiles = page.getByTestId("photo-grid").locator("[data-photo-id]");
  await tiles.first().click();
  await page.keyboard.press("4");
  await page.keyboard.press("p");
  await page.keyboard.press("6");

  await page.getByLabel("Search photos").fill("gradient-b");
  await expect(tiles).toHaveCount(1);
  await page.getByLabel("Search photos").fill("");

  // Views: compare (C with two selected), loupe (E), list, back to grid (G).
  await tiles.nth(1).click({ modifiers: ["ControlOrMeta"] });
  await page.keyboard.press("c");
  await expect(page.getByTestId("compare-view")).toBeVisible();
  await page.keyboard.press("e");
  await expect(page.getByTestId("loupe")).toBeVisible();
  await page.getByRole("radio", { name: "List" }).click();
  await expect(page.getByTestId("library-view").getByRole("row")).toHaveCount(3); // header + 2
  await page.keyboard.press("g");
  await tiles.first().click();

  await page.getByLabel("Minimum rating").selectOption("4");
  await expect(tiles).toHaveCount(1);
  await page.getByRole("button", { name: "Clear filters" }).click();
  await expect(tiles).toHaveCount(2);

  await tiles.first().click({ button: "right" });
  await page.getByTestId("menu-virtual-copy").click();
  await expect(tiles).toHaveCount(3);
  await expect(page.getByTestId("photo-grid")).toContainText("Copy 1");

  await page.keyboard.press("Delete");
  await expect(tiles).toHaveCount(2);
  await page.getByRole("button", { name: /^Trash/ }).click();
  await expect(tiles).toHaveCount(1);
  await tiles.first().click();
  await page.keyboard.press("Delete"); // restores inside the trash
  await expect(tiles).toHaveCount(0);

  await page.keyboard.press("?");
  await expect(page.getByTestId("shortcuts")).toContainText("Reject");
  await page.keyboard.press("Escape");
  await expect(page.getByTestId("shortcuts")).toHaveCount(0);
});

test("develops a photo with history, undo, snapshots and copy/paste", async ({ page }) => {
  await importFiles(page, [JPEG_A, JPEG_B]);
  const tiles = page.getByTestId("photo-grid").locator("[data-photo-id]");
  await tiles.first().dblclick();
  await expect(page.getByTestId("develop-panel")).toBeVisible();
  await expect(page.getByTestId("develop-canvas")).toBeVisible({ timeout: 60_000 });

  const history = page.getByTestId("history-list");
  const exposure = page.getByRole("slider", { name: /^Exposure/ });
  await exposure.focus();
  await page.keyboard.press("ArrowRight");
  await expect(history.locator("li")).toHaveCount(2);
  await expect(history.locator('[aria-current="step"]')).toContainText("Exposure");

  await page.getByTestId("viewport").click();
  await page.keyboard.press("Control+z");
  await expect(history.locator('[aria-current="step"]')).toContainText("Import");
  await page.keyboard.press("Control+Shift+z");
  await expect(history.locator('[aria-current="step"]')).toContainText("Exposure");

  // A key press at a slider without a change adds no step.
  await page.getByRole("slider", { name: /^Profile amount|^Amount/ }).first().focus();
  await page.keyboard.press("End");
  await page.keyboard.press("End");
  const stepsAfterEnd = await history.locator("li").count();
  await page.keyboard.press("End");
  await expect(history.locator("li")).toHaveCount(stepsAfterEnd);

  await page.getByRole("button", { name: "Auto", exact: true }).click();
  await expect(history.locator('[aria-current="step"]')).toContainText("Auto tone");
  await page.getByTestId("reset-settings").click();
  await expect(history.locator('[aria-current="step"]')).toContainText("Reset");
  await page.keyboard.press("Control+z");
  await expect(history.locator('[aria-current="step"]')).toContainText("Auto tone");

  page.once("dialog", (d) => d.accept("Brighter"));
  await page.getByRole("button", { name: "New snapshot" }).click();
  await expect(page.getByTestId("snapshots-panel")).toContainText("Brighter");

  // Copy settings and paste them onto the other photo (selected with ctrl-click in the filmstrip).
  await page.getByTestId("copy-settings").click();
  await page.getByRole("dialog").getByRole("button", { name: "Copy" }).click();
  await page.getByTestId("filmstrip").locator("[data-photo-id]").nth(1).click({ modifiers: ["ControlOrMeta"] });
  await page.getByTestId("paste-settings").click();
  await expect(page.getByText("Pasted onto 1 photo.")).toBeVisible();

  // Both photos now count as edited.
  await page.getByTestId("module-library").click();
  await expect(page.getByTestId("photo-grid").getByLabel("Edited")).toHaveCount(2);
});

test("imports Lightroom presets with a compatibility report and applies them", async ({ page }) => {
  await importFiles(page, [JPEG_A]);
  await page.getByTestId("photo-grid").locator("[data-photo-id]").first().dblclick();
  await expect(page.getByTestId("develop-canvas")).toBeVisible({ timeout: 60_000 });

  await page.getByRole("button", { name: "Import presets" }).click();
  await page.getByTestId("preset-file-input").setInputFiles([
    `${FIXTURES}/presets/lightroom-classic-warm-film.xmp`,
    `${FIXTURES}/presets/legacy-matte.lrtemplate`,
  ]);
  const dialog = page.getByRole("dialog");
  await expect(dialog).toContainText("Warm Film 01");
  await dialog.getByRole("button", { name: "Report" }).first().click();
  await expect(dialog).toContainText(/settings/i);
  await page.getByTestId("save-presets").click();

  const items = page.getByTestId("preset-item");
  await expect(items).toHaveCount(2);
  // Hovering a preset previews it on the photo without touching the settings.
  const exposureValue = page.getByRole("button", { name: "Edit Exposure value" });
  await items.filter({ hasText: "Warm Film 01" }).hover();
  await expect(page.getByTestId("preview-label")).toHaveText("Preview: Warm Film 01");
  await expect(exposureValue).toHaveText("0.00");
  await page.getByTestId("viewport").hover();
  await expect(page.getByTestId("preview-label")).toHaveCount(0);

  const thumbnail = page.getByTestId("filmstrip").locator("img").first();
  const before = await thumbnail.getAttribute("src");
  await items.filter({ hasText: "Warm Film 01" }).click();
  // The catalog thumbnail is re-rendered from the edit shortly after it is committed.
  await expect(thumbnail).not.toHaveAttribute("src", before ?? "", { timeout: 15_000 });
  await expect(page.getByTestId("history-list").locator('[aria-current="step"]')).toContainText("Preset: Warm Film 01");
  // The amount slider re-applies the preset at a different strength as one new step.
  const amount = page.getByRole("slider", { name: /^Amount · Warm Film 01/ });
  await amount.focus();
  await page.keyboard.press("ArrowLeft");
  await expect(page.getByTestId("history-list").locator('[aria-current="step"]')).toContainText("(99 %)");
});

test.describe("RAW", () => {
  test.skip(!existsSync(CR2), "run `npm run fixtures` to download the RAW samples");

  test("imports and develops a Canon CR2", async ({ page }) => {
    await importFiles(page, [CR2]);
    await page.getByTestId("photo-grid").locator("[data-photo-id]").first().dblclick();
    await expect(page.getByTestId("develop-canvas")).toBeVisible({ timeout: 90_000 });
    await expect(page.getByText(/Shadows clipped/)).toBeVisible();
  });
});

test("keywords on a selection are added, not overwritten; panels collapse and resize", async ({ page }) => {
  await importFiles(page, [JPEG_A, JPEG_B]);
  const tiles = page.getByTestId("photo-grid").locator("[data-photo-id]");
  const keywords = page.getByTestId("info-panel").getByPlaceholder("Comma separated");

  await tiles.nth(0).click();
  await keywords.fill("alpha");
  await keywords.press("Enter");
  await tiles.nth(1).click();
  await keywords.fill("beta");
  await keywords.press("Enter");

  // Both selected, the second is active: focusing and leaving the field changes nothing.
  await tiles.nth(0).click({ modifiers: ["ControlOrMeta"] });
  await keywords.focus();
  await keywords.blur();
  await tiles.nth(1).click();
  await expect(keywords).toHaveValue("beta");

  // Adding a keyword with both selected keeps each photo's own keywords.
  await tiles.nth(0).click({ modifiers: ["ControlOrMeta"] });
  await keywords.fill("alpha, shared");
  await keywords.press("Enter");
  await tiles.nth(1).click();
  await expect(keywords).toHaveValue("beta, shared");
  await tiles.nth(0).click();
  await expect(keywords).toHaveValue("alpha, shared");

  // Panels: resize by dragging the handle, collapse with the top-bar toggle.
  const left = page.getByTestId("left-panel");
  const before = (await left.boundingBox())!.width;
  const handle = page.getByRole("separator", { name: "Resize left panel" });
  const box = (await handle.boundingBox())!;
  await page.mouse.move(box.x + 2, box.y + 100);
  await page.mouse.down();
  await page.mouse.move(box.x + 82, box.y + 100, { steps: 5 });
  await page.mouse.up();
  await expect.poll(async () => (await left.boundingBox())!.width).toBeGreaterThan(before + 60);
  await page.getByRole("button", { name: "Left panel" }).click();
  await expect(left).toHaveCount(0);
  await page.getByRole("button", { name: "Left panel" }).click();
  await expect(left).toBeVisible();
});

test("switching photos in Develop never stores one photo's image as another's thumbnail", async ({ page }) => {
  await importFiles(page, [JPEG_A, JPEG_B]);
  const strip = page.getByTestId("filmstrip");
  const thumbB = strip.locator("[data-photo-id]").nth(1).locator("img");
  await expect(thumbB).toHaveAttribute("src", /blob:/);
  const before = await thumbB.getAttribute("src");
  await page.getByTestId("photo-grid").locator("[data-photo-id]").first().dblclick();
  await expect(page.getByTestId("develop-canvas")).toBeVisible({ timeout: 60_000 });
  await page.keyboard.press("ArrowRight");
  await expect(page.getByTestId("develop-canvas")).toBeVisible();
  await page.waitForTimeout(2500); // longer than the thumbnail save delay
  await expect(thumbB).toHaveAttribute("src", before!);
});

test("a photo that received pasted settings in the Library gets a new thumbnail when opened", async ({ page }) => {
  await importFiles(page, [JPEG_A, JPEG_B]);
  const grid = page.getByTestId("photo-grid");
  const tiles = grid.locator("[data-photo-id]");
  const idB = await tiles.nth(1).getAttribute("data-photo-id");
  const tileB = grid.locator(`[data-photo-id="${idB}"]`);
  await expect(tileB.locator("img")).toHaveAttribute("src", /blob:/);
  const original = (await tileB.locator("img").getAttribute("src"))!;

  // Edit and copy photo A in Develop.
  await tiles.first().dblclick();
  await expect(page.getByTestId("develop-canvas")).toBeVisible({ timeout: 60_000 });
  await page.getByRole("slider", { name: /^Exposure/ }).focus();
  await page.keyboard.press("ArrowRight");
  await page.getByTestId("copy-settings").click();
  await page.getByRole("dialog").getByRole("button", { name: "Copy" }).click();

  // Paste onto B in the Library, where B is never rendered with its new settings.
  await page.getByTestId("module-library").click();
  await tileB.click();
  await page.keyboard.press("Control+Shift+V");
  await expect(grid.getByLabel("Edited")).toHaveCount(2);
  await page.waitForTimeout(2500); // longer than the thumbnail save delay
  await expect(tileB.locator("img")).toHaveAttribute("src", original);

  // Opening B renders its edit and stores a new thumbnail.
  await tileB.dblclick();
  await expect(page.getByTestId("develop-canvas")).toBeVisible({ timeout: 60_000 });
  await page.getByTestId("module-library").click();
  await expect(tileB.locator("img")).not.toHaveAttribute("src", original, { timeout: 15_000 });
});

test("dropping preset files on the preset import dialog does not start a photo import", async ({ page }) => {
  await importFiles(page, [JPEG_A]);
  await page.getByTestId("photo-grid").locator("[data-photo-id]").first().dblclick();
  await expect(page.getByTestId("develop-canvas")).toBeVisible({ timeout: 60_000 });
  await page.getByRole("button", { name: "Import presets" }).click();

  const xmp = readFileSync(`${FIXTURES}/presets/lightroom-classic-warm-film.xmp`, "utf8");
  const dataTransfer = await page.evaluateHandle((text) => {
    const dt = new DataTransfer();
    dt.items.add(new File([text], "warm-film.xmp", { type: "application/rdf+xml" }));
    return dt;
  }, xmp);
  const zone = page.getByRole("dialog").getByText("Drop XMP, DNG, LRTemplate, ZIP or .pepreset files here");
  await zone.dispatchEvent("dragenter", { dataTransfer });
  await zone.dispatchEvent("dragover", { dataTransfer });
  await expect(page.getByText("Drop photos or folders to import")).toHaveCount(0);
  await zone.dispatchEvent("drop", { dataTransfer });

  await expect(page.getByRole("dialog")).toContainText("Warm Film 01");
  await expect(page.getByRole("dialog")).toHaveCount(1);
});

test("F toggles full-screen, but not while typing in a field", async ({ page }) => {
  await importFiles(page, [JPEG_A]);
  const fullScreen = () => page.evaluate(() => document.fullscreenElement !== null);
  await page.getByTestId("photo-grid").locator("[data-photo-id]").first().click();
  await page.keyboard.press("f");
  await expect.poll(fullScreen).toBe(true);
  await page.keyboard.press("f");
  await expect.poll(fullScreen).toBe(false);

  // Typing an "f" into a field is text, not a shortcut.
  const keywords = page.getByTestId("info-panel").getByPlaceholder("Comma separated");
  await keywords.click();
  await page.keyboard.type("fog");
  await expect(keywords).toHaveValue("fog");
  expect(await fullScreen()).toBe(false);
});

test("a fast burst of wheel zoom adds up and keeps the point under the pointer", async ({ page }) => {
  await importFiles(page, [JPEG_A]);
  await page.getByTestId("photo-grid").locator("[data-photo-id]").first().dblclick();
  const canvas = page.getByTestId("develop-canvas");
  await expect(canvas).toBeVisible({ timeout: 60_000 });
  const before = (await canvas.boundingBox())!;
  const x = before.x + before.width * 0.3;
  const y = before.y + before.height * 0.6;
  // Ten wheel steps in one go, as a trackpad sends them: none may be lost to a stale view.
  await canvas.evaluate(
    (el, { x, y }) => {
      for (let i = 0; i < 10; i++) el.dispatchEvent(new WheelEvent("wheel", { deltaY: -100, clientX: x, clientY: y, bubbles: true, cancelable: true }));
    },
    { x, y },
  );
  await expect(page.getByTestId("zoom-level")).not.toHaveText("Fit");
  const after = (await canvas.boundingBox())!;
  // Each step zooms by e^0.15: ten give e^1.5 ≈ 4.48.
  expect(after.width / before.width).toBeCloseTo(Math.exp(1.5), 1);
  expect((x - after.x) / after.width).toBeCloseTo((x - before.x) / before.width, 2);
  expect((y - after.y) / after.height).toBeCloseTo((y - before.y) / before.height, 2);
});
