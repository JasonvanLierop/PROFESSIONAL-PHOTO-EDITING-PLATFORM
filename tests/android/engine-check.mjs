// Runtime check of the Android app on an emulator or phone (CI: app-android, job `emulator`).
//
//   node tests/android/engine-check.mjs <debug.apk>   # adb on PATH, one device attached
//
// Installs the debug APK, starts it and connects to its web view over the Chrome DevTools
// Protocol (debug builds allow web view debugging, as chrome://inspect does). Then it calls the
// Rust engine the way src/lib/nativeEngine.ts does on Android, where requests carry no body: a
// RAW file (tests/fixtures/raw, from `npm run fixtures`) goes in base64 chunks (`upload_chunk`),
// `open_photo` decodes it, and the preview pixels, rendered frames and an exported JPEG come back
// as raw bytes. LibRaw WebAssembly, the decoder the page used on Android before, is timed in the
// same web view for comparison. Prints the measurements; fails when a check fails.
import { execFileSync } from "node:child_process";
import { existsSync, readFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const root = fileURLToPath(new URL("../..", import.meta.url));
const RAW = path.join(root, "tests/fixtures/raw/canon-5d-mark-ii.cr2");
// The debug build's application id (tauri.conf.json: debugApplicationIdSuffix) and its activity.
const APP = "com.photoeditingplatform.editor.debug";
const ACTIVITY = "com.photoeditingplatform.editor.MainActivity";
const DEVTOOLS_PORT = 9222;
const failures = [];

const adb = (...args) => execFileSync("adb", args, { encoding: "utf8" }).trim();

/** Calls `probe` until it returns something truthy; fails after `timeoutMs`. */
async function poll(description, probe, timeoutMs = 120_000) {
  const end = Date.now() + timeoutMs;
  for (;;) {
    const value = await Promise.resolve().then(probe).catch(() => null);
    if (value) return value;
    if (Date.now() > end) throw new Error(`timed out waiting for ${description}`);
    await new Promise((resolve) => setTimeout(resolve, 500));
  }
}

function check(name, actual, expected) {
  const ok = typeof expected === "function" ? expected(actual) : actual === expected;
  console.log(`${ok ? "ok  " : "FAIL"} ${name}: ${JSON.stringify(actual)}`);
  if (!ok) failures.push(name);
}

/** A Chrome DevTools Protocol session with the page at `url`; `evaluate` runs an async function body there. */
export async function devtools(url) {
  const socket = new WebSocket(url);
  await new Promise((resolve, reject) => {
    socket.onopen = resolve;
    socket.onerror = () => reject(new Error(`cannot connect to ${url}`));
  });
  const pending = new Map();
  socket.onmessage = (event) => {
    const message = JSON.parse(event.data);
    pending.get(message.id)?.(message);
    pending.delete(message.id);
  };
  let lastId = 0;
  const evaluate = (body) =>
    new Promise((resolve, reject) => {
      const id = ++lastId;
      pending.set(id, ({ error, result }) => {
        if (error) reject(new Error(error.message));
        else if (result.exceptionDetails) reject(new Error(result.exceptionDetails.exception?.description ?? result.exceptionDetails.text));
        else resolve(result.result.value);
      });
      const expression = `(async () => { ${body} })()`;
      socket.send(JSON.stringify({ id, method: "Runtime.evaluate", params: { expression, awaitPromise: true, returnByValue: true } }));
    });
  return { evaluate, close: () => socket.close() };
}

/** Starts the app and opens a DevTools session with its page. */
async function startApp(apk) {
  adb("install", "-r", apk);
  adb("shell", "am", "start", "-W", "-n", `${APP}/${ACTIVITY}`);
  const pid = await poll("the app's process", () => adb("shell", "pidof", APP));
  // Every debuggable web view listens on an abstract socket named after its process; the forward
  // connects on demand, so the page list below answers once the web view is up.
  adb("forward", `tcp:${DEVTOOLS_PORT}`, `localabstract:webview_devtools_remote_${pid}`);
  const page = await poll("the app's page", async () => {
    const targets = await (await fetch(`http://127.0.0.1:${DEVTOOLS_PORT}/json/list`)).json();
    return targets.find((t) => t.type === "page" && /^https?:\/\/tauri\.localhost/.test(t.url));
  });
  console.log(`     page ${page.url}`);
  return devtools(page.webSocketDebuggerUrl);
}

/** Copies the RAW into the page as `window.photo` (a Uint8Array, as a picked file would give). */
export async function sendRaw(page, bytes) {
  await page.evaluate(`window.photo = new Uint8Array(${bytes.length}); window.photoFilled = 0;`);
  const piece = 1 << 20;
  for (let offset = 0; offset < bytes.length; offset += piece) {
    const text = bytes.subarray(offset, offset + piece).toString("base64");
    await page.evaluate(`
      const binary = atob(${JSON.stringify(text)});
      for (let i = 0; i < binary.length; i++) photo[photoFilled + i] = binary.charCodeAt(i);
      photoFilled += binary.length;`);
  }
  return page.evaluate("return photoFilled");
}

/** The engine, called as src/lib/nativeEngine.ts calls it on Android; returns what came back. */
export const engineCalls = `
  const invoke = window.__TAURI_INTERNALS__.invoke;
  const ms = (since) => performance.now() - since;
  // nativeEngine.ts: Uint8Array.toBase64 (Chrome 140 and later), else the data URL encoder.
  const encoder = typeof Uint8Array.prototype.toBase64 === 'function' ? 'toBase64' : 'FileReader';
  const toBase64 = (bytes) => bytes.toBase64 ? bytes.toBase64() : new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve(reader.result.slice(reader.result.indexOf(',') + 1));
    reader.onerror = () => reject(reader.error);
    reader.readAsDataURL(new Blob([bytes]));
  });
  const upload = async (bytes) => {
    let previous = Promise.resolve();
    for (let offset = 0; offset === 0 || offset < bytes.length; offset += 4 << 20) {
      const [data] = await Promise.all([toBase64(bytes.subarray(offset, offset + (4 << 20))), previous]);
      previous = invoke('upload_chunk', { offset, total: bytes.length, data });
    }
    await previous;
  };
  const raw = { 'x-photo-kind': 'raw' };

  let t = performance.now();
  await upload(photo);
  const uploadMs = ms(t);
  t = performance.now();
  const opened = await invoke('open_photo', {}, { headers: { ...raw, 'x-max-size': '2560', 'x-keep-for-preview': '1' } });
  const openMs = ms(t);
  t = performance.now();
  const pixels = await invoke('preview_pixels');
  const pixelsMs = ms(t);
  const frames = [];
  let frame;
  for (let i = 0; i < 5; i++) {
    t = performance.now();
    frame = await invoke('render_preview', { photo: opened.id, settings: { light: { exposure: i / 4 } }, downscale: 2 });
    frames.push(ms(t));
  }
  const frameSize = frame instanceof ArrayBuffer ? [new DataView(frame).getUint32(0, true), new DataView(frame).getUint32(4, true)] : null;
  const info = await invoke('engine_info');

  const unsupported = await invoke('prepare_export', { develop: {}, export: {}, metadata: {} });
  t = performance.now();
  await upload(photo);
  const jpeg = new Uint8Array(await invoke('export_photo', {}, { headers: raw }));
  const exportMs = ms(t);

  // The decoder the page used on Android before (LibRaw WebAssembly, settings of rawDecoder.ts).
  const { default: LibRaw } = await import('/vendor/libraw/index.js');
  const wasm = new LibRaw();
  t = performance.now();
  await wasm.open(photo.slice(), { halfSize: true, useCameraWb: true, outputColor: 8, outputBps: 16, gamm: [1, 1], noAutoBright: true, highlight: 2, userQual: 3 });
  await wasm.imageData();
  const wasmMs = ms(t);
  wasm.dispose();

  return {
    userAgent: navigator.userAgent, encoder, uploadMs, openMs, opened, pixelsMs, info, frames, frameSize, unsupported, exportMs, wasmMs,
    pixels: pixels instanceof ArrayBuffer ? pixels.byteLength : typeof pixels,
    frameBytes: frame instanceof ArrayBuffer ? frame.byteLength : typeof frame,
    jpeg: { magic: [...jpeg.slice(0, 3)].map((b) => b.toString(16)).join(''), bytes: jpeg.length },
  };`;

async function main(apk) {
  const page = await startApp(apk);
  try {
    await poll("the library", () => page.evaluate("return !!window.__TAURI_INTERNALS__ && !!document.querySelector('[data-testid=library-view]')"));
    const bytes = readFileSync(RAW);
    check("the RAW reached the page", await sendRaw(page, bytes), bytes.length);

    const r = await page.evaluate(engineCalls);
    const mb = (n) => (n / 1e6).toFixed(1);
    console.log(`     ${r.userAgent}`);
    console.log(`     engine: ${r.info.renderer}${r.info.gpuProblem ? ` (GPU: ${r.info.gpuProblem})` : ""}, LibRaw ${r.info.librawVersion}`);
    console.log(`     RAW (${mb(bytes.length)} MB) uploaded in base64 chunks (${r.encoder}) in ${r.uploadMs.toFixed(0)} ms, opened in ${r.openMs.toFixed(0)} ms (decode ${r.opened.decodeMs.toFixed(0)} ms)`);
    console.log(`     linear preview ${mb(r.pixels)} MB back in ${r.pixelsMs.toFixed(0)} ms; frames of ${r.frameSize?.join(" × ")}: ${r.frames.map((f) => f.toFixed(0)).join(", ")} ms`);
    console.log(`     Rust engine: upload + open + pixels ${(r.uploadMs + r.openMs + r.pixelsMs).toFixed(0)} ms; LibRaw WebAssembly decode ${r.wasmMs.toFixed(0)} ms`);
    console.log(`     full-size JPEG export (upload, decode, render, encode) ${r.exportMs.toFixed(0)} ms, ${mb(r.jpeg.bytes)} MB`);

    const { opened } = r;
    check("the engine decodes the RAW (LibRaw 0.23)", `${opened.make} ${opened.width}×${opened.height} ${r.info.librawVersion}`, (v) => /^Canon \d{4}×\d{4} 0\.23/.test(v));
    check("the linear preview arrives as raw bytes", r.pixels, opened.previewWidth * opened.previewHeight * 6);
    check("frames arrive as raw bytes", `${r.frameSize?.join("×")} ${r.frameBytes}`, (v) => {
      const [w, h] = [Math.ceil(opened.previewWidth / 2), Math.ceil(opened.previewHeight / 2)];
      return v === `${w}×${h} ${12 + w * h * 4}`;
    });
    check("prepare_export accepts the default settings", r.unsupported, (u) => Array.isArray(u) && u.length === 0);
    check("the export is a JPEG", r.jpeg.magic, "ffd8ff");
  } finally {
    page.close();
  }
}

// Run as a script; the functions above are exported to check this file against a desktop browser.
if (import.meta.url === pathToFileURL(process.argv[1]).href) {
  try {
    const apk = process.argv[2];
    if (!apk || !existsSync(apk)) throw new Error("usage: node tests/android/engine-check.mjs <debug.apk>");
    if (!existsSync(RAW)) throw new Error(`${RAW} not found: run \`npm run fixtures\` first`);
    await main(apk);
  } catch (error) {
    console.error(error);
    failures.push(String(error));
  }
  console.log(failures.length ? `${failures.length} check(s) failed` : "all checks passed");
  process.exit(failures.length ? 1 : 0);
}
