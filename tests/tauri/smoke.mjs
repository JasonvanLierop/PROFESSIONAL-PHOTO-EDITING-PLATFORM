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
// the engine's commands are allowed, opening the RAW in Develop decodes it in Rust, Develop's
// preview is rendered in Rust while a slider moves (and in the browser for a setting Rust cannot
// do yet), and the Export dialog exports it in Rust (checked byte by byte, timed against the
// browser export, which it must match). Uses the WebDriver protocol over fetch, so it needs no test
// framework. Writes a screenshot to test-results/tauri-smoke.png.
//
// Android's way of sending photos (base64 chunks, as its web view sends no request bodies): the
// commands are always checked directly; with an app built with NEXT_PUBLIC_NATIVE_UPLOAD=chunks,
// and the same variable set for this test, the interface sends every photo that way too:
//
//   NEXT_PUBLIC_NATIVE_UPLOAD=chunks npm run tauri:build -- --no-bundle
//   NEXT_PUBLIC_NATIVE_UPLOAD=chunks npm run test:tauri
import { spawn } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const root = fileURLToPath(new URL("../..", import.meta.url));
const RAW = path.join(root, "tests/fixtures/raw/canon-5d-mark-ii.cr2");
const binary = path.join(root, "src-tauri/target/release", process.platform === "win32" ? "photo-editor.exe" : "photo-editor");
const DRIVER = "http://127.0.0.1:4444";
/** The interface uploads photos in chunks, as on Android (see the top of this file). */
const CHUNKED = process.env.NEXT_PUBLIC_NATIVE_UPLOAD === "chunks";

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
    const photo = await invoke('open_photo', bytes, { headers: { 'x-photo-kind': 'raw', 'x-max-size': '2560', 'x-keep-for-preview': '1' } });
    const openMs = performance.now() - t;
    t = performance.now();
    const pixels = await invoke('preview_pixels');
    const pixelsMs = performance.now() - t;
    const settings = { light: { exposure: 0 } };
    const renderMs = [];
    let frame;
    for (let i = 0; i < 6; i++) {
      settings.light.exposure = i / 5;
      t = performance.now();
      frame = await invoke('render_preview', { photo: photo.id, settings, downscale: 1 });
      renderMs.push(performance.now() - t);
    }
    const info = await invoke('engine_info');
    const half = await invoke('render_preview', { photo: photo.id, settings, downscale: 2 });
    const header = (buffer) => [new DataView(buffer).getUint32(0, true), new DataView(buffer).getUint32(4, true)];
    const unsupported = await invoke('render_preview', { photo: photo.id, settings: { background: { mode: 'blur' } }, downscale: 1 });
    const notAllowed = await invoke('plugin:window|close').then(() => 'allowed', (e) => String(e));
    // The same RAW as Android sends it (src/lib/nativeEngine.ts): base64 chunks of 4 MiB, then
    // open_photo without a body; timed against the raw body, alternately, both decoders warm.
    const headers = { 'x-photo-kind': 'raw', 'x-max-size': '2560' };
    const viaBody = async () => {
      const start = performance.now();
      await invoke('open_photo', bytes, { headers });
      return { openMs: performance.now() - start };
    };
    const viaChunks = async () => {
      const chunk = 4 << 20;
      let encodeMs = 0;
      const start = performance.now();
      for (let offset = 0; offset < bytes.length; offset += chunk) {
        const encoding = performance.now();
        const data = bytes.subarray(offset, offset + chunk).toBase64();
        encodeMs += performance.now() - encoding;
        await invoke('upload_chunk', { offset, total: bytes.length, data });
      }
      const uploadMs = performance.now() - start;
      const opened = await invoke('open_photo', {}, { headers });
      return { encodeMs, uploadMs, openMs: performance.now() - start - uploadMs, size: opened.previewWidth + '×' + opened.previewHeight };
    };
    const rounds = [];
    for (let i = 0; i < 3; i++) rounds.push({ body: await viaBody(), chunks: await viaChunks() });
    const failure = (promise) => promise.then(() => 'accepted', (e) => String(e));
    const noBody = { headers: { 'x-photo-kind': 'raw' } };
    await invoke('upload_chunk', { offset: 0, total: 6, data: 'AAAA' });
    const outOfOrder = await failure(invoke('upload_chunk', { offset: 4, total: 6, data: 'AAAA' }));
    await invoke('upload_chunk', { offset: 0, total: 6, data: 'AAAA' });
    const incomplete = await failure(invoke('open_photo', {}, noBody));
    const badRequest = await failure(invoke('open_photo', { path: '/etc/passwd' }, noBody));
    // For comparison: the browser build's decoder (LibRaw WebAssembly, settings of rawDecoder.ts).
    const { default: LibRaw } = await import('/vendor/libraw/index.js');
    const raw = new LibRaw();
    t = performance.now();
    await raw.open(bytes.slice(), { halfSize: true, useCameraWb: true, outputColor: 8, outputBps: 16, gamm: [1, 1], noAutoBright: true, highlight: 2, userQual: 3 });
    await raw.imageData();
    const wasmMs = performance.now() - t;
    raw.dispose();
    const upload = { rounds, outOfOrder, incomplete };
    return { photo, openMs, pixelsMs, wasmMs, pixelBytes: pixels.byteLength, frameBytes: frame.byteLength, frameSize: header(frame), halfSize: header(half), unsupported, renderMs, info, notAllowed, badRequest, upload };`);
  if (typeof direct === "string") throw new Error(direct);
  const { photo, info } = direct;
  console.log(`     engine: ${info.renderer}${info.gpuProblem ? ` (GPU: ${info.gpuProblem})` : ""}, LibRaw ${info.librawVersion}`);
  console.log(`     RAW open ${direct.openMs.toFixed(0)} ms (decode ${photo.decodeMs.toFixed(0)} ms), linear preview ${(direct.pixelBytes / 1e6).toFixed(1)} MB in ${direct.pixelsMs.toFixed(0)} ms; LibRaw WebAssembly decode ${direct.wasmMs.toFixed(0)} ms`);
  console.log(`     render + transfer per frame (${photo.previewWidth} × ${photo.previewHeight}): ${direct.renderMs.map((ms) => ms.toFixed(0)).join(", ")} ms`);
  check("Rust engine decodes the RAW", `${photo.make} ${photo.width}×${photo.height}`, (v) => /^Canon \d{4}×\d{4}$/.test(v) && photo.width > 5000);
  check("preview is at most 2560 px", Math.max(photo.previewWidth, photo.previewHeight), (size) => size > 1000 && size <= 2560);
  check("linear preview arrives as raw u16 RGB bytes", direct.pixelBytes, photo.previewWidth * photo.previewHeight * 6);
  check("rendered frame arrives as raw RGBA8 bytes after its size", `${direct.frameSize.join("×")} ${direct.frameBytes}`, `${photo.previewWidth}×${photo.previewHeight} ${12 + photo.previewWidth * photo.previewHeight * 4}`);
  check("render_preview renders downscaled frames", direct.halfSize.join("×"), `${Math.ceil(photo.previewWidth / 2)}×${Math.ceil(photo.previewHeight / 2)}`);
  check("render_preview names the settings Rust cannot do yet", direct.unsupported, (u) => Array.isArray(u) && u.join() === "background.mode");
  check("other commands are not allowed", direct.notAllowed, (e) => /not allowed/i.test(e));
  check("open_photo takes bytes, not paths", direct.badRequest, (e) => /expects the photo's bytes/.test(e));
  const { upload } = direct;
  const each = (pick) => upload.rounds.map((r) => pick(r).toFixed(0)).join(", ");
  console.log(`     the same RAW again, open as the raw body: ${each((r) => r.body.openMs)} ms; in base64 chunks (Android's way): upload ${each((r) => r.chunks.uploadMs)} ms (encoding ${each((r) => r.chunks.encodeMs)} ms) + open ${each((r) => r.chunks.openMs)} ms`);
  check("open_photo opens a photo uploaded in chunks", upload.rounds[0].chunks.size, `${photo.previewWidth}×${photo.previewHeight}`);
  check("upload_chunk refuses a chunk out of order", upload.outOfOrder, (e) => /does not continue the upload \(at byte 3\)/.test(e));
  check("open_photo refuses an incomplete upload", upload.incomplete, (e) => /incomplete: 3 of 6 bytes/.test(e));

  // The interface: import the RAW and open it in Develop, which decodes it through the engine.
  await run("document.querySelector('[data-testid=start-import]').click()");
  await waitFor("the RAW import", "return /1 imported/.test(document.querySelector('[data-testid=import-report]')?.textContent ?? '')", 120_000);
  await closeImportReport();
  await run("document.querySelector('[data-testid=photo-tile][title$=\".cr2\"]').dispatchEvent(new MouseEvent('dblclick', { bubbles: true })); return true");
  await waitFor("Develop to decode the RAW in Rust", "return performance.getEntriesByName('nativeEngine.decode').length > 0 && !!document.querySelector('[data-testid=develop-canvas]')", 120_000);
  const { decode, uploads } = await run("return { decode: performance.getEntriesByName('nativeEngine.decode')[0].duration, uploads: performance.getEntriesByName('nativeEngine.upload').map((e) => e.duration) }");
  console.log(`     Develop: RAW decoded by the Rust engine in ${decode.toFixed(0)} ms (open + transfer${CHUNKED ? `, of which ${uploads[0]?.toFixed(0)} ms the upload in chunks` : ""})`);
  check("Develop decodes the RAW in Rust", decode > 0, true);
  check(CHUNKED ? "Develop uploads the RAW in chunks (Android's way)" : "Develop sends the RAW as the raw body", uploads.length, CHUNKED ? 1 : 0);
  await checkNativePreview();

  await checkNativeExport();
  await run("document.querySelector('[data-testid=open-about]').click(); return true");
  check("third-party notices credit the IJG", await run("return document.querySelector('[data-testid=third-party-notices]')?.textContent ?? ''"), (t) =>
    t.includes("This software is based in part on the work of the Independent JPEG Group."),
  );
  await closeDialog();
  check("no Content Security Policy violations", await run("return window.cspViolations"), (v) => Array.isArray(v) && v.length === 0);
}

