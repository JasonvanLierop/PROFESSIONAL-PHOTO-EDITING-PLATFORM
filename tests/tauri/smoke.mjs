// Smoke test of the built desktop app (Linux and Windows: where tauri-driver runs).
//
//   npm run tauri:build -- --no-bundle   # builds src-tauri/target/release/photo-editor
//   cargo install tauri-driver --locked  # plus WebKitWebDriver on Linux (apt: webkit2gtk-driver)
//   npm run test:tauri                   # on a desktop; on a server: xvfb-run -a npm run test:tauri
//
// Starts the app through tauri-driver (WebDriver) and checks that the interface loads and works
// on the device only: the catalog opens, a photo imports, the Content Security Policy blocks eval
// and other hosts in the page, and LibRaw's worker still runs. Then the Rust engine: a RAW file
// (tests/fixtures/raw, from `npm run fixtures`) is decoded and developed through Tauri's IPC, only
// the engine's commands are allowed, and opening the RAW in Develop decodes it in Rust. Uses the
// WebDriver protocol over fetch, so it needs no test framework. Writes a screenshot to
// test-results/tauri-smoke.png.
import { spawn } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const root = fileURLToPath(new URL("../..", import.meta.url));
const RAW = path.join(root, "tests/fixtures/raw/canon-5d-mark-ii.cr2");
const binary = path.join(root, "src-tauri/target/release", process.platform === "win32" ? "photo-editor.exe" : "photo-editor");
const DRIVER = "http://127.0.0.1:4444";

// A fresh catalog for every run: on Linux the web view keeps its data under XDG_DATA_HOME.
const dataHome = mkdtempSync(path.join(tmpdir(), "tauri-smoke-"));
const driver = spawn("tauri-driver", [], { stdio: ["ignore", "inherit", "inherit"], env: { ...process.env, XDG_DATA_HOME: dataHome } });
let session;
const failures = [];

async function webdriver(method, route, body) {
  const response = await fetch(`${DRIVER}${route}`, { method, headers: { "content-type": "application/json" }, body: body && JSON.stringify(body) });
  const { value } = await response.json();
  if (!response.ok) throw new Error(`${method} ${route}: ${value?.message ?? response.status}`);
  return value;
}

/** Runs `script` (an async function body) in the page and returns its result. */
const run = (script, ...args) => webdriver("POST", `/session/${session}/execute/async`, { script: `const done = arguments[arguments.length - 1]; (async () => { ${script} })().then(done, (e) => done("error: " + e));`, args });

async function waitFor(description, script, timeoutMs = 60_000) {
  const end = Date.now() + timeoutMs;
  while (Date.now() < end) {
    if (await run(script)) return;
    await new Promise((resolve) => setTimeout(resolve, 250));
  }
  throw new Error(`timed out waiting for ${description}`);
}

function check(name, actual, expected) {
  const ok = typeof expected === "function" ? expected(actual) : actual === expected;
  console.log(`${ok ? "ok  " : "FAIL"} ${name}: ${JSON.stringify(actual)}`);
  if (!ok) failures.push(name);
}

