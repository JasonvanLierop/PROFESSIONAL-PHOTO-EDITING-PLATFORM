# Task board: native product (Rust core + Tauri shell)

Branch: `claude/rust-poc`. The boss (lead agent) owns this file: agents report back, the boss
updates it. How we work: [../docs/WORKING_METHOD.md](../docs/WORKING_METHOD.md) · goals:
[../docs/GOALS.md](../docs/GOALS.md) · plan: [../docs/NATIVE_PLAN.md](../docs/NATIVE_PLAN.md) §10.

## Milestones

| Milestone | Meaning | State |
|-----------|---------|-------|
| A | Proof of concept: Rust core (decode + develop CPU/GPU) + Swift shell | done on macOS CI (Intel runner, Metal); a run on the owner's own Mac is still to come |
| M1 | Usable everywhere: Tauri 2 shell with the existing UI, local-only build, all 4 platforms | all 4 build in free CI (Windows, Android, macOS universal, iPhone unsigned); run on the owner's devices still to come |
| M2 | Rust engine inside the app: RAW decode, render, export through the Rust core | done on desktop (decode T12, export T27, Develop preview T22); Android in code (T20), runtime check on the CI emulator pending |
| M3 | Full develop pipeline in Rust (all panels, masks, healing) with golden tests | in progress |
| M4 | Catalogue in SQLite + sidecars, originals stay where they are | crate done (T33); wiring into the app to come (T35) |
| M5 | Local AI (masks, object removal, text search) via ONNX | todo |
| M6 | Peer-to-peer sync between own devices, encrypted, no server | todo |

## Open tasks

