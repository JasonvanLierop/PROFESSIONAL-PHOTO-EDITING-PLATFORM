import { defineConfig, devices } from "@playwright/test";

/** Local measurement runs (tests/perf), against an already built app on PERF_PORT. Not for CI. */
const PORT = Number(process.env.PERF_PORT ?? 3100);

export default defineConfig({
  testDir: "tests/perf",
  timeout: 600_000,
  workers: 1,
  reporter: [["list"]],
  use: { baseURL: `http://localhost:${PORT}`, trace: "off", viewport: { width: 1440, height: 900 } },
  projects: [
    // Real Chrome with the Mac's GPU, as a user runs it.
    { name: "chrome-gpu", use: { ...devices["Desktop Chrome"], channel: "chrome", viewport: { width: 1440, height: 900 }, headless: false } },
    // The same on a Retina screen (device pixel ratio 2), like a MacBook.
    { name: "chrome-gpu-retina", use: { ...devices["Desktop Chrome HiDPI"], channel: "chrome", viewport: { width: 1440, height: 900 }, headless: false } },
    // Playwright's headless shell: software WebGL, like the e2e tests.
    { name: "headless-software", use: { ...devices["Desktop Chrome"], viewport: { width: 1440, height: 900 } } },
  ],
  webServer: {
    command: `npx next start -p ${PORT}`,
    url: `http://localhost:${PORT}`,
    timeout: 120_000,
    reuseExistingServer: true,
  },
});
