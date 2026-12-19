import { copyFile, mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import { readFileSync } from "node:fs";
import { expect, test } from "./fixtures";
import { CR2, JPEG_A, JPEG_B, openApp } from "./helpers";

test.beforeEach(async ({ page }) => {
  await openApp(page);
});

test("a file that cannot be decoded is reported as failed while the others import", async ({ page }) => {
  await page.getByTestId("open-import").click();
  await page.getByTestId("import-file-input").setInputFiles([
    { name: "good.jpg", mimeType: "image/jpeg", buffer: readFileSync(JPEG_A) },
    { name: "broken.jpg", mimeType: "image/jpeg", buffer: Buffer.from("this is not a JPEG") },
  ]);
  await page.getByTestId("start-import").click();

  const report = page.getByTestId("import-report");
  await expect(report).toContainText("1 imported", { timeout: 60_000 });
  await expect(report).toContainText("1 failed");
  await expect(report.getByRole("listitem").filter({ hasText: /^broken\.jpg: .+/ })).toHaveCount(1);
  await page.getByRole("button", { name: "Done" }).click();
  await expect(page.getByTestId("photo-count")).toHaveText("1 photo");
});

test("dropping files on the app opens the import dialog with them selected", async ({ page }) => {
  const jpeg = readFileSync(JPEG_A).toString("base64");
  const dataTransfer = await page.evaluateHandle((base64) => {
    const bytes = Uint8Array.from(atob(base64), (c) => c.charCodeAt(0));
    const dt = new DataTransfer();
    dt.items.add(new File([bytes], "dropped.jpg", { type: "image/jpeg" }));
    dt.items.add(new File(["notes"], "notes.txt", { type: "text/plain" }));
    return dt;
  }, jpeg);

  const target = page.getByText("Your catalog is empty.");
  await target.dispatchEvent("dragenter", { dataTransfer });
  await target.dispatchEvent("dragover", { dataTransfer });
  await expect(page.getByText("Drop photos or folders to import")).toBeVisible();
  await target.dispatchEvent("drop", { dataTransfer });
  await expect(page.getByText("Drop photos or folders to import")).toHaveCount(0);

  const dialog = page.getByRole("dialog", { name: "Import photos" });
  await expect(dialog.getByTestId("import-selection")).toContainText("1 photo selected · 1 other file ignored");
  await dialog.getByTestId("start-import").click();
  await expect(page.getByTestId("import-report")).toContainText("1 imported", { timeout: 60_000 });
  await page.getByRole("button", { name: "Done" }).click();
  await expect(page.getByTestId("photo-count")).toHaveText("1 photo");
});

test("choosing a folder imports the photos in it and its subfolders and ignores other files", async ({ page }) => {
  const root = await mkdtemp(path.join(tmpdir(), "import-folder-"));
  try {
    const shoot = path.join(root, "shoot");
    await mkdir(path.join(shoot, "day 2"), { recursive: true });
    await copyFile(JPEG_A, path.join(shoot, "a.jpg"));
    await copyFile(JPEG_B, path.join(shoot, "day 2", "b.jpg"));
    await writeFile(path.join(shoot, "notes.txt"), "not a photo");

    await page.getByTestId("open-import").click();
    await page.locator("input[type=file][webkitdirectory]").setInputFiles(shoot);
    await expect(page.getByTestId("import-selection")).toContainText("2 photos selected · 1 other file ignored");
    await page.getByTestId("start-import").click();
    await expect(page.getByTestId("import-report")).toContainText("2 imported", { timeout: 60_000 });
    await page.getByRole("button", { name: "Done" }).click();
    await expect(page.getByTestId("photo-count")).toHaveText("2 photos");
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

// A missing public/vendor/libraw used to fail with only "Importing a module script failed"
// (missing index.js) or hang forever (missing worker.js). Both now name the problem and the fix.
for (const missing of ["index.js", "worker.js"]) {
  test(`a missing RAW decoder file (${missing}) is reported with a readable message`, async ({ page }) => {
    await page.route(`**/vendor/libraw/${missing}`, (route) => route.fulfill({ status: 404, body: "Not found" }));
    await page.getByTestId("open-import").click();
    await page.getByTestId("import-file-input").setInputFiles([CR2, JPEG_A]);
    await page.getByTestId("start-import").click();

    const report = page.getByTestId("import-report");
    await expect(report).toContainText("1 imported", { timeout: 60_000 });
    await expect(report).toContainText("1 failed");
    await expect(report.getByRole("listitem").filter({ hasText: path.basename(CR2) })).toContainText(
      "The RAW decoder is missing. Run `npm install`",
    );
  });
}

test("shows which file is being imported while an import runs", async ({ page }) => {
  await page.getByTestId("open-import").click();
  // The RAW file goes first and takes seconds to decode, long enough to read the progress.
  await page.getByTestId("import-file-input").setInputFiles([CR2, JPEG_A]);
  await page.getByTestId("start-import").click();

  // Checked while the RAW file is still being read, before the report replaces the dialog.
  await expect(page.getByRole("button", { name: "Cancel" })).toBeDisabled();
  const status = page.getByRole("dialog").getByRole("status");
  await expect(status).toContainText(`Importing 1 of 2 — ${path.basename(CR2)}`);
  await expect(page.getByTestId("import-report")).toContainText("2 imported", { timeout: 120_000 });
});