async function main() {
  for (let i = 0; ; i++) {
    try {
      await fetch(`${DRIVER}/status`);
      break;
    } catch (error) {
      if (i === 40) throw error;
      await new Promise((resolve) => setTimeout(resolve, 250));
    }
  }
  ({ sessionId: session } = await webdriver("POST", "/session", { capabilities: { alwaysMatch: { "tauri:options": { application: binary } } } }));

  await waitFor("the library", "return !!document.querySelector('[data-testid=library-view]')");
  check("title", await run("return document.title"), "Photo Editing Platform");
  check("served from inside the app", await run("return location.origin"), (o) => /^(tauri:\/\/localhost|http:\/\/tauri\.localhost)$/.test(o));
  check("no cloud features shown", await run("return /cloud/i.test(document.body.innerText)"), false);

  // The page's policy: no eval, no other hosts.
  check("eval in the page", await run("try { new Function('return 1')(); return 'allowed'; } catch (e) { return e.name; }"), "EvalError");
  check("request to another host", await run("try { await fetch('https://example.com/'); return 'reached'; } catch { return 'blocked'; }"), "blocked");
  const workerPolicy = (url) => run(`return (await fetch(${JSON.stringify(url)})).headers.get('content-security-policy')`);
  check("LibRaw worker may eval", await workerPolicy("/vendor/libraw/worker.js"), (p) => /script-src [^;]*'unsafe-eval'/.test(p ?? ""));
  check("other workers may not eval", await workerPolicy("/vendor/mediapipe/vision_wasm_internal.js"), (p) => !!p && !p.includes("'unsafe-eval'"));

  // LibRaw answers from its worker, which only starts when eval is allowed there (its bindings
  // are generated with new Function); a blocked worker never answers.
  const libraw = await run(`
    const { default: LibRaw } = await import('/vendor/libraw/index.js');
    const raw = new LibRaw();
    const timeout = new Promise((resolve) => setTimeout(() => resolve('no answer'), 20000));
    const answer = raw.open(new Uint8Array(1024)).then(() => 'answered', (e) => 'answered: ' + e.message);
    try { return await Promise.race([answer, timeout]); } finally { raw.dispose(); }`);
  check("LibRaw runs in its worker", libraw, (m) => m.startsWith("answered") && !/eval|security|policy/i.test(m));

  // Import a JPEG: decoding, previews and the catalog (IndexedDB) on the device.
  await pickImportFile(path.join(root, "tests/fixtures/images/gradient-a.jpg"));
  await run("document.querySelector('[data-testid=start-import]').click()");
  await waitFor("the import report", "return /1 imported/.test(document.querySelector('[data-testid=import-report]')?.textContent ?? '')");
  check("photo imported", await run("return document.querySelector('[data-testid=import-report]').textContent"), (t) => t.includes("1 imported"));

  await closeImportReport();
  await checkRustEngine();

  const png = await webdriver("GET", `/session/${session}/screenshot`);
  mkdirSync(path.join(root, "test-results"), { recursive: true });
  writeFileSync(path.join(root, "test-results/tauri-smoke.png"), Buffer.from(png, "base64"));
}

/** Closes the import report. */
const closeImportReport = () => run("[...document.querySelectorAll('button')].find((b) => b.textContent.trim() === 'Done').click(); return true");

/** Puts a file into the import dialog's file input (as a user picking it would). */
async function pickImportFile(file) {
  await run("document.querySelector('[data-testid=open-import]').click()");
  const input = await webdriver("POST", `/session/${session}/element`, { using: "css selector", value: "[data-testid=import-file-input]" });
  await webdriver("POST", `/session/${session}/element/${Object.values(input)[0]}/value`, { text: file });
}

