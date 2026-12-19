# Improvement report: faster, lighter, cleaner

Date: 2026-12-18. Based on branch `memory-fixes` (7cdecec) and `claude/rust-poc` (4b64298).
The research was read-only. Claims I checked in the code myself are marked ✔. Claims from the research
that I did not re-check are left unmarked. Anything nobody checked is marked `[unverified]`.

Already done on `memory-fixes` (not repeated below):
- #1 full resolution loads only when you zoom in;
- #2 the GL render-target pool is trimmed;
- #3 RAW data is converted and resized in one pass;
- #4 the CPU stages reuse one buffer;
- #5 the AI worker stops when idle.

---

## TL;DR: the 10 things with the best return

| # | What | Gain | Effort |
|---|---|---|---|
| 1 | Measure first: profile Develop on a real GPU (the tests run on software WebGL) | Decide on data | S |
| 2 | Histogram and eyedropper: stop reading back the full 2560 px frame on every edit | Smoother sliders | S |
| 3 | Source texture fp16 instead of fp32, drop `preserveDrawingBuffer` ✔ | RAM −50% on the biggest consumer | S/M |
| 4 | Slider tick: stop cloning all settings and re-rendering the whole UI ✔ | Smoother sliders | M |
| 5 | Render at screen size (and lower) while dragging, full size at rest | 2–6× less GPU work per frame | S/M |
| 6 | Export: convert in place and resample in strips (peak 3–4 GB at 45 MP) | Export no longer crashes | S |
| 7 | Catalog: stop loading every blob and all history at startup ✔ | Faster start, less RAM | M |
| 8 | Make the vendor copy fail-safe and the libraw error clear ✔ (this was the import bug) | No more "Importing a module script failed" | S |
| 9 | CI for the web app (check, browser parity, e2e) ✔ there is no `.github/` on this branch | Fewer regressions | S |
| 10 | Strategic: one engine of record (Rust→wasm, or TS) instead of 3–4 hand-synced copies | Much less work, faster CPU path | L |

---

## 1. Faster

### Quick wins
- **Histogram readback.**
  - Today: `Viewport.tsx` `readCleanPixels` → `glRenderer.readOutput8` does a synchronous `readPixels` of the whole preview (≈17 MB), then `computeHistogram` runs on the main thread (`histogram.ts`). With a mask overlay visible this renders twice.
  - Fix: render a 512 px pass and read that back, or compute the histogram on the GPU.
  - Same problem: the eyedropper (`samplePixel`) reads the full frame for one pixel. Read a 1×1 region instead.
- **Dehaze** (`cpuRenderer.ts` `estimateAtmosphere`): allocates objects per pixel and fully sorts ~175k pixels on every render. Cache it per source and use a histogram or partial selection instead.
- **`SuggestionsPanel`**: `suggestEdits` is recomputed on every settings change. Make it depend on the image analysis only.
- **Small fixes:**
  - `SettingSlider` calls `defaultSettingsFor` on every render;
  - `setUniform` does `Array.from`;
  - before/after uses `JSON.stringify` as its cache key.

### UI responsiveness
- **Slider tick** ✔. `developStore.change` calls `cloneSettings` (structuredClone) on the whole settings object, brush strokes included (`developStore.ts:237`). There are 0 `memo(` uses in `src/components` ✔, and several panels subscribe to all of `s.settings`.
  - Fix: copy only the path that changed (structural sharing), use narrow selectors, and add `React.memo` on sections and sliders.
- **Progressive rendering.** While dragging, render at screen size × DPR (or ½–¼); at rest, render the full 2560 preview. The rest/settle logic already exists in `DetailView` (150 ms).

### Pipeline
- **Stage caching.** `glRenderer.render` re-runs everything (geometry, NR, detail, …) for any slider change.
  - Fix: cache the render target after the expensive early stages, keyed by their settings, and run only the stages after it.
  - This is how darktable's pixelpipe works (https://docs.darktable.org/usermanual/stable/en/darkroom/pixelpipe/the-pixelpipe-and-module-order/).
  - Costs some extra GPU memory, so cache only the expensive stages.
