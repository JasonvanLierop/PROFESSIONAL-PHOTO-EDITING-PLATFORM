# PHOTO EDITING PLATFORM — Project Plan

> Internal working name. No final brand, logo or name until one is chosen.

This document is the single source of truth for *what* we build, *how* it is
structured, and *in which order*. The live checklist is in [TODO.md](./TODO.md).

---

## 1. Ground rules

1. **No fake features.** Every feature listed as "done" must actually work and be
   covered by a test. Anything that depends on an external account (Supabase
   project, Stripe keys, AI API keys) is written as real integration code, is
   switched off when the keys are missing, and says so in the UI.
2. **Non-destructive.** Originals (RAW, JPEG, DNG presets, imported XMP files) are
   never modified. All edits are parameters stored separately.
3. **Never silently drop preset settings.** Every imported Lightroom setting is
   kept verbatim, and every setting we cannot apply is reported.
4. **English code, small modules, clear names.** Each module has an `index.ts`
   public API; UI code never reaches into another module's internals.
5. **Review before push.** Every push to GitHub is preceded by an independent
   review by a separate agent session that reads the diff without my conclusions.

## 2. Product delivery: one codebase, all platforms

| Platform                     | Delivery                                                    |
| ---------------------------- | ----------------------------------------------------------- |
| Windows / macOS / Linux      | Installable Progressive Web App (PWA) in Chromium/Edge/Safari |
| iPhone / Android / tablets   | Same PWA, mobile layout (bottom nav, sheets, touch gestures) |
| Native shells (later)        | Tauri (desktop) / Capacitor (mobile) wrapping the same app  |

The editor runs **in the browser on the user's device** (WebGL2 + WebAssembly),
so RAW files never have to leave the device unless the user enables cloud sync.

## 3. Architecture

```
src/
  app/                    Next.js App Router pages (library, develop, presets, workflows, ai, export, account)
  components/             Shared UI (dark design system, sliders, panels, histogram, filmstrip)
  modules/
    catalog/              Local catalog (IndexedDB): photos, albums, collections, smart collections, ratings
    import/               File validation, duplicate detection, metadata, preview generation
    raw/                  LibRaw (WASM) decoder running in a Web Worker
    develop/              Edit model (settings schema), CPU reference math, WebGL2 render pipeline, histogram
    presets/              XMP / DNG / LRTemplate / ZIP parsers, Lightroom→internal converter, compatibility report
    workspaces/           Workspace layouts, panel registry, keyboard shortcuts
    workflows/            Workflow model, step registry, runner, import/export
    masking/              Mask model + rasterisers (brush, linear, radial, color/luminance range, AI masks)
    healing/              Spot heal / clone / content-aware fill (inpainting), red eye
    ai/                   On-device models (MediaPipe), optional cloud providers, consent tracking
    merge/                HDR (alignment, exposure fusion, deghost) and panorama stitching
    export/               JPEG/PNG/WebP/TIFF encoders, ICC profiles, metadata, watermark, batch queue
    sync/                 Sync engine (local-first, conflict detection), Supabase adapter
    billing/              Plans & entitlements, Stripe checkout + webhook handling
supabase/migrations/      PostgreSQL schema with Row Level Security
tests/e2e/                Playwright end-to-end tests (desktop + mobile viewports)
```

### 3.1 Key technology choices

