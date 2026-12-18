# Installable app (Tauri 2)

The photo editor as an app for **Windows, macOS, Linux, Android and iPhone/iPad**, built with
[Tauri 2](https://v2.tauri.app) (MIT/Apache-2.0). It shows the same interface as the web app,
from a static export of the Next.js app that is packed inside the app: everything runs on the
device, there is no server and nothing in it costs money.

| Path | Contents |
| ---- | -------- |
| `tauri.conf.json` | App name, window, Content Security Policy, bundle settings |
| `src/lib.rs` | The app: opens the window, gives workers their Content Security Policy |
| `src/commands.rs`, `src/engine.rs`, `src/export.rs` | The Rust photo engine's commands for the page (see below) |
| `capabilities/main.json` | The only permissions: the engine's commands, for the main window |
| `icons/` | App icons, generated from `public/icon-512.png` with `npm run tauri -- icon public/icon-512.png` (also writes the Android icons in `gen/android`) |
| `gen/android/` | Android Studio project, made by `tauri android init` (Tauri CLI 2.13.1) and committed |
| `gen/apple/` | Xcode project, made by `tauri ios init` on a Mac; not committed yet (CI generates it) |

## How it differs from the web app

**Local only.** The Tauri CLI runs `npm run build` with `TAURI_ENV_PLATFORM` set, which makes
`next.config.ts` build the `local` target (`BUILD_TARGET=local` does the same by hand):

- a static export to `out/` (`output: "export"`);
- the server-only routes are left out: files named `*.web.ts` in `src/app` (the Stripe billing
  routes) are only pages in the web build (`pageExtensions`);
- `NEXT_PUBLIC_BUILD_TARGET=local` reaches the browser code (`src/lib/buildTarget.ts`): cloud sync,
  account, plans and the cloud AI button are off, whatever `.env.local` says;
- the Supabase and Anthropic client libraries are not in the bundle: the code that loads them sits
  behind a condition the bundler decides at build time (`src/lib/buildTarget.ts`). CI
  (`app-linux`) fails if they come back.

**Content Security Policy.** A static export cannot send headers, so the policy is in
`tauri.conf.json` (`app.security.csp`). It matches the web app's policy in `next.config.ts`, but
allows no other host at all (no Anthropic API, no Supabase), and needs no `'unsafe-inline'` for
scripts: Tauri adds the hashes of the export's inline scripts when it builds.

Tauri sends that policy with HTML pages only. A Web Worker runs under the policy its own script
was served with, so `src/lib.rs` gives every other response the page's policy, plus
`'unsafe-eval'` for LibRaw's worker (`/vendor/libraw/worker.js`) alone: its WebAssembly bindings
are generated with `new Function`. Without that exception RAW files cannot be opened (tested:
LibRaw then fails with "Refused to evaluate a string as JavaScript because 'unsafe-eval' ... is
not an allowed source"). The page itself never may use eval.

`npm run tauri:dev` loads the Next.js dev server directly, so none of this policy applies there;
check policy-related changes with a build (`npm run tauri:build -- --no-bundle` and
`npm run test:tauri`).

The page's `connect-src` also allows `ipc:` and `http://ipc.localhost`: Tauri's IPC is a `fetch`
to `ipc://localhost/<command>` (macOS, Linux, iOS) or `http://ipc.localhost/<command>` (Windows,
Android). Tauri does not add these itself; without them every call silently falls back to the
slower `postMessage` channel, which cannot carry raw bytes.

**Permissions.** The page may call the photo engine's six commands and nothing else: `build.rs`
declares them, so Tauri generates an `allow-<command>` permission for each and refuses any command
a capability does not grant (without that declaration, app commands would be open to every
window). `capabilities/main.json` grants them to the `main` window; no core or plugin permission
is granted, so the page cannot reach files, windows or the shell. Add a capability only together
with a feature that needs it.

## The Rust engine

Inside the app, RAW files are decoded by the Rust core (`native/crates`: `pe-raw` with LibRaw
0.23, `pe-develop`) instead of LibRaw compiled to WebAssembly. The page uses it through
`src/lib/nativeEngine.ts`, which is `null` in a browser (and on Android, below), so the web build
keeps its WebAssembly/WebGL path. Today it is wired into `decodeForDevelop`
(`src/modules/import/decode.ts`), the RAW decode for Develop and Auto Tone, into Develop's preview
of RAW photos (`src/components/develop/nativePreview.ts`, below), and into `exportPhoto`
(`src/modules/export/exportPhoto.ts`), which exports RAW photos in Rust (below).

| Command | In | Out |
| ------- | -- | --- |
| `open_photo` | the photo's bytes as the raw request body; headers `x-photo-kind: raw\|image`, optional `x-max-size`, `x-keep-for-preview: 1` (Develop's photo, kept for `render_preview`) | JSON: id, full and preview size, camera, decode time |
| `preview_pixels` | – | raw bytes: the preview, linear Rec.2020 RGB `u16` (LibRaw's output format) |
| `render_preview` | `{ photo, settings, downscale }`: the kept photo's id, the page's `DevelopSettings`, a whole factor 1–16 | raw bytes: width and height (`u32`), render time in ms (`f32`), little-endian, then RGBA8 sRGB at the preview size divided by `downscale`, GPU (wgpu) or CPU; or JSON: the settings it cannot do yet (nothing rendered) |
| `prepare_export` | `{ develop, export, metadata }`: the page's `DevelopSettings`, `ExportSettings` and the photo's `PhotoMetadata` | JSON: the settings the Rust export cannot do yet (empty: kept for `export_photo`) |
| `export_photo` | the photo's bytes as the raw body, `open_photo`'s headers (`x-max-size`: the long side to decode at) | raw bytes: the encoded file (JPEG/PNG/TIFF/WebP with ICC profile, EXIF, XMP) |
| `engine_info` | – | JSON: renderer (GPU name or "CPU"), why the GPU is not used, LibRaw version |

- **Bytes, not paths.** The page already holds the file the user picked or dropped, so it sends
  the bytes. The app needs no file-system access, and the page cannot make it read any other
  file; a path from the page would have to be checked against what the user picked, which a
  dialog plugin and scope would have to enforce.
- **One session per window**, freed when the window closes. It keeps the photo decoded last (for
  `preview_pixels`) and Develop's photo (for `render_preview`), so decoding another photo, for
  example for Auto Tone, does not replace the one Develop shows. Work runs on Tauri's blocking
  thread pool, never on the main thread; `nativeEngine.ts` queues calls so that one caller's open
  and pixels cannot interleave with another's.
- **GPU with CPU fallback** (`pe_develop::preview::PreviewRenderer`, shared with `pe-ffi`): the GPU
  is opened at the first render, and the CPU renderer takes over when there is none.
- **Develop's preview in Rust** (`src/components/develop/nativePreview.ts`, used by `Viewport`): a
  RAW photo's preview comes from the engine that exports it, so the preview shows what the export
  will contain. The engine renders no more pixels than the screen shows (the 2560 px preview
  downscaled by the largest whole factor that still gives every device pixel its own pixel) and one
  frame at a time: settings that change while a frame renders replace the ones waiting, so frames
  are dropped, never queued. Frames travel as raw bytes, not JSON. The histogram, the colour
  pickers and the catalog thumbnail read the frame on screen (the thumbnail asks for one at full
  preview size). The **Rust** button in the viewport's status bar (app only, remembered) switches
  back to WebGL.
- **WebGL takes over by itself**, frame by frame, when `render_preview` names settings it cannot do
  yet (retouch, background, AI masks: the check `prepare_export` uses, so no setting is dropped) or
  fails, and for what needs the browser's renderer: a mask overlay (the colour pickers read the
  photo without it at once), the before side of the split view, zoom beyond the preview's
  resolution (the full-resolution window) and non-RAW photos (decoded in the browser). Known
  difference: when the frame is downscaled, Dehaze measures its haze on the downscaled source,
  which can shift a strong Dehaze slightly between zoom levels; auto white balance and auto CA are
  measured on the whole preview.
- **WebGL in WebKitGTK.** The Linux web view offers WebGL2 on canvas elements only, not on an
  `OffscreenCanvas`, so `isWebGlSupported` tries both. Before, Develop in the Linux app silently
  used the CPU renderer on a 1024 px copy.
- **Export in Rust** (`src/export.rs`): the photo is decoded at the size the export needs (the page
  chooses it as for its own export: full size, or twice the target when downsizing), developed
  with `pe_export::render` (GPU, CPU when the GPU is missing or too small; a size the GPU refused
  once is not tried again) and encoded with `pe-export`; only the finished file goes back, and the
  page saves it as before (download or folder). It runs outside the window's session, so the open
  photo stays as it is. Auto white balance and auto CA are measured on the photo as decoded,
  before it is downscaled, as Develop measures its decode. Settings it cannot do yet (watermark,
  AI masks, retouch, background) are named by `prepare_export` before the photo is sent, and the
  page then exports in the browser: no setting is dropped. Non-RAW photos keep the
  browser export, as they keep the browser decoder. Known difference: Dehaze measures its haze
  from the export's source instead of Develop's preview (the browser export decodes a second time
  for that), which can shift a strong Dehaze slightly.
- Android: Tauri cannot pass raw request bodies there yet, so the adapter is off on Android and
  the WebAssembly decoder is used.

**Why `src-tauri` is not a member of the `native/` workspace.** The Tauri CLI expects `src-tauri`
to be its own Cargo project (its `Cargo.lock`, `target/` and release profile), and `native/`
builds libraries for Swift and Kotlin with its own profiles and pinned toolchain. Path
dependencies keep both independent: `cargo test` works in each directory, and neither changes the
other's build. The cost is a second lock file (the same `wgpu`/`image` versions resolve in both;
check when updating) and a second compile of the engine crates.

