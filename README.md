# PHOTO EDITING PLATFORM

> Internal working name — the final product name and branding are not decided yet.

A professional, non-destructive photo editor with RAW development, Lightroom preset
compatibility and customisable workflows. One codebase serves desktop (Windows, macOS, Linux)
and mobile (iPhone, Android, tablets) as an installable web app; all image processing runs on
the user's device (WebGL2 + WebAssembly).

- Plan & architecture: [docs/PLAN.md](docs/PLAN.md)
- Live checklist: [docs/TODO.md](docs/TODO.md)
- Third-party licences: [docs/LICENSES.md](docs/LICENSES.md)

## Getting started

```bash
npm install          # also copies the LibRaw WebAssembly files to public/vendor
npm run dev          # http://localhost:3000
```

The catalog (photos, edits, presets) is stored in the browser (IndexedDB); originals are never
modified. Press `?` in the app for the keyboard shortcuts.

Cloud sync is optional: copy `.env.example` to `.env.local`, fill in a Supabase project's URL and
anon key, and apply `supabase/migrations` to that project (see [supabase/README.md](supabase/README.md)).
Without them the app works on the device only and shows no cloud features.

## Installable app

`npm run tauri:dev` / `npm run tauri:build` run the editor as a desktop or mobile app (Tauri 2):
local only, without cloud sync, plans or cloud AI. Requirements and per-platform build steps
(Windows, macOS, iPhone, Android, Linux): [src-tauri/README.md](src-tauri/README.md).

## Trying it on a phone or tablet

The app must be served over HTTPS (or from `localhost`): browsers only offer the hashing used by
import on secure pages, so a plain `http://192.168.…` address from your computer does not work.

- **Easiest:** deploy the repository to a host that builds Next.js apps (for example
  Vercel: import the GitHub repository, choose the branch, deploy; no environment variables are
  needed). Open the HTTPS address it gives you on the phone, and use “Add to Home Screen” to
  install it like an app.
- **From your own computer:** run `npm run build` and `npx next start`, then open an HTTPS tunnel
  to `http://localhost:3000` (for example `npx cloudflared tunnel --url http://localhost:3000`)
  and open the address it prints on the phone.

`npx playwright test --project=mobile` runs the phone tests (Pixel 7 emulation, plus a phone on its
side and a phone with a notch).

## Quality checks

```bash
npm run check        # lint + typecheck + unit tests
npm run test:browser # WebGL/WASM engine tests in headless Chromium
npm run fixtures     # downloads real RAW sample files (CR2, CR3, ARW, NEF) and the AI test portrait
npm run models       # downloads the on-device AI models into public/models (also runs before dev and build)
npm run test:e2e     # end-to-end tests against a production build
npm run test:tauri   # smoke test of the built desktop app (see src-tauri/README.md)
```

## Project layout

| Path | Contents |
| ---- | -------- |
| `src/app` | Next.js app entry (layout, page, PWA manifest) and the billing routes (`api/billing`, `route.web.ts`: web build only) |
| `src-tauri` | The installable app (Tauri 2): window, Content Security Policy, icons, build instructions |
| `src/server` | Server-only code: billing with Stripe (Checkout, Billing Portal, webhook) |
| `src/components` | User interface: `shell` (desktop/mobile layout, shortcuts), `library`, `develop`, `presets`, `import`, `export`, `workspace`, `workflow`, `ui` (buttons, sliders, dialogs) |
| `src/state` | UI state (zustand): catalog mirror, develop session, view, panels, workspaces, shortcuts, workflows (library and runner), thumbnails, export queue, cloud account and sync |
| `src/lib` | Small shared helpers (ids, TIFF reader and writer, file naming templates, downloads) |
| `src/modules/develop` | Edit settings, colour science, auto adjustments, local adjustment masks, spot healing/cloning/red-eye, creative looks, background removal/replacement, edit suggestions and Auto enhance, CPU reference pipeline, WebGL renderer, edit history |
| `src/modules/presets` | Lightroom XMP / DNG / LRTemplate / ZIP import, conversion, compatibility report, own `.pepreset` format |
| `src/modules/catalog` | Photo library stored in IndexedDB: photos, originals, previews, edits, albums, presets, search |
| `src/modules/import` | File type detection, metadata (EXIF, CR3), duplicate detection, previews, import orchestration |
| `src/modules/workspace` | Workspace layouts (ten built-in), panel placement and pinning |
| `src/modules/shortcuts` | Keyboard commands, default keys, user keymap with conflict handling |
| `src/modules/workflow` | Workflow steps (manual and automatic), built-in workflows, photo filters, `.peworkflow` file format |
| `src/modules/raw` | LibRaw (WebAssembly) RAW decoding |
| `src/modules/hdr` | HDR merge: alignment, exposure matching, weighted merge, deghosting (in a Web Worker); half-float TIFF files for the result |
| `src/modules/panorama` | Panorama merge: feature detection and matching, RANSAC homographies, cylindrical/perspective stitching with brightness matching, feathering and auto crop (in a Web Worker) |
| `src/modules/ai` | On-device AI: selections for masks (MediaPipe segmentation in a Web Worker, edge refinement with a guided filter, sky estimate, per-photo plane cache) and content labels for search (object detection and classification, background labeller) |
| `src/modules/sync` | Cloud sync: the sync engine (per-record bases, three-way merge, conditional writes), the IndexedDB and Supabase sides, the transfer of previews and original files, the Supabase client |
| `src/modules/export` | Export Studio: full-size render, Lanczos resize in linear light, output colour spaces with generated ICC profiles, output sharpening, watermark, EXIF/XMP writers, JPEG/WebP metadata injection, PNG and TIFF encoders (8/16-bit), export presets |
| `tests/fixtures` | Preset and JPEG fixtures; RAW samples and the AI test portrait are downloaded by `npm run fixtures` |
| `tests/browser` | WebGL-vs-CPU engine tests in headless Chromium |
| `tests/e2e` | End-to-end tests of the app (desktop and Pixel 7) |
| `supabase` | Cloud schema (migrations with RLS, plans, storage) and its tests (PGlite; PostgREST on PostgreSQL) |
| `scripts` | Fixture and AI model download, copying of runtime files to `public/vendor` |

Modules that are still to come (more AI tools)
are listed with their status in [docs/TODO.md](docs/TODO.md).