- **Mip pyramid** (½, ¼, … of the source). The detail view reads from the right level, with fewer full-resolution decodes.

### Import and opening photos
- **Imports run one file at a time and read each file about 3 times** (`importPhotos.ts`, `prepareImport`, `readFloatTiff`).
  - Fix: read once and pass the buffer along; run 2–3 imports in parallel.
  - Get the RAW embedded preview with `exifr` (already a dependency) instead of starting full LibRaw (`readRawPreview`).
- **LibRaw starts fresh for every decode** (`rawDecoder.ts` `createLibRaw`: a new Worker plus a wasm compile). Keep one warm instance with an idle timeout, like the AI worker (#5).
- **Prefetch.** Decode the next and previous photo at preview size while idle (cache of 1–2).
- **Main thread.** Non-RAW decode, `linear16ToWorkingResized`, `analyzeImage`, 2× `downscaleImage` and JPEG encodes of previews (`thumbnails.ts`) all run on the main thread.
  - Fix: one decode worker with OffscreenCanvas and transferable buffers.

### Bundle
- ✔ `@supabase/supabase-js` (`sync/cloud.ts`) and `utif` (`import/decode.ts:1`) are imported statically. Make them dynamic `import()`, as is already done for the Anthropic SDK and MediaPipe. `fast-xml-parser` likely too `[unverified]`. Measure with `@next/bundle-analyzer`.

---

## 2. Lighter (RAM)

- **fp16 source** ✔ (`glRenderer.ts:155` uploads `RGBA32F`).
  - Fix: upload `RGBA16F` via the existing `src/lib/half.ts`; 24 MP drops from ~384 MB to ~192 MB.
  - Also drop `preserveDrawingBuffer: true` (`glRenderer.ts:97`) ✔.
  - Needs a precision test (fp16 ≈ 11-bit mantissa; fine for 14-bit RAW display).
- **FloatImage RGB or half throughout the CPU path.** Alpha is always 1; RGB16F would use 37.5% of today's memory. Large refactor.
- **Export peak.** `export/render.ts`, `exportPhoto.ts` and `resize.ts` hold 3–4 full Float32 copies (≈3–4 GB at 45 MP).
  - Fix: make `encodedWorkingToLinear` in-place, resample in strips, and free the source early. Later: export in a worker.
- **Catalog** ✔. `repository.ts` does `getAll` on photos, edits, albums and presets; `readCatalog` loads all edit documents with full history just to know which photos are edited. `idbPreviews.list()` and `idbOriginals.list()` load every Blob to compare versions or sizes.
  - Fix: small metadata stores (version, size, edited flag), `getAllKeys` or cursors, and update state in place.
- **Edit history** ✔. `MAX_HISTORY = 200` full snapshots per photo, strokes included (`editDocument.ts:15`).
  - Fix: store diffs or patches, share stroke arrays by reference, and load history lazily per photo.
- **Thumbnail object URLs** are never revoked (`state/thumbnails.ts`). Bound them with an LRU.
- **Full resolution after zooming out.** It stays in `DetailView` state after zooming back to fit; free it after a short delay.
- **Smart previews** (Lightroom idea): store a 2560 px linear fp16 preview per photo (OPFS or IndexedDB on web, a file on Tauri). Develop opens from that; the RAW is only decoded for 100% zoom and export. Opening becomes near-instant and RAM stays low.
  - Lightroom's Smart Previews: https://helpx.adobe.com/lightroom-classic/desktop/viewing-photos/lightroom-smart-previews.html

---

## 3. Cleaner (code, tests, build)

- **No web CI** ✔ (`.github/` is missing here; on rust-poc all 7 workflows are native/Tauri).
  - Add a job that runs `npm ci`, a vendor check, `npm run check`, `test:browser` (CPU↔GL parity) and an e2e shard.
  - `playwright.config.ts:25` `reuseExistingServer: true` ✔ can test against a stale server.
- **Vendor copy breaks easily** ✔. `scripts/copy-vendor.mjs:13` does `mkdirSync` before `cpSync`, so a failed copy leaves an empty `public/vendor/libraw`, which is exactly the import bug from the start of this session.
  - Fix: copy to a temp dir, then rename.
  - Add a `verify-vendor` step before dev, build and e2e.
  - Give `rawDecoder.ts` `createLibRaw` a clear error message ("run `npm run postinstall`").
- **The pipeline exists 3–4 times.** TS CPU, GLSL (`gl/shaders.ts`, 910 lines), and on rust-poc also Rust CPU and WGSL. They are kept in sync by hand, and the parity test is not in CI.
  - Fix: shared golden fixtures (settings JSON plus reference images) that every engine must pass, and in the end one engine of record.
- **The ai ↔ develop import cycle** (`develop/masks.ts`, `suggestions.ts` ↔ `ai/input.ts`, `segmentTypes.ts`). Move the shared types to a separate module.
- **Module imports.** 131 deep imports between modules; the barrel ESLint rule covers only components, state and lib. Add knip and madge or dependency-cruiser.
- **Dead code.** `src/modules/sync/memoryLocal.ts` has no importers ✔. Also unused: `displayMatrix`, `renameSnapshot`, `resetCatalogConnection`, plus about 166 exports used only in their own file (confirm with knip).
- **State.** 19 zustand stores and 146 `getState()` calls.
  - Three identical dialog stores → a `createDialogStore()` factory.
  - Orchestration across stores (`photoActions.ts`, 20× `getState`, no tests) → a tested actions layer.
- **Tests.**
  - Gaps:
    - `components` has 2 test files for 65 source files;
    - `modules/raw` has 0;
    - `server/billing.ts` (Stripe) has 0;
    - `presets` has 1 test file for 1,654 lines.
  - 8 `test.skip` guards pass quietly when fixtures are missing.
  - Fix: make the skips fail under `CI=1`, and pin fixtures in `fetch-fixtures.sh` to a commit SHA with a checksum.
- **Silent errors.** 23 `.catch(() => undefined)`, some of them swallowing real failures (`syncStore.ts:212`, `exportStore.ts:236`, `ImportDialog.tsx:63,131`, `params.ts:238` where a singular homography quietly becomes the identity).
  - Fix: an `ignoreError(reason, err)` helper that logs in development.
- **God files** to split: `settings.ts` (695 lines), `Viewport.tsx` (588), `glRenderer.ts` (809).
- **Paid or cloud dependencies vs. the "local, costs nothing" goal.** `@anthropic-ai/sdk`, `stripe` and `supabase` belong behind the build target (rust-poc plans this in PROGRESS T14). Add `engines` and `.nvmrc`.
- **Docs.** `WORKING_METHOD.md`, `GOALS.md` and `NATIVE_PLAN.md` exist only on rust-poc; `NATIVE_PLAN.md` still says "Nog niets gebouwd".

---

## 4. Outside the box: the strategic choice

The big question is **what the product is going to be**: a web app, a desktop app (Tauri + Rust), or both.
The answer decides which of the options below are worth it.

**Measured on rust-poc (this session):**

| | Full-size decode | CPU preview render | Slider step | Peak RAM |
|---|---|---|---|---|
| Rust | 1.2–1.4 s | 0.117 s | 5–12 ms (GPU) | 1.1–1.3 GB |
| TS | 2.2 s | 4.8 s | — | 400–890 MB |

- Rust is much faster but **not lighter** in RAM.
- In the app, the full-size decode is slower (5.5 s vs 3.3 s) because 127 MB goes over IPC (PROGRESS T12).
- `next build` uses 11 GB, because `tsconfig` and file tracing pick up `native/target` (T19).

**Options:**

1. **Rust core → wasm (one engine for web and desktop).**
   - What: compile `pe-develop` to wasm with SIMD (and threads where possible).
   - Gains:
     - it replaces the slow TS CPU fallback (4.8 s);
     - it ends the duplicated pipelines (section 3);
     - it ends the TS port work (T23–T26).
   - Risk: wasm is slower than native `[unverified how much]`, and threads need COOP/COEP.
   - My preferred direction if both web and desktop stay.
2. **COOP/COEP plus SharedArrayBuffer** ✔ (`next.config.ts` has no such headers).
   - Gains: wasm threads and zero-copy sharing with workers.
   - Possible bonus: the LibRaw build uses pthreads, which may not run today because these headers are missing `[unverified]`, so RAW decoding could speed up.
   - Risk: Supabase, Anthropic and other cross-origin requests and embeds must keep working. Test first.
3. **Fix the IPC in the Tauri app.** Instead of sending 127 MB of pixels over IPC, let Rust decode and render itself and send only the display buffer (or use shared memory or a file). That removes the 5.5 s vs 3.3 s gap.
4. **WebGPU compute.** Now broadly supported in browsers (https://web.dev/blog/webgpu-supported-major-browsers).
   - Gains: async readback, histogram and blur in compute, and the readPixels stalls go away.
   - But: rust-poc already uses wgpu, so in TS this would be a second GPU rewrite. Only worth it if the web app stays a first-class target.
5. **Smart previews plus a mip pyramid** (see section 2). This is the Lightroom way to stay light with large catalogs.

---

## Todo list (priority order)

### Now (S, low risk)
- [ ] Profile Develop on your own laptop (Chrome Performance + Memory) with a 24 MP RAW; note the numbers.
- [ ] Make `copy-vendor.mjs` fail-safe (temp dir + rename), add `verify-vendor`, and give `createLibRaw` a clear error.
- [ ] Add a web CI workflow: `npm run check`, `test:browser`, e2e shard; set `reuseExistingServer` only when not on CI.
- [ ] Histogram from a 512 px pass; eyedropper reads 1×1.
- [ ] Remove `preserveDrawingBuffer: true`.
- [ ] Export: in-place `encodedWorkingToLinear`, resample in strips.
- [ ] Cache dehaze `estimateAtmosphere`; debounce `suggestEdits`.
- [ ] Dynamic `import()` for supabase and utif (and fast-xml-parser); measure with the bundle analyzer.
- [ ] Bound thumbnail object URLs with an LRU and revoke the rest.
- [ ] Remove `memoryLocal.ts` and the 3 unused exports (after a knip run).

### Next (M)
- [ ] Source texture RGBA16F via `lib/half.ts`, plus a precision test.
- [ ] Slider tick: structural sharing instead of `cloneSettings`, narrow selectors, `React.memo`.
- [ ] Progressive rendering while dragging (screen size, ½, ¼).
- [ ] Catalog: metadata stores, `getAllKeys`/cursors, history loaded lazily.
- [ ] Edit history as diffs instead of 200 full snapshots.
- [ ] Keep LibRaw warm (idle timeout); embedded preview via `exifr`; read imports once and run them in parallel.
- [ ] Prefetch the next and previous photo.
- [ ] Free full resolution after zooming back to fit.
- [ ] Break the ai ↔ develop cycle; extend the barrel lint rule to `src/modules`; add madge.
- [ ] `createDialogStore()` + a tested actions layer (start with `photoActions.ts`).
- [ ] `ignoreError()` helper; review the 23 silent catches.
- [ ] Make test skips fail under `CI=1`; pin fixtures with checksums; tests for raw, presets and billing.

### Later (L, strategic: decide first)
- [ ] **Decide**: web, desktop, or both? This determines the items below.
- [ ] Shared golden fixtures for all engines (TS CPU, GLSL, Rust, WGSL); parity in CI.
- [ ] Pipeline stage caching in the GL renderer (and in `pe-develop`).
- [ ] Smart previews (2560 px fp16) in OPFS/IndexedDB or on disk, plus a mip pyramid.
- [ ] Decode, analysis and export in a worker with OffscreenCanvas.
- [ ] COOP/COEP → wasm threads (also test whether LibRaw pthreads speed up).
- [ ] Rust `pe-develop` → wasm as the single engine.
- [ ] Tauri: avoid the IPC pixel copy (T12); fix the 11 GB build (T19, exclude `native/target` from tsconfig and tracing).
- [ ] FloatImage → RGB/half across the whole CPU pipeline.
- [ ] Before a rust-poc merge: reconcile with 35c11b4 (`decode.ts`), decide on `native/apple`, mark NATIVE_PLAN as superseded, and reconcile the two CSPs.