/**
 * Develop's preview in Rust: a drag of the Exposure slider is rendered by the engine (the frame on
 * screen changes, the WebGL canvas draws nothing), a heal spot is rendered by Rust too, and the
 * Rust switch in the status bar hands the preview to WebGL and back.
 */
async function checkNativePreview() {
  const engine = "return document.querySelector('[data-testid=viewport]').dataset.previewEngine";
  await waitFor("the first frame from Rust", `${engine} === 'native'`);
  const drag = await run(`
    const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
    const canvas = document.querySelector('[data-testid=native-canvas]');
    const pixels = () => canvas.getContext('2d').getImageData(0, 0, canvas.width, canvas.height).data;
    const before = pixels();
    const gl = document.querySelector('[data-testid=develop-canvas]').getContext('webgl2');
    let webglDraws = 0;
    const draw = gl.drawArrays.bind(gl);
    gl.drawArrays = (...args) => { webglDraws++; return draw(...args); };
    const slider = [...document.querySelectorAll('input[type=range]')].find((i) => i.labels[0]?.textContent.trim() === 'Exposure');
    if (!slider) throw new Error('no Exposure slider');
    const setValue = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set;
    const renders = () => performance.getEntriesByName('nativeEngine.render').length;
    const start = renders();
    for (let i = 1; i <= 30; i++) {
      setValue.call(slider, String(i / 20));
      slider.dispatchEvent(new Event('input', { bubbles: true }));
      await sleep(16);
    }
    while (renders() === start || document.querySelector('[data-testid=viewport]').dataset.previewEngine !== 'native') await sleep(20);
    await sleep(1500); // the last frame
    const after = pixels();
    let changed = 0;
    for (let i = 0; i < after.length; i += 4) if (after[i] !== before[i]) changed++;
    delete gl.drawArrays;
    const total = performance.getEntriesByName('nativeEngine.render').slice(start).map((e) => e.duration);
    const inEngine = performance.getEntriesByName('nativeEngine.render.engine').slice(-total.length).map((e) => e.duration);
    const median = (xs) => [...xs].sort((a, b) => a - b)[Math.floor(xs.length / 2)];
    return { frames: total.length, changed: changed / (after.length / 4), webglDraws, size: canvas.width + '×' + canvas.height, total: median(total), inEngine: median(inEngine) };`);
  if (typeof drag === "string") throw new Error(drag);
  console.log(`     Develop preview in Rust: 30 slider ticks → ${drag.frames} frames of ${drag.size}, median ${drag.total.toFixed(0)} ms each (${drag.inEngine.toFixed(0)} ms rendering, the rest transfer)`);
  check("a slider drag is rendered by Rust", drag.frames, (n) => n > 0 && n <= 30);
  check("the frame on screen changed", drag.changed, (f) => f > 0.5);
  check("WebGL draws nothing while Rust renders", drag.webglDraws, 0);

  // A heal spot is rendered by Rust as well (pe-develop's retouch, T26).
  await run(`
    if (!document.querySelector('[data-testid=spot-tool]')) document.querySelector('[data-testid=healing-section] button[aria-expanded]').click();
    return true;`);
  await waitFor("the Healing section", "return !!document.querySelector('[data-testid=spot-tool]')");
  await run("document.querySelector('[data-testid=spot-tool]').click(); return true");
  await waitFor("the spot tool", "return !!document.querySelector('[data-testid=retouch-overlay]')");
  const rendersBefore = await run("return performance.getEntriesByName('nativeEngine.render').length");
  await run(`
    const overlay = document.querySelector('[data-testid=retouch-overlay]');
    const r = overlay.getBoundingClientRect();
    overlay.dispatchEvent(new PointerEvent('pointerdown', { bubbles: true, button: 0, pointerId: 1, clientX: r.left + r.width / 2, clientY: r.top + r.height / 2 }));
    return true;`);
  await waitFor("Rust to render the heal spot", `return performance.getEntriesByName('nativeEngine.render').length > ${rendersBefore}`);
  await new Promise((resolve) => setTimeout(resolve, 1500)); // a fallback would switch the engine meanwhile
  check("a heal spot is rendered by Rust", await run(engine), "native");
  await run("document.querySelector('[data-testid=clear-spots]').click(); document.querySelector('[data-testid=spot-tool]').click(); return true");

  // The Rust switch hands the preview to WebGL, and back.
  await run("document.querySelector('[data-testid=native-preview-toggle]').click(); return true");
  await waitFor("WebGL to render with the Rust switch off", `${engine} === 'browser'`);
  check("with the Rust switch off WebGL renders", await run("return !document.querySelector('[data-testid=develop-canvas]').classList.contains('invisible')"), true);
  await run("document.querySelector('[data-testid=native-preview-toggle]').click(); return true");
  await waitFor("Rust to render again with the switch on", `${engine} === 'native'`);
}