Without the RAW samples (`npm run fixtures`) the RAW test in `src/engine.rs` prints `NOT RUN`.

**Measured** (Linux container, 4 cores, llvmpipe, Canon 5D Mark II CR2, same web view; the smoke
test prints these): Develop decode (half size, 1409 × 938) 0.9 s through the engine vs 1.0–1.2 s
with WebAssembly. Develop's preview, Exposure slider in the app's window (1280 × 800), RAW defaults,
idle machine, medians of 4 interleaved rounds each:

| Preview | Frame | Slider tick → frame | Drag | Longest gap | `render_preview`: render + transfer |
| ------- | ----- | ------------------- | ---- | ----------- | ----------------------------------- |
| WebGL | 1409 × 938 | 139 ms | 8.1 frames/s | 131 ms | – |
| Rust, fitted (downscale 2) | 705 × 469 | 64 ms | 22.9 frames/s | 66 ms | 28 + 14 ms |
| Rust, same frame size | 1409 × 938 | 119 ms | 8.3 frames/s | 160 ms | 79 + 33 ms |

At load 7–10 the picture is the same (fitted 140 vs 405 ms per tick, same size 323 vs 408 ms). The
transfer is the cost: WebKitGTK reads a custom-protocol response in 8 KiB chunks, 6–12 ms per MB
of RGBA here. With a real GPU, where WebGL renders in a few milliseconds, a full-size frame (a
HiDPI screen, or zoomed in: 5–17 MB) would make Rust slower than WebGL on Linux; macOS and
Windows are not measured yet.