| ID | Task | Milestone | Owner | State |
|----|------|-----------|-------|-------|
| T1 | Tauri 2 shell (`src-tauri/`) around the static export of the UI; local-only build (`BUILD_TARGET=local`: no billing/sync/cloud AI); CSP incl. workers | M1 | agent | done: Linux .deb/.rpm/AppImage build, WebDriver smoke test (`npm run test:tauri`) passes incl. RAW import; Android blocked here (dl.google.com); steps per platform in `src-tauri/README.md` |
| T2 | Colour mixer, B&W, point colour, grading, calibration, vignette, grain, all 9 profiles in pe-develop (CPU + WGSL) | M3 | agent | done: 54 golden cases, CPU vs TS max diff 0, GPU vs CPU ≤ 7.2e-6 |
| T9 | Clarity, texture, sharpening, noise reduction, dehaze in pe-develop (`src/pipeline.rs` splits passes only where a blur needs the whole image) | M3 | agent | done: 72 golden cases + filter tests, CPU vs TS max diff 0, GPU vs CPU ≤ 2.7e-6; `GpuRenderer::render` is now `&mut self` |
| T10 | Crop, straighten, Transform (homography), lens distortion, lens vignetting, manual CA in pe-develop (CPU + WGSL); every later pass runs at crop size | M3 | agent | done: 88 golden cases CPU vs TS diff 0; GPU vs CPU ≤ 2.3e-5 (f32 source positions); 1200×800 all-geometry test bytes within ±1; real CR3 GPU vs CPU ≤ 1 code value |
| T11 | Web app bug: `profileAmount` used before clamping (`resolveEffectiveSettings`) | M3 | agent | done: fixed in TS (+ tests) and Rust; golden cases cover both ends |
| T3 | Reuse research → [docs/REUSE.md](../docs/REUSE.md) | all | agent | done |
| T4 | Verify the Swift app on a Mac (owner, later) or a macOS CI runner | A | boss | CI done: native-macos on `macos-15-intel` (run 50386367047): 74 Rust tests incl. GPU vs CPU on Metal (Apple Paravirtual device), FFI smoke, xcframework, Swift package, Swift → Rust check (slider step 168 ms average on the VM). arm64 runners still not acquired (GitHub: capacity). Left: the SwiftUI window on the owner's Mac |
| T5 | Linux CI for the Rust core (`native-linux.yml`): tests incl. GPU on llvmpipe, clippy, FFI smoke | M1 | boss | done: Actions works on Linux; only macOS runners are not acquired. Rust pinned to 1.97.0 (`native/rust-toolchain.toml`) after CI's newer clippy failed |
| T6 | Own `libraw-sys` crate vendoring LibRaw 0.23.0-Snapshot202611 (master 81b02b2d, pinned SHA-256), hand-written bindings, no bindgen | M2 | agent | done: all fixtures decode; fixes the Sony FX30 colour matrix and edge crop; MinGW cross-build links; MSVC/iOS/Android not built yet |
| T7 | Evaluate LightCraft craft-libs (craft-raw, craft-metadata, craft-cms; MIT/Apache, pin a commit) against our golden tests and fixtures | M2–M4 | agent | todo |
| T8 | Export in Rust: crate `pe-export` (Lanczos-3 resize matching export/resize.ts, sRGB/P3/Adobe RGB with moxcms ICC, EXIF/XMP, JPEG/PNG/TIFF/WebP, naming, safe writes); `pe-cli export` | M2 | agent | done: golden resize ≤ 2.3e-7, 8-bit samples identical; round-trips + Pillow; 24 MP JPEG 1.2–1.8 s. Not ported: watermarks, transparency. Licence page must credit the IJG (jpeg-encoder) |
| T12 | M2: Rust engine inside the Tauri app: commands `open_photo` (bytes, not paths), `preview_pixels`, `render_preview`, `engine_info`; ACL grants only these to the main window; `src/lib/nativeEngine.ts` used for RAW decode in Develop/export/Auto Tone | M2 | agent | done: smoke test decodes + renders a CR2 through IPC in the real app; half-size decode 0.9–1.1 s vs 1.0–1.2 s WASM; full-size decode slower (5.5 s vs 3.3 s: 127 MB over IPC) until export moves to Rust (T8); Android falls back to WASM (no raw IPC bodies) |
| T13 | CI for all platforms on free GitHub runners: app-linux, native-windows + app-windows, app-android, app-apple (manual) | M1 | agent | done: Linux, Windows (installer + native tests, GPU tests on DX12 WARP, max diff ≤ 1e-6) and Android APK all green. Windows found a real bug: FXC could not compile `band_weights` (indexed write in a loop); rewritten loop-free. `shaders-fxc` compiles every WGSL entry point with FXC on each shader change (few minutes) |
| T19 | `next build` read the Rust build folders (12.6 GB, killed): Tailwind v4's Turbopack loader registered whole top-level folders; fixed with `source("..")`, plus tsconfig/eslint/vitest excludes (GitHub #13) | M1 | agent | done: 12.6 GB → 1.1 GB (0.8 GB measured in the main checkout) |
| T20 | Native engine on Android: Tauri cannot pass raw request bodies there (wry builds intercepted requests without body); photos go as 4 MiB base64 chunks (`upload_chunk`), pixels/frames/files come back as raw bytes | M2 | agent | done in code: same path on desktop behind `NEXT_PUBLIC_NATIVE_UPLOAD=chunks`, smoke test passes both ways (upload +100–130 ms for a 26 MB CR2); Android Rust type-checked; new CI job `emulator` runs the APK on an Android emulator (first run pending). Open: upload cost on real phones, frame rate on phones (T34) |
| T21 | Robustness: decode limits for untrusted files (image crate `Limits`, LibRaw memory caps), fuzz pe-raw open with cargo-fuzz; native LibRaw no longer has the WASM sandbox | G13 | agent | done: `Limits` (2 GiB files, 268 MP, RAW ≤ 64 px per byte so cut-off files are "damaged" instead of zero-filled), C++ exceptions stopped in the shim, panic-safe FFI lock and IPC; cargo-fuzz targets with ASan-instrumented LibRaw: ~2.4 M runs, 0 crashes. Found 4 bugs + 1 slowdown, all fixed. Upstream notes in libraw-sys/README.md |
| T22 | Develop preview in the app rendered by the Rust engine (`render_preview` with photo id + whole-factor downscale; the page falls back to WebGL for settings Rust cannot do) | M3 | agent | done: fit view 64 ms per slider tick vs 139 ms WebGL (22.9 vs 8.1 fps, llvmpipe); same frame size a tie; frames are display-sized because the IPC transfer, not the render, is the cost. Found the Linux app never used WebGL (probe on OffscreenCanvas only), fixed for preview and export (#25). Open: T34 |
| T23 | Masks / local adjustments in pe-develop: linear, radial, brush, colour + luminance range, AI selections (planes by target as input), add/subtract/intersect, invert, opacity, all 10 local sliders, overlay | M3 | agent | done: 108 golden cases CPU vs TS diff 0; GPU vs CPU ≤ 1.3e-5; real CR3 with 4 masks ≤ 1 code value; `unsupported_settings` now takes the AI planes. Windows FXC failed on `switch` inside the mask loops (#23): rewritten as if/else, green on DX12 WARP |
| T27 | Wire pe-export into the Tauri app (export command; keeps full-size pixels in Rust, fixes the slow 127 MB IPC transfer from T12) and add the IJG credit to the licence page | M2 | agent | done: RAW exports in the app go through Rust (full size 15.6 s vs 31.6 s via the browser, no 127 MB IPC); `prepare_export` sends only watermark, AI masks, retouch and background to the browser; Auto WB/CA measured before downscaling; About dialog with IJG/LibRaw credits |
| W1 | GitHub PR #21 (fork, memory fixes #1–#5, benchmark #19, vendor check #15, macOS e2e #17, folder import #22) | web | boss | done: re-reviewed after 3 new commits (check, vitest 490, browser 4, e2e 79/0 failed), merged into claude/photo-editing-platform (fc80d2c) with the owner's OK |
| W2 | GitHub #22: dropped folders open files one at a time (slow big imports, flaky 30 s test) | web | agent | done: 32 files opened at once, limit and order exact; 20000-photos test 22.7 s → 1 s; real Chromium 5000 files 2.1 → 1.4 s; new browser test with real folder entries |
| W3 | One mainline: merge claude/photo-editing-platform into claude/rust-poc regularly, so the app gets the web fixes (#20 targets the desktop app on this branch) | web | boss | done for fc80d2c: 7 conflicts resolved (kept W2's folder import), lint/typecheck, vitest 535, browser 5, e2e 79/0 failed |
| W4 | GitHub #26: pe-catalog relink keeps the old library folder; import tests fail on Windows | M4 | agent | done: a relinked photo moves to its new folder (`move_file` updates `photos.folder`); tests are Windows-safe |
| W5 | #20 next on this branch: #16 CI for the web tests, #6 histogram readback per slider step, #8 free the full-res image after zoom-out, #7 export peak memory | web | agent | todo |
| T24 | Creative effects in pe-develop: glow, halation, soft focus, light leak, flare, duotone, tilt-shift | M3 | agent | done: 24 new golden cases (132 total) CPU vs TS diff 0 incl. light buffers; GPU vs CPU ≤ 4.7e-6 (≤ 9.4e-5 resampled 1200×800 with masks + crop); new entry point `light_downsample`, FXC-safe (no switch) |
| T25 | Auto white balance and auto CA (`measureLateralCa`) in Rust | M3 | agent | done: measured once per source (`AutoAnalysis`), exact match with TS; planted CA found within one search step; serde_json `float_roundtrip` fixes a 1-ulp settings parse |
| T26 | Retouch (heal/clone/remove/red eye) and background (keep/remove/colour/blur) in Rust | M3/M5 | agent | done: CPU vs TS diff 0 (14 new golden cases, 132 old byte-identical), GPU vs CPU ≤ 2.4e-5, tiles == one piece; patch cache: slider step with spots costs 0 ms, moved heal spot 0.4 ms; the app preview keeps heal spots in Rust (smoke test). Open: subject plane not passed to Rust yet (background falls back), export drops alpha, CPU copy while spots exist |
| T17 | Expose the new develop settings (detail, effects, colour, grading, …) through pe-ffi `Adjustments`, or better: accept the DevelopSettings JSON like pe-cli | M2 | agent | todo |
| T18 | Faster GPU blurs: workgroup shared memory, separable passes, half-precision intermediates; target < 16 ms per 2560 px frame on a real GPU | G2 | agent | todo |
| T16 | After the first app-apple run, commit the generated `src-tauri/gen/apple`; drop the unneeded Android `INTERNET` permission if the local app works without it | M1 | boss | todo: CI regenerates the project each run; artefact downloads are blocked in this environment (blob storage host), so the owner or a Mac session commits it |
| T14 | Cloud libraries (Supabase, Anthropic) out of the local bundle; CI guard in app-linux | M1 | agent | done: local JS −31 % (2.26 → 1.56 MB); web build unchanged |
| T15 | zlib in libraw-sys (deflate/HDR-merge DNGs) | M2 | agent | done: `libz-sys` (static, hidden symbols; NDK libz on Android); float deflate DNGs (Lightroom/ACR/HDRMerge HDR and panorama merges; 16/24/32-bit, predictors 3/34894/34895, tiles and strips) decode identically to uncompressed; corrupt streams are errors in < 1 s; 1.3 M fuzz runs, 0 crashes. The web app's LibRaw WASM cannot open these files |
| T32 | HDR DNGs open darker: LibRaw maps floats to 14-bit and scales the brightest sample to white. Read LibRaw's float data and keep scene-referred values (or compensate exposure), so HDR merges open at their real brightness | M3 | agent | in progress (agent) |
| T28 | Tiled GPU render in pe-develop for sources above the device's buffer limit (full-size export and 100 % zoom on the GPU everywhere; T27 found llvmpipe falls back to a 16 s CPU render) | M2 | agent | done: window renders as the web app (`u_origin`), large planes shared, small ones per padded tile; tiles == one piece exactly (0 diff, 3 tilings); full-size CR2 vs CPU ≤ 1 code value; source in row bands; full-size "everything" on llvmpipe 10–16 s vs CPU 16–18 s |
| T31 | Tiled renders redo earlier stages per sweep (≈10× the 2048 px cost for 6× the pixels): keep the image entering the first shared plane on the GPU (bands), so later sweeps skip linear + NR; slim pe-export's GPU output to `encoded` only | M2 | agent | todo |
| T29 | JPEG/WebP parity in pe-export: Rust JPEGs are ~40 % bigger than the browser's (4:4:4 at q ≥ 90) | M2 | agent | done: JPEG like Chromium/Skia (4:2:0 below q100, libjpeg box chroma), within 1 % of its size, same tables; WebP through libwebp 1.6.0 with Skia's settings: bitstream identical to Chromium's (before: 2–5× smaller and visibly worse); q100 = lossless as in browsers; libwebp notice in the About dialog |
| T30 | iOS build on the Intel runner (simulator arch), then commit `src-tauri/gen/apple` (T16) | M1 | boss | done: app-apple on `macos-15-intel` builds the universal macOS .app + .dmg (run 50397738015, 142 MB) and the unsigned iPhone .ipa (run 50402329810, 35 MB). The simulator app needs an arm64 runner (`tauri ios build` archives with the device SDK) |
| T34 | Native preview at HiDPI and zoomed in: send only the visible window, a transport without WebKitGTK's 8 KiB chunks (or a native surface), AI mask planes to Rust; measure on a real GPU and on macOS/Windows | M3 | agent | todo |
| T33 | Catalogue in Rust: crate `pe-catalog` (SQLite via rusqlite bundled, FTS5 search, XMP-free `.pepedit` sidecars, originals stay in place), `docs/CATALOG.md` | M4 | agent | done: 58 tests (migrations, hostile names/queries, relink of moved files, sidecar rebuild/conflicts, corrupt files are errors); 20 000 files import in 3.0 s, re-import 79 ms, smart collection 6 ms, search 12 ms; 200-step history 786 KB vs 41 MB as copies. Tests found 3 bugs, fixed. Open: T35 |
| T35 | Wire pe-catalog into the app: a light metadata reader (LibRaw open without unpack / EXIF, developed size), Tauri commands (spawn_blocking), the IndexedDB → SQLite migration of docs/CATALOG.md, debounced sidecar writes with a conflict dialog | M4 | agent | todo |

## Reflection log

One entry per finished task: what went well, what not, what changes.

- **Phase A (Rust core).** Golden data from the TypeScript renderer made the port verifiable to
  6e-8; worth repeating for every stage. Swift could not be compiled here and the macOS runner was
  never acquired: verify platform code in CI early, and prefer a shell (Tauri) that can be built
  and tested on Linux.

- **T3 (reuse research).** Reading the actual LICENSE files and build scripts (not summaries)
  caught a hidden trap: rsraw-sys says MIT but statically links LibRaw, so we must use LibRaw under
  CDDL and ship its source. Rule added to docs/LICENSES.md. Lesson: verify licences at the source.
- **T5 (Linux CI).** CI caught a lint that the local toolchain didn't know: pin toolchains so
  agents, CI and owner see the same results.

- **T2 (colour/final stages).** Matching TS storage precision (Float32Array band weights) took the
  diff from 6e-8 to exactly 0; golden tests also surfaced a real TS bug (T11). The agent split CPU
  and WGSL into one module per stage: keep that structure. Big commits are hard to avoid when CPU,
  GPU and golden data must change together; acceptable when tests stay green.

- **T6 (LibRaw).** Pixel-comparing old vs new decodes on our own fixtures found a real colour bug
  in the old LibRaw (FX30 fell back to the FX3 matrix): keeping LibRaw current pays off. Opaque
  `libraw_data_t` + a tiny C shim avoids per-target bindgen layouts. Vendored upstream source
  contains author e-mails; `check-secrets.sh` now skips the vendor tree.
- **T1 (Tauri).** Reading Tauri's source found that its CSP only covers HTML, so workers would have
  run without a policy; fixed and proven with a failing experiment. The smoke test drives the real
  app. Android, macOS, iOS and Windows remain unproven here: T13 moves those builds to CI runners,
  which do have the Android SDK, instead of waiting for a local toolchain.

- **T13 (platform CI).** Reading runner-images docs and Tauri's CLI source settled the unknowns
  (`--no-sign`, `aarch64-sim`, WARP, libc++_shared) instead of guessing. Discovering that
  `tauri android init` runs offline turned generated code into a reviewed, committed project.
  Free-tier limits matter: Windows minutes count double, artefacts are kept 7 days.

- **T9 (blur passes).** Porting in the TypeScript's own order gave diff 0 at the first try again.
  Timing on this shared machine swings 2×: use interleaved runs or instruction counts. The CPU
  fallback got ~12% slower for default settings (stage dispatch); acceptable, revisit in T18.
- **Windows CI.** The first Windows run paid for itself: wgpu's default DX12 compiler rejected the
  shader, which would have broken every Windows user. Cheap CI on a real target beats reasoning.

- **T12 (engine in app).** Measuring first paid off (16-bit instead of f32 cut transfer 4×), and
  reading Tauri's source settled ACL enforcement, the IPC CSP entries and Android's limits. Lesson
  for the boss: run a cheap IPC throughput test before designing around moving pixels; large
  images should stay in Rust (export in Rust, T8). After merging, `npm ci` is needed when an agent
  adds a package: 12 "failed" test files were only a missing `@tauri-apps/api`.
- **Windows fix, take two.** The first fix (dropping wgpu's loop guard) was a plausible guess that
  CI disproved within the hour; reverting it kept `unsafe` out. Verify a fix on the failing target
  before calling it fixed.

- **T10 + T11 (geometry, profile fix).** Exact operation order again gave CPU diff 0. f32 source
  positions limit GPU precision to ~size × 6e-8 px; an identity fast path keeps non-geometry
  renders exact. Combining two tasks that both regenerate golden data in one agent avoided a
  merge conflict on develop.json: keep doing that.

- **Spend limit (2026-12-17).** Three agents stopped mid-task on the org's monthly limit and
  resumed cleanly from their worktrees with SendMessage: worktree isolation made this free.
- **T8 (export) + T19/T14 (lean build).** Reading library internals (fast_image_resize edge taps,
  Tailwind's Turbopack loader via strace) found exact causes instead of config guessing. Measure
  after every change: an early `throw` does not drop a dynamic import from the bundle.
- **PR #21 review.** First check run on a loaded machine (load 14) without RAW fixtures gave 4
  "failures" that all passed on a re-run with fixtures and one worker. Always compare against the
  base branch under the same conditions before calling a failure the PR's.

- **T23 (masks).** Exact TS order and number handling (incl. V8's `Math.hypot`) gave diff 0 at the
  first try again. But the merge broke native-windows: FXC rejects a `switch` inside a loop (#23),
  and Linux (naga/Vulkan) cannot see that. Fix: if/else, plus a `shaders-fxc` workflow that
  compiles every entry point with FXC in a few minutes. Rule for WGSL here: no `switch` and no
  indexed writes inside loops; wait for native-windows before calling a shader task done.
- **T24 + T25 (creative, auto).** Demanding exact equality for the auto measurements caught a
  1-ulp serde float parse that a tolerance would have hidden. Integration catch by the boss:
  T25 made Auto WB "supported", so T27's Rust export would have skipped it silently; any
  feature that becomes supported must be checked in every path that relies on that list.
- **macOS CI.** "Not acquired" was arm64 capacity, not billing: the Intel image ran at once.
  Try another runner image before calling a platform blocked.
- **T21 (fuzzing).** "1 M runs, 0 crashes" meant little until per-function coverage showed
  libFuzzer cutting inputs to 1 MiB; check coverage of the code you mean to test, not run counts.
- **T27 (export in the app).** The win came mostly from not moving 127 MB over IPC: the render
  itself stayed on the CPU (llvmpipe's buffer limit), hence T28.
- **Disk.** Four worktrees with build caches filled the 252 GB disk to 97 %. Remove a worktree
  as soon as its branch is merged.
- **T29 (encoders).** The reported problem (JPEG too big) hid a worse one (WebP far too small
  and visibly worse). Measure quality as well as size, for every format.

- **T22 (Develop preview in Rust).** Measuring through the real UI found a bug nobody had seen:
  the Linux app had never run WebGL (the probe only tried an OffscreenCanvas), and the export had
  the same probe (#25). It also showed that the IPC transfer, not the render, is the cost, which
  made display-sized frames the decisive design. Re-measuring after rebasing on T28 changed the
  picture (Rust render 2× faster), so measurements must be redone on the final base.

- **T20 (Android engine).** Reading wry and Tauri's source settled the transport quickly and
  with citations (no request bodies on Android, raw responses still work). Running the Android
  path on desktop behind a build-time switch let the full UI smoke test prove it. What we cannot
  do here (no Android SDK) moved into CI as an emulator job instead of staying unproven.

- **T33 (catalogue).** Writing hostile integration tests before wiring anything found three real
  bugs (relink to the wrong original, a broken history chain, a misleading sidecar version error).
  A typed filter tree compiled to fixed SQL with bound parameters keeps user text out of SQL by
  construction. Next time: plan the metadata source first, import is only as good as its data.

- **T26 (retouch in Rust).** Exactness with the TypeScript needed V8's own cos/sin, number
  formatting and rounding; one function (`**`) could not be matched bit for bit and is documented
  instead. Lesson for the boss: a feature moving into Rust changes what the app's smoke test
  expects (retouch no longer falls back), so merges must run the smoke test, not only unit tests.
- **W3 (one mainline).** Two branches had fixed the same issue (#22) independently; regular
  merges of the default branch into the app branch avoid such double work and keep conflicts small.

## Phase A details

## Goal of phase A (go/no-go)

Open a RAW file in Rust (LibRaw), develop it with the same maths as the web app (CPU reference +
wgpu/WGSL on the GPU), and show it in a SwiftUI window on a Mac with sliders, fast enough to drag.

## Status

| # | Task | State | Evidence |
|---|------|-------|----------|
| 1 | Cargo workspace `native/` (pe-develop, pe-raw, pe-ffi, pe-cli) | done | `cargo build` |
| 2 | Golden data from the TypeScript CPU renderer | done | `native/golden/develop.golden.ts` → `crates/pe-develop/tests/golden/` |
| 3 | pe-develop: colour science, curves, tone LUT, settings (JSON-compatible with `.pepedit`), CPU renderer | done | `cpu_matches_typescript` test: 17 cases, max diff 6e-8 |
| 4 | pe-develop: wgpu compute shader (develop.wgsl) | done | `gpu_matches_cpu` test on llvmpipe (Vulkan): max diff 2.5e-6 |
| 5 | pe-raw: LibRaw (rsraw-sys) decode to linear Rec.2020, same LibRaw settings as the web app; JPEG/PNG/TIFF via `image` | done | `real_raw_files` test: CR2, NEF, ARW, CR3, C-RAW CR3 decode (needs `npm run fixtures`) |
| 6 | pe-cli: render/bench a RAW or JPEG to PNG, timings | done | `pe-cli render/bench`; GPU vs CPU PNG: max 1 code value apart on 0.005 % of pixels |
| 7 | pe-ffi: UniFFI API (`Editor.open/render`), Swift bindings generated | done | `scripts/ffi_smoke.sh`: same scaffolding exercised through generated Python bindings (open, errors, 5 renders) |
| 8 | apple/: SwiftUI app (Swift package, `PhotoPoc`), Swift CLI check (`PhotoPocCheck`), `build.sh` (xcframework) | written, not yet compiled | needs a Mac: see CI (task 9) |
| 9 | CI on a macOS runner (`.github/workflows/native-macos.yml`): cargo test, FFI smoke, bench, xcframework, swift build, PhotoPocCheck | done on Intel | native-macos run 50386367047 on `macos-15-intel`: all steps green, GPU tests on Metal. arm64 (`macos-15`) runs 49867876121 and 50383659028 were never acquired (GitHub: arm64 capacity); dispatch with input `runner` |
| 10 | Run on a real Mac, measure (owner) | todo | |

## Supported settings (so far)

Everything global: white balance (as shot / presets / custom), light, tone curves, colour, colour
mixer, point colour, B&W, colour grading, calibration, all 9 profiles, effects (clarity, texture,
dehaze, vignette, grain), detail (sharpening, noise reduction), crop, straighten, Transform,
lens distortion, lens vignetting, manual CA, masks (AI masks need their plane from the UI). Not yet: creative effects (T24), auto
white balance and auto CA (T25), retouch and background (T26).

## How to run

```bash
cd native
cargo test                      # all tests (GPU tests need a GPU or a software Vulkan driver)
PE_ALLOW_NO_GPU=1 cargo test    # without any GPU: GPU tests print "NOT RUN" instead of failing
./scripts/ffi_smoke.sh          # FFI end-to-end via Python bindings (needs `npm run fixtures`)
cargo run --release -p pe-cli -- bench ../tests/fixtures/raw/canon-eos-m50.cr3
cargo run --release -p pe-cli -- render photo.cr3 -o out.png --exposure 0.5 --shadows 30
# Regenerate golden data after changing the TypeScript pipeline (from the repo root):
npx vitest run --config native/golden/vitest.config.mts
```

On Linux without a GPU: `apt-get install mesa-vulkan-drivers` gives the llvmpipe software driver.

## Measurements

| Where | What | Result |
|-------|------|--------|
| Linux container, llvmpipe (software GPU, 4 cores) | 2560 × 1707 GPU render + read-back | 92 ms + 8 ms (a real GPU is far faster) |
| same | CR3 (6024 × 4020) LibRaw decode, full demosaic | 2.2 s |
| same | 2560 × 1708 slider step (bench, GPU) | avg 49 ms; CPU renderer (4 threads) 212 ms |
| same | 1600 × 1068 render through the FFI incl. copy to the caller | 26 ms |

## On a Mac (owner)

```bash
# Once: Xcode (App Store) and Rust (https://rustup.rs)
git checkout claude/rust-poc
bash scripts/fetch-fixtures.sh            # optional: sample RAW files
cd native/apple && ./build.sh             # Rust core → xcframework + Swift bindings
swift run -c release PhotoPoc             # opens the window; Open… a RAW/JPEG and drag the sliders
swift run -c release PhotoPocCheck ../../tests/fixtures/raw/canon-eos-m50.cr3   # numbers without UI
```

## Next steps / notes for the next agent

- **Blocker for task 8/9/10:** nothing Swift has been compiled yet. First thing on a Mac: `cd native/apple && ./build.sh && swift run -c release PhotoPocCheck <photo>`; fix compile errors there (most likely spots: Swift concurrency warnings in EditorModel.swift, linker flags in Package.swift).
- After that works, phase A's remaining question is speed on real hardware: note the PhotoPocCheck numbers and the frames/s shown in the app here.
- Possible next step after phase A: render straight into a CAMetalLayer (wgpu surface) instead of reading pixels back, see docs/NATIVE_PLAN.md §3.
- Keep `pe-develop/src/cpu/`, `src/shaders/` and the TypeScript pixelOps.ts in step; the tests above catch drift.
- The Swift part cannot be compiled in a Linux container: verify it on the macOS CI runner.