/** Closes the open dialog with its Done button. */
const closeDialog = () => run("[...document.querySelectorAll('[role=dialog] button')].find((b) => b.textContent.trim() === 'Done').click(); return true");

/**
 * Exports the RAW open in Develop through the Export dialog (full-size JPEG, the default), once
 * through the Rust engine and once through the browser export (forced by making the engine refuse
 * the settings), and returns both files as the page would download them.
 */
async function checkNativeExport() {
  // The guards of the export commands, called directly. Auto corrections and creative looks are
  // rendered in Rust; a watermark is not yet.
  const guards = await run(`
    const invoke = window.__TAURI_INTERNALS__.invoke;
    const develop = { whiteBalance: { mode: 'auto' }, optics: { chromaticAberration: 100 }, creative: { glow: { amount: 40 } } };
    const unsupported = await invoke('prepare_export', { develop, export: { watermark: { enabled: true } }, metadata: {} });
    const unprepared = await invoke('export_photo', new Uint8Array(4), { headers: { 'x-photo-kind': 'raw' } }).then(() => 'exported', (e) => String(e));
    return { unsupported, unprepared };`);
  check("prepare_export names only what Rust cannot do", guards.unsupported, (u) => Array.isArray(u) && u.join() === "export.watermark");
  check("export_photo needs prepare_export first", guards.unprepared, (e) => /prepare_export first/.test(e));

  // Downloads are captured instead of saved: downloadBlob (src/lib/download.ts) clicks a link.
  await run(`
    window.downloads = [];
    HTMLAnchorElement.prototype.click = function () {
      const name = this.download;
      downloads.push(fetch(this.href).then((r) => r.arrayBuffer()).then((buffer) => ({ name, bytes: new Uint8Array(buffer) })));
    };
    return true;`);

  const native = await exportThroughDialog(1);
  const { info, nativeMs, decodes, uploads } = await run(`
    const bytes = (await downloads[0]).bytes;
    ${jpegInfo}
    return { info: jpegInfo(bytes), nativeMs: performance.getEntriesByName('nativeEngine.export').at(-1)?.duration, decodes: performance.getEntriesByName('nativeEngine.decode').length, uploads: performance.getEntriesByName('nativeEngine.upload').length };`);
  console.log(`     export (full-size JPEG) through the Rust engine: ${native.toFixed(0)} ms in the dialog, ${nativeMs?.toFixed(0)} ms for the engine call`);
  check("the Export dialog exports the RAW in Rust", nativeMs > 0, true);
  check("no pixels crossed the IPC for it", decodes, 1);
  if (CHUNKED) check("the export uploads the RAW in chunks too", uploads, 2);
  check("exported file is a full-size JPEG", `${info.magic} ${info.width}×${info.height}`, (v) => v === "ffd8ff 5634×3752");
  check("JPEG has an ICC profile and the camera in EXIF", `${info.icc} ${info.camera}`, "true true");
  check("JPEG size is plausible", info.size, (n) => n > 1e6 && n < 3e7);

  // The same export through the browser's renderer and encoder (the old path), for comparison:
  // Tauri's IPC fetches each command, so the test answers prepare_export itself with a refusal.
  await run(`
    const fetch = window.fetch;
    window.fetch = (url, init) =>
      String(url).endsWith('/prepare_export')
        ? Promise.resolve(new Response('["smoke test: browser export"]', { headers: { 'Tauri-Response': 'ok', 'content-type': 'application/json' } }))
        : fetch(url, init);
    return true;`);
  const browser = await exportThroughDialog(2);
  console.log(`     the same export in the browser (Rust decode + 127 MB transfer, WebGL, canvas encoder): ${browser.toFixed(0)} ms`);
  const compared = await run(`
    const [a, b] = await Promise.all(downloads);
    // Compared at a quarter of the size: different JPEG encoders, the same picture.
    const pixels = async (file) => {
      const bitmap = await createImageBitmap(new Blob([file.bytes], { type: 'image/jpeg' }));
      const canvas = new OffscreenCanvas(Math.round(bitmap.width / 4), Math.round(bitmap.height / 4));
      const ctx = canvas.getContext('2d');
      ctx.drawImage(bitmap, 0, 0, canvas.width, canvas.height);
      return { size: bitmap.width + '×' + bitmap.height, data: ctx.getImageData(0, 0, canvas.width, canvas.height).data };
    };
    const [pa, pb] = await Promise.all([pixels(a), pixels(b)]);
    let sum = 0, max = 0, n = 0;
    for (let i = 0; i < pa.data.length; i++) {
      if (i % 4 === 3) continue;
      const d = Math.abs(pa.data[i] - pb.data[i]);
      sum += d; max = Math.max(max, d); n++;
    }
    return { names: [a.name, b.name], sizes: [pa.size, pb.size], bytes: [a.bytes.length, b.bytes.length], mean: sum / n, max, decodes: performance.getEntriesByName('nativeEngine.decode').length };`);
  console.log(`     Rust vs browser export: ${compared.sizes.join(" vs ")}, ${compared.bytes.map((b) => (b / 1e6).toFixed(1)).join(" vs ")} MB, mean difference ${compared.mean.toFixed(2)}, max ${compared.max} (8-bit, at 1/4 size)`);
  check("browser export used the old path", compared.decodes, 2);
  check("Rust and browser exports have the same name and size", `${compared.names.join()} ${compared.sizes.join()}`, (v) => v === "canon-5d-mark-ii.jpg,canon-5d-mark-ii.jpg 5634×3752,5634×3752");
  check("Rust and browser exports look the same", compared.mean, (m) => m < 2);
}