The full-resolution decode (export) is slower through the engine, 5.5 s vs 3.3 s: LibRaw itself takes 2.2 s,
but WebKitGTK's IPC moves only ~55 MB/s, and 21 MP of 16-bit RGB are 127 MB. That is why exports
stay in Rust. A JPEG export with the RAW defaults (sharpening, colour noise reduction), measured
while other builds kept the load at 8–11: full size 22 s in Rust (decode 3.8 s, render 16 s,
encode 2.0 s) vs 35 s through the browser; Web 2048 px 7.4 s (decode 4.2 s, render 2.0 s on the GPU,
encode 0.5 s) vs 9.8 s. At full size llvmpipe refuses the 21 MP source (its 128 MiB storage-buffer
limit holds 8.4 MP), so that render runs on the CPU, mostly for the colour noise reduction; a tiled
GPU render would remove that. The files match (mean difference 0.6–1.1 of 255 at quarter size);
the Rust JPEG is larger at quality ≥ 90 because `jpeg-encoder` keeps full-resolution colour (4:4:4).

## Every platform: what you need

- [Node.js](https://nodejs.org) 22 and npm, then `npm ci` in the repository.
- [Rust](https://rustup.rs) (stable, 1.92 or newer) via rustup.

| Command | What it does |
| ------- | ------------ |
| `npm run tauri:dev` | Runs `next dev` and opens the app on it (hot reload) |
| `npm run tauri:build` | Builds the installers for the platform you are on |
| `npm run tauri -- <command>` | Any other Tauri CLI command, e.g. `npm run tauri -- android dev` |
| `npm run test:tauri` | Smoke test of the built app (Linux/Windows, see `tests/tauri/smoke.mjs`) |

The first Rust build takes a few minutes; later builds are fast.

## Linux

```bash
sudo apt install libwebkit2gtk-4.1-dev build-essential curl wget file libxdo-dev libssl-dev \
  libayatana-appindicator3-dev librsvg2-dev
npm run tauri:build
```

Output in `src-tauri/target/release/bundle/`: `deb/`, `rpm/`, `appimage/` (and `pacman/`).

## Windows (laptop)

1. Install the free [Visual Studio Build Tools](https://visualstudio.microsoft.com/visual-cpp-build-tools/)
   with the workload **Desktop development with C++**.
2. WebView2 is part of Windows 10 (version 1803 and later) and Windows 11; nothing to install.
3. Install Rust with `rustup-init.exe` (default MSVC toolchain) and Node.js 22.
4. In the repository: `npm ci`, then `npm run tauri:build`.

Output in `src-tauri\target\release\bundle\`: `msi\*.msi` and `nsis\*-setup.exe` (the Tauri CLI
downloads the free WiX and NSIS tools on the first build). Without a code-signing certificate,
SmartScreen warns on first start: **More info → Run anyway**.

## macOS (MacBook)

1. `xcode-select --install` (Command Line Tools, free).
2. Install Rust and Node.js 22, then `npm ci` and `npm run tauri:build`.

Output in `src-tauri/target/release/bundle/`: `macos/Photo Editing Platform.app` and `dmg/*.dmg`.
For one app that runs on both Apple silicon and Intel Macs:
`rustup target add aarch64-apple-darwin x86_64-apple-darwin` and
`npm run tauri:build -- --target universal-apple-darwin`.

The app is not signed (signing and notarising need the paid Apple Developer Program). The first
time, open it with right-click → **Open**, or allow it in **System Settings → Privacy & Security →
Open Anyway**.

## iPhone / iPad (needs a Mac)

1. Install **Xcode** from the App Store (free) and open it once to install its components.
2. `brew install cocoapods` ([Homebrew](https://brew.sh)), and
   `rustup target add aarch64-apple-ios aarch64-apple-ios-sim x86_64-apple-ios`.
3. In the repository: `npm run tauri -- ios init` (creates `src-tauri/gen/apple`; commit it).
4. Simulator: `npm run tauri -- ios dev` and pick a simulator.

On your own iPhone, for free (*free provisioning*):

1. Xcode → **Settings → Accounts**: add your Apple ID. This creates a free *Personal Team*.
2. `npm run tauri -- ios build --open` opens the project in Xcode. Select the app target →
   **Signing & Capabilities** → Team: your Personal Team. If Xcode says the bundle identifier is
   taken, change `identifier` in `tauri.conf.json` to something unique and run `ios init` again.
3. Connect the iPhone with a cable, select it as run destination and press **Run**.
4. On the iPhone: turn on **Settings → Privacy & Security → Developer Mode** (restarts the phone),
   and trust the certificate under **Settings → General → VPN & Device Management**.

A free-provisioned app works for **7 days**; then run it from Xcode again. At most 3 such apps per
device. Distribution through the App Store or TestFlight needs the Apple Developer Program
(paid, yearly); that is the only part that costs money, and it is not needed to use the app
yourself.

## Android

1. Install [Android Studio](https://developer.android.com/studio) (free). In **SDK Manager**
   install: Android SDK Platform (latest), Android SDK Platform-Tools, Android SDK Build-Tools,
   Android SDK Command-line Tools and **NDK (Side by side)**.
2. Set the environment (adjust the paths to your installation):
   - `JAVA_HOME`: Android Studio's bundled JDK (macOS: `/Applications/Android Studio.app/Contents/jbr/Contents/Home`,
     Windows: `C:\Program Files\Android\Android Studio\jbr`)
   - `ANDROID_HOME`: the SDK (macOS: `~/Library/Android/sdk`, Windows: `%LOCALAPPDATA%\Android\Sdk`)
   - `NDK_HOME`: `$ANDROID_HOME/ndk/<version>`
3. `rustup target add aarch64-linux-android armv7-linux-androideabi i686-linux-android x86_64-linux-android`
4. The Android Studio project is committed in `src-tauri/gen/android`. After a Tauri CLI upgrade
   or an `identifier` change, recreate it: delete it, run `npm run tauri -- android init`, review
   the diff and commit it.
5. Emulator or phone (USB debugging on): `npm run tauri -- android dev`.
6. An installable APK: `npm run tauri -- android build --apk --debug` (debug-signed), then
   `adb install` the APK from `src-tauri/gen/android/app/build/outputs/apk/`. A release build must
   be signed with your own key (free, made with `keytool`; see
   [Tauri: Android code signing](https://v2.tauri.app/distribute/sign/android/)).

## Ready-made builds from CI

GitHub Actions builds the app on free GitHub-hosted runners after every push to a `claude/**`
branch that touches the app. Download: the repository on GitHub → **Actions** → pick the workflow
→ the newest green run → **Artifacts** at the bottom of the page (you must be signed in to GitHub).
Artefacts are kept for 7 days; run the workflow again with **Run workflow** for a fresh one.

| Workflow | Runs | Artefact | Contents |
| -------- | ---- | -------- | -------- |
| `app-linux` | on push | `photo-editor-linux` | `.deb`, `.rpm`, `.AppImage` (after the smoke test passed) |
| `app-windows` | on push | `photo-editor-windows` | `*-setup.exe` (NSIS) and `.msi` |
| `app-android` | on push | `photo-editor-android-aarch64-debug` | debug APK for 64-bit ARM phones |
| `app-apple` | manual only | `photo-editor-macos`, `photo-editor-ios-unsigned` | zipped `.app` + `.dmg`; zipped simulator `.app` + unsigned `.ipa` |
| `native-windows` | on push | none | Rust core tests on Windows, GPU tests on WARP (software Direct3D 12) |

None of them is signed (signing costs money), see the platform sections below for the first start.
The Android APK is a debug build, signed with a throwaway debug key: allow installing from your
file manager or browser, or use `adb install`. The unsigned `.ipa` cannot be installed as-is; it
proves the device build; for your own iPhone, build it in Xcode with your free Personal Team
(see iPhone / iPad).
`app-apple` only runs when started by hand (Actions → app-apple → Run workflow): macOS runners
were not acquired for this repository so far. Until `src-tauri/gen/apple` is committed, that
workflow generates it and uploads it as the artefact `ios-xcode-project`.

## Not done yet

- RAW decoding and the preview of RAW photos in Develop run in Rust; import previews (embedded
  JPEGs via LibRaw WebAssembly), the before side of the split view, the full-resolution window at
  high zoom and non-RAW photos still run in the web view (WebGL2 + WebAssembly). They move to the
  Rust core in `native/crates` step by step (docs/NATIVE_PLAN.md §10).
- Faster frame transfer, needed before HiDPI screens and real GPUs (see Measured): send only the
  visible part when zoomed in, and a transport without WebKitGTK's 8 KiB chunks.
- The browser export probes WebGL on an `OffscreenCanvas`, so in the Linux app it renders on the
  CPU: slower for non-RAW photos and for RAW exports with a setting Rust cannot do yet.
- Android, Windows, macOS and iOS builds exist only in CI (this build machine has no Android SDK,
  MSVC or Xcode) and are unproven until those workflows have passed; Linux is also tested locally.