| Concern           | Choice                                   | Why |
| ----------------- | ---------------------------------------- | --- |
| UI                | Next.js, React, TypeScript, Tailwind CSS | Requested stack |
| Local storage     | IndexedDB (`idb`)                        | Large blobs, offline-first |
| Image processing  | WebGL2 shaders + CPU reference in TS     | Real-time preview; CPU version is the test oracle |
| RAW decoding      | LibRaw via `libraw-wasm` (Web Worker)    | Real demosaicing for CR2/CR3/ARW/NEF/RAF/RW2/ORF/DNG |
| Metadata          | `exifr` + LibRaw metadata                | EXIF/XMP for JPEG, TIFF and RAW |
| XML / ZIP         | `fast-xml-parser`, `fflate`              | Work in browser and Node (tests) |
| AI (on device)    | MediaPipe Tasks Vision                   | Real segmentation/detection models, photos stay local |
| Backend           | Supabase (Postgres, Auth, Storage)       | Requested stack, RLS |
| Payments          | Stripe                                   | Requested stack |
| Tests             | Vitest (unit), Playwright (e2e), PGlite (SQL/RLS) | Real browser + real Postgres engine |

### 3.2 Internal edit format (`.pepedit` JSON, versioned)

```ts
interface EditDocument {
  format: "pep-edit";       // file signature
  version: 1;               // bumped with migrations
  photoId: string;
  settings: DevelopSettings; // all global sliders, curves, HSL, grading, detail, optics, geometry, crop
  masks: Mask[];             // local adjustments, each with its own DevelopSettings subset
  healing: HealSpot[];
  profile: ProfileRef;
  history: HistoryEntry[];
  snapshots: Snapshot[];
}
```

Develop settings use the same ranges as Lightroom's Process Version 2012+
(e.g. Exposure −5…+5 EV, Contrast −100…+100) so presets convert 1:1 wherever possible.

## 4. Phases (build order)

| Phase | Scope | Definition of done |
| ----- | ----- | ------------------ |
| 0 | Plan, repo scaffold, tooling, CI scripts | `npm run lint`, `typecheck`, `test`, `build` pass |
| 1 | Design system, Lightroom-like shell (top bar, left/right panels, filmstrip), mobile shell, library | Navigate library ↔ develop on desktop and mobile viewports |
| 2 | Import engine, RAW worker, metadata, previews | Real CR2/NEF (+CR3/ARW when samples available) decode in e2e test |
| 3 | Develop engine: Light, Color, Curves, HSL, Grading, Effects, Detail, Optics, Geometry, Crop, histogram | GL output matches CPU reference within tolerance |
| 4 | Presets: XMP, DNG, LRTemplate, ZIP import, converter, compatibility report, preset library | Import → preview → apply works; unsupported settings reported |
| 5 | Workspaces, panel customisation, shortcuts, workflow builder, automation | Create/save/duplicate/export workspaces and workflows |
| 6 | Masking, healing, batch/sync settings, history/snapshots/virtual copies, HDR, panorama | Each tool exercised by tests |
| 7 | AI Studio (on-device models + optional cloud providers), Creative Studio effects | Preview-before-apply, consent shown for cloud |
| 8 | Export studio, cloud sync, Supabase schema/RLS, subscriptions | Export formats verified by decoding output; RLS verified in PGlite |
| 9 | Performance, security review, colour consistency, mobile polish, full test pass | All acceptance criteria re-checked |

## 5. External dependencies that need the owner's accounts

These are built and tested with local stand-ins, and activated by environment variables:

- `NEXT_PUBLIC_SUPABASE_URL`, `NEXT_PUBLIC_SUPABASE_ANON_KEY` — cloud accounts and sync.
- `STRIPE_SECRET_KEY`, `STRIPE_WEBHOOK_SECRET`, price IDs — subscriptions.
- Cloud AI needs no server key: each user enters their own Anthropic API key in the app (kept on
  the device, never synced) and agrees to what is sent before anything is sent.
  Generative fill would need an image-generation provider; it is not built (see TODO, Phase 7).

## 6. Licensing notes

- LibRaw is dual-licensed LGPL-2.1 / CDDL-1.0. It is loaded as a separate WASM module,
  which keeps LGPL obligations satisfiable (users can replace the module). Documented in `docs/LICENSES.md`.
- MediaPipe models: Apache-2.0.
- No Adobe code, icons, logos or screen designs are copied. Lightroom preset *files* are
  read as data, which is an interoperability use.