async function checkRustEngine() {
  // From here on nothing may break the policy (the checks above did on purpose).
  await run("window.cspViolations = []; document.addEventListener('securitypolicyviolation', (e) => cspViolations.push(e.violatedDirective + ' ' + e.blockedURI)); return true");
  await pickImportFile(RAW);

  // The commands themselves, with the picked file's bytes, as src/lib/nativeEngine.ts calls them.
  const direct = await run(`
    const invoke = window.__TAURI_INTERNALS__.invoke;
    const bytes = new Uint8Array(await document.querySelector('[data-testid=import-file-input]').files[0].arrayBuffer());
    let t = performance.now();
    const photo = await invoke('open_photo', bytes, { headers: { 'x-photo-kind': 'raw', 'x-max-size': '2560' } });
    const openMs = performance.now() - t;
    t = performance.now();
    const pixels = await invoke('preview_pixels');
    const pixelsMs = performance.now() - t;
    const info = await invoke('engine_info');
    const settings = { light: { exposure: 0 } };
    const renderMs = [];
    let frame;
    for (let i = 0; i < 6; i++) {
      settings.light.exposure = i / 5;
      t = performance.now();
      frame = await invoke('render_preview', { settings });
      renderMs.push(performance.now() - t);
    }
    const notAllowed = await invoke('plugin:window|close').then(() => 'allowed', (e) => String(e));
    const badRequest = await invoke('open_photo', { path: '/etc/passwd' }).then(() => 'accepted', (e) => String(e));
    // For comparison: the browser build's decoder (LibRaw WebAssembly, settings of rawDecoder.ts).
    const { default: LibRaw } = await import('/vendor/libraw/index.js');
    const raw = new LibRaw();
    t = performance.now();
    await raw.open(bytes.slice(), { halfSize: true, useCameraWb: true, outputColor: 8, outputBps: 16, gamm: [1, 1], noAutoBright: true, highlight: 2, userQual: 3 });
    await raw.imageData();
    const wasmMs = performance.now() - t;
    raw.dispose();
    return { photo, openMs, pixelsMs, wasmMs, pixelBytes: pixels.byteLength, frameBytes: frame.byteLength, renderMs, info, notAllowed, badRequest };`);
  if (typeof direct === "string") throw new Error(direct);
  const { photo, info } = direct;
  console.log(`     engine: ${info.renderer}${info.gpuProblem ? ` (GPU: ${info.gpuProblem})` : ""}, LibRaw ${info.librawVersion}`);
  console.log(`     RAW open ${direct.openMs.toFixed(0)} ms (decode ${photo.decodeMs.toFixed(0)} ms), linear preview ${(direct.pixelBytes / 1e6).toFixed(1)} MB in ${direct.pixelsMs.toFixed(0)} ms; LibRaw WebAssembly decode ${direct.wasmMs.toFixed(0)} ms`);
  console.log(`     render + transfer per frame (${photo.previewWidth} × ${photo.previewHeight}): ${direct.renderMs.map((ms) => ms.toFixed(0)).join(", ")} ms`);
  check("Rust engine decodes the RAW", `${photo.make} ${photo.width}×${photo.height}`, (v) => /^Canon \d{4}×\d{4}$/.test(v) && photo.width > 5000);
  check("preview is at most 2560 px", Math.max(photo.previewWidth, photo.previewHeight), (size) => size > 1000 && size <= 2560);
  check("linear preview arrives as raw u16 RGB bytes", direct.pixelBytes, photo.previewWidth * photo.previewHeight * 6);
  check("rendered frame arrives as raw RGBA8 bytes", direct.frameBytes, photo.previewWidth * photo.previewHeight * 4);
  check("other commands are not allowed", direct.notAllowed, (e) => /not allowed/i.test(e));
  check("open_photo takes bytes, not paths", direct.badRequest, (e) => /expects the photo's bytes/.test(e));

  // The interface: import the RAW and open it in Develop, which decodes it through the engine.
  await run("document.querySelector('[data-testid=start-import]').click()");
  await waitFor("the RAW import", "return /1 imported/.test(document.querySelector('[data-testid=import-report]')?.textContent ?? '')", 120_000);
  await closeImportReport();
  await run("document.querySelector('[data-testid=photo-tile][title$=\".cr2\"]').dispatchEvent(new MouseEvent('dblclick', { bubbles: true })); return true");
  await waitFor("Develop to decode the RAW in Rust", "return performance.getEntriesByName('nativeEngine.decode').length > 0 && !!document.querySelector('[data-testid=develop-canvas]')", 120_000);
  const decode = await run("return performance.getEntriesByName('nativeEngine.decode')[0].duration");
  console.log(`     Develop: RAW decoded by the Rust engine in ${decode.toFixed(0)} ms (open + transfer)`);
  check("Develop decodes the RAW in Rust", decode > 0, true);
  check("no Content Security Policy violations", await run("return window.cspViolations"), (v) => Array.isArray(v) && v.length === 0);
}

try {
  if (!existsSync(RAW)) throw new Error(`${RAW} not found: run \`npm run fixtures\` first`);
  if (!existsSync(binary)) throw new Error(`${binary} not found: build the app first (see the top of this file)`);
  await main();
} catch (error) {
  console.error(error);
  failures.push(String(error));
} finally {
  if (session) await webdriver("DELETE", `/session/${session}`).catch(() => {});
  driver.kill();
  rmSync(dataHome, { recursive: true, force: true });
}
console.log(failures.length ? `${failures.length} check(s) failed` : "all checks passed");
process.exit(failures.length ? 1 : 0);