/** Starts an export of the photo open in Develop with the dialog's settings; returns its duration. */
async function exportThroughDialog(jobs) {
  await run("document.querySelector('[data-testid=open-export]').click(); return true");
  await waitFor("the Export dialog", "return !!document.querySelector('[data-testid=start-export]')");
  const start = Date.now();
  await run("document.querySelector('[data-testid=start-export]').click(); return true");
  const state = `const failed = document.querySelector('[data-testid=export-job][data-status=failed]');
    if (failed) return 'failed: ' + failed.textContent;
    return document.querySelectorAll('[data-testid=export-job][data-status=done]').length === ${jobs} && downloads.length === ${jobs} ? 'done' : ''`;
  for (let result = ""; result !== "done"; result = await run(state)) {
    if (result) throw new Error(`export ${jobs}: ${result}`);
    if (Date.now() - start > 300_000) throw new Error(`timed out waiting for export ${jobs}`);
    await new Promise((resolve) => setTimeout(resolve, 250));
  }
  return Date.now() - start;
}

/** Page-side helper: magic, size, ICC profile and EXIF camera of a JPEG file. */
const jpegInfo = `function jpegInfo(bytes) {
  const info = { magic: [...bytes.slice(0, 3)].map((b) => b.toString(16)).join(''), size: bytes.length, width: 0, height: 0, icc: false, camera: false };
  const text = (start, length) => String.fromCharCode(...bytes.slice(start, start + length));
  for (let i = 2; i + 4 < bytes.length && bytes[i] === 0xff; ) {
    const marker = bytes[i + 1], length = (bytes[i + 2] << 8) | bytes[i + 3];
    if (marker === 0xe2 && text(i + 4, 12) === 'ICC_PROFILE\0') info.icc = true;
    if (marker === 0xe1 && text(i + 4, 6) === 'Exif\0\0') info.camera = text(i + 10, length - 8).includes('Canon');
    if (marker >= 0xc0 && marker <= 0xc2) {
      info.height = (bytes[i + 5] << 8) | bytes[i + 6];
      info.width = (bytes[i + 7] << 8) | bytes[i + 8];
      break;
    }
    i += 2 + length;
  }
  return info;
}`;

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
