# Third-party licences

| Component | Licence | Use |
| --------- | ------- | --- |
| Next.js, React | MIT | Application framework |
| Tailwind CSS | MIT | Styling |
| LibRaw (via `libraw-wasm`) | LibRaw: LGPL-2.1 or CDDL-1.0 (texts in `third_party/LibRaw`, served with it); wrapper: ISC (stated in its package.json, no licence file published) | RAW decoding. Loaded as a separate WebAssembly module so it can be replaced, which satisfies LGPL relinking requirements. Commercial use is allowed under either licence. |
| fast-xml-parser | MIT | XMP parsing |
| fflate | MIT | ZIP reading/writing |
| exifr | MIT | EXIF/XMP metadata |
| idb | ISC | IndexedDB wrapper |
| MediaPipe Tasks Vision | Apache-2.0 | On-device AI runtime (WebAssembly, served from /vendor/mediapipe with its LICENSE and NOTICE). Its web runtime uploads usage metrics to Google (odml.pa.googleapis.com) every minute; the app's AI workers refuse every request to another origin (`src/modules/ai/ownOriginOnly.ts`) and the CSP forbids it, so nothing is sent |
| MediaPipe selfie multiclass segmentation model | Apache-2.0 (Google's model card, "Model Card Multiclass Segmentation", May 2023; it puts surveillance and identity recognition out of scope, which this app does not do) | AI selections of people (hair, skin, clothes) |
| EfficientNet-Lite0 classifier (MediaPipe build) | Apache-2.0 (the licence field of the model file's own metadata) | Content labels for search |
| EfficientDet-Lite0 detector (MediaPipe build) | Not stated in the file and no model card found; the checkpoints were published in google/automl, an Apache-2.0 repository. To be confirmed, see TODO | Content labels for search |
| DeepLab v3 segmentation model (MediaPipe build) | Not stated in the file and no model card found; DeepLab is published in tensorflow/models, an Apache-2.0 repository. To be confirmed, see TODO | AI selections of subjects other than people |
| Supabase JS | MIT | Cloud backend client |
| Stripe Node | MIT | Payments |
| Anthropic TypeScript SDK (`@anthropic-ai/sdk`) | Apache-2.0 (its package.json and LICENSE) | Opt-in cloud AI suggestions (title, caption, keywords) with the user's own API key; loaded only when suggestions are requested |
| Tauri 2 (`tauri`, `tauri-build`, `@tauri-apps/cli`, `@tauri-apps/api` for calling the app from the page; `tauri-driver` for the smoke test) | MIT or Apache-2.0 | Installable app shell (`src-tauri`); its Rust dependencies (Linux, checked with `cargo metadata`) are permissive (MIT, Apache-2.0, BSD, ISC, Zlib, Unicode-3.0), plus five MPL-2.0 crates (`cssparser`, `cssparser-macros`, `selectors`, `dtoa-short`, `option-ext`): file-level copyleft, which only matters if those files are modified |
| base64 0.23 (already a dependency of Tauri's) | MIT or Apache-2.0 (its `LICENSE-MIT`, `LICENSE-APACHE`, checked 2026-12) | Installable app: photos sent as base64 where the web view cannot send raw bytes (Android, `src-tauri/src/upload.rs`) |
| Android project (`src-tauri/gen/android`, generated from the Tauri CLI's template) with the Gradle wrapper (`gradle-wrapper.jar`, checked in CI against Gradle's published checksums) | Template: MIT or Apache-2.0 (Tauri); Gradle wrapper: Apache-2.0 | Android build. Gradle fetches the Android Gradle plugin, Kotlin and the AndroidX/Material libraries the template lists (all Apache-2.0) when it builds |

### Native core (`native/`)

| Component | Licence | Use |
| --------- | ------- | --- |
| LibRaw 0.23.0-Snapshot202611 (vendored in `native/crates/libraw-sys/vendor/LibRaw`, compiled into the binary) | LGPL-2.1 or CDDL-1.0; used under **CDDL-1.0** because it is linked statically. The unmodified source and its licence texts (`COPYRIGHT`, `LICENSE.CDDL`, `LICENSE.LGPL`) sit in that folder; ship them (or a link to them) with every build; the app's About dialog names the licence and where the source is | RAW decoding |
| libraw-sys (`native/crates/libraw-sys`) | Ours (project licence); contains no LibRaw code beyond calls to its API | Builds LibRaw with `cc`, minimal hand-written bindings |
| zlib 1.4 (bundled in the `libz-sys` 1.1 crate and compiled into the binary; on Android the system's `libz.so` is used instead) | zlib licence (permissive: no notice is required in binaries, an acknowledgment is appreciated; altered sources must be marked as such). `libz-sys` and its build helpers `pkg-config`, `vcpkg`: MIT or Apache-2.0 | Deflate-compressed (floating-point, HDR and panorama) DNGs: LibRaw's `USE_ZLIB` |
| wgpu, bytemuck, pollster, serde, serde_json, image | MIT or Apache-2.0 | GPU renderer, data, image decoding |
| fdlibm's sine and cosine (`__kernel_sin`, `__kernel_cos`, `__ieee754_rem_pio2`), translated in `native/crates/pe-develop/src/js_math.rs` | Sun Microsystems' fdlibm notice: use, copy, modification and distribution freely granted, provided the notice is preserved (it is, in that file) | `Math.cos`/`Math.sin` exactly as the web app computes them (V8 uses fdlibm), for the retouch heal border |
| UniFFI | MPL-2.0 (file-level copyleft: unmodified use is fine) | Swift/Kotlin bindings |
| fast_image_resize 6.2, png 0.18 | MIT or Apache-2.0 (crates.io, checked 2026-12) | Export (`pe-export`): Lanczos resize, PNG encoding |
| libwebp 1.6.0 (vendored in the `libwebp-sys` 0.14 crate, compiled into the binary) | libwebp: BSD-3-Clause plus the WebM Project's patent grant (its `COPYING` and `PATENTS`); `libwebp-sys`: MIT. Binaries must reproduce libwebp's copyright notice and licence in their documentation (the app's licence page) | Export: WebP encoding, the encoder the browsers use |
| tiff 0.11 | MIT | Export: TIFF encoding, EXIF blocks |
| jpeg-encoder 0.7 | (MIT or Apache-2.0) and IJG for the parts derived from libjpeg (its `LICENSE-IJG`): the app must say "this software is based in part on the work of the Independent JPEG Group"; its About dialog does (`src/components/shell/AboutButton.tsx`, installable app only) | Export: JPEG encoding |
| moxcms 0.9 | BSD-3-Clause or Apache-2.0 | Export: ICC profiles (sRGB, Display P3, Adobe RGB compatible) |
| kamadak-exif 0.6 (with mutate_once 0.1) | BSD-2-Clause | Tests only: reading back exported EXIF |
| flate2 1.1 (with miniz_oxide: MIT, Zlib or Apache-2.0) | MIT or Apache-2.0 | Tests only (pe-raw): writing deflate-compressed DNGs. Also used inside the png and tiff crates |
| libfuzzer-sys 0.4 (with arbitrary 1.5) | libfuzzer-sys: (MIT or Apache-2.0) and NCSA for the bundled libFuzzer (LLVM); arbitrary: MIT or Apache-2.0 | Fuzzing only (`native/fuzz`, its own workspace): never part of a build that ships |
| image-webp 0.2 (through `image`) | MIT or Apache-2.0 | Tests only: decoding exported WebP |
| SQLite 3.55.0 (bundled in the `libsqlite3-sys` 0.41 crate and compiled into the binary) | Public domain (the "blessing" in its source; no notice required) | The photo catalogue (`pe-catalog`), with its FTS5 full-text index |
| rusqlite 0.44, libsqlite3-sys 0.41 | MIT | SQLite bindings (catalogue) |
| hashlink 0.12, fallible-iterator 0.3, fallible-streaming-iterator 0.1 (through rusqlite) | MIT or Apache-2.0 | Statement cache, row iterators |
| blake3 1.8 (built with its `pure` feature: Rust only, no C or assembly) | CC0-1.0 or Apache-2.0 or Apache-2.0 WITH LLVM-exception | Content hashes of originals and sidecars (catalogue) |
| constant_time_eq 0.6, cpufeatures 0.3 (through blake3) | constant_time_eq: CC0-1.0 or MIT-0 or Apache-2.0; cpufeatures: MIT or Apache-2.0 | Hash comparison, CPU feature detection |

### Reuse rules (see [REUSE.md](REUSE.md))

- GPL/AGPL code (RapidRAW, darktable, RawTherapee, ART, CalibRaw) and statically linked LGPL crates
  (rawler/dnglab, rawloader, imagepipe, lensfun-rs): ideas only, no code.
- AI model weights must have a licence that allows free redistribution in a free product. Not
  allowed: RMBG (CC BY-NC), SegFormer (NVIDIA non-commercial), MobileCLIP (research only),
  InsightFace/SCRFD, Depth Anything V2 Base/Large. Record each model's weights licence *and*
  training-data notes here before shipping it.
- HEIC/HEVC: no OS codec that costs money (Windows Store add-on); use a free decoder.

The four AI models are published by Google in MediaPipe's model storage. They are downloaded at build
time by `scripts/fetch-models.mjs` (each checked by its SHA-256) and are not committed; the
Apache-2.0 text is served with them (`/models/LICENSE`).

## Test fixtures

RAW sample files are downloaded by `npm run fixtures` and are not committed:

- Canon EOS 5D Mark II CR2, Nikon NEF — from the `rawpy` project test folder (MIT).
- Sony ARW — from the `LibRaw-Wasm` project (ISC).
- Canon EOS M50 CR3 (RAW and C-RAW) — from the `canon_cr3` format documentation project.
- `tests/fixtures/ai/portrait.jpg` — a MediaPipe test image from its asset storage: an official US government portrait (public domain).

Lightroom preset fixtures in `tests/fixtures/presets` were written for this project following the
published XMP / Camera Raw Settings structure; they contain no third-party preset content.

## Trademarks

Adobe, Lightroom and Camera Raw are trademarks of Adobe. This project reads Lightroom preset files
for interoperability only and contains no Adobe code, icons or designs.
