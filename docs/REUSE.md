# Reuse research (T3)

What we take from others instead of building it ourselves, per area, with **verified licences**.
Researched 2026-12-16 for the native product (Rust core + Tauri 2 shell, see
[NATIVE_PLAN.md](NATIVE_PLAN.md) §10, milestones M1–M6 in [../native/PROGRESS.md](../native/PROGRESS.md)).

**How it was verified.** Crate licences, versions and dates come from the crates.io API
(`/api/v1/crates/<name>`, "updated" = last crates.io update). Project licences come from the
`LICENSE`/`COPYING` file in a fresh clone or from raw.githubusercontent.com. Model licences come from the
model's own repository (`LICENSE`, `LICENSE-WEIGHTS`, README licence section). **Hugging Face was
blocked** from this environment, so model cards there could not be read: those rows say so.
`github.com` web pages were blocked too (git clone worked).

**Licence rule used here** (the product licence is not decided, it may be closed but free):
- MIT / Apache-2.0 / BSD / ISC / Zlib / MPL-2.0 (file-level) / CC0: **use**.
- LGPL: only as a separate dynamic library we can ship replaceably. Rust crates link statically, so
  an LGPL *crate* (rawler, rawloader, lensfun-rs) is effectively **ideas only**.
- GPL / AGPL: **ideas only** (read the algorithm, write our own code, no copying or translating).
- Model weights: the **weights'** licence counts, not the code's. Non-commercial (NC) or
  "research only" weights are **excluded**, because the owner may sell or bundle the product later.

---

## 1. Complete open-source editors

| Project | Licence (verified) | Activity | Platforms | What is really in the code | Use for us |
|---|---|---|---|---|---|
| [LightCraft](https://github.com/storytold/lightcraft) | MIT OR Apache-2.0 (`LICENSE-MIT`, `LICENSE-APACHE`); `crates/segment` Apache-2.0 only (port of HF Transformers SAM 3) | Created Oct 2026, ~5,900 PRs by mid-Dec 2026, commits daily; heavily agent-written | macOS, Windows, Linux (egui), web (WASM). **No iOS/Android** | 29 crates, ~560 k lines: own pure-Rust RAW decoders + demosaic + highlight recovery + DCP colour model + DNG writer (`crates/raw`), scene-referred CPU pipeline + wgpu twin (`pipeline`, `gpu`), catalogue with op-log (`catalog`), EXIF/XMP/IPTC (`meta`), HDR/panorama merge (`merge`), lensfun-format loader (`lensdb`), film negative, faces (ONNX, own CPU executor), SAM 3 on candle | **Reuse candidate** (permissive). Its format code lives in [craft-libs](https://github.com/storytold/craft-libs) (MIT OR Apache-2.0): `craft-raw` (41 k lines, DNG read/write, CR2/CR3/NEF/ARW/RAF/ORF/RW2/PEF/SRW…, no `unsafe`, builds for wasm32), `craft-cms` (pure-Rust ICC v2/v4 incl. soft proofing), `craft-metadata` (EXIF/IPTC/XMP read+write+**merge**), `craft-gainmap`. Git-only dependencies (not on crates.io), very fast churn: pin by commit or vendor. |
| [RAWmakase](https://github.com/pch/rawmakase) | MIT (`LICENSE`) | Active daily (Dec 2026), v0.1.x | macOS (Apple Silicon), Linux, Windows (eframe/egui). **No mobile** | 32 crates, ~535 k lines. Has **dropped LibRaw and lcms2**: own pure-Rust decoders (`rawmakase-raw`), moxcms for ICC, rusqlite catalogue with Lightroom `.lrcat` import, XMP/Lightroom-settings interop (`rawmakase-interop`), HDR → float DNG, panorama, ONNX via `ort` (load-dynamic), Core ML on Apple, JPEG XL export via jixel | **Reuse candidate** (permissive) and the best **licence-hygiene reference**: [docs/dependencies.md](https://github.com/pch/rawmakase/blob/main/docs/dependencies.md) records each model's weight licence and training-data terms. Learn: Lightroom-parity notes, `.lrcat` import, model pinning by SHA-256, lensfun DB downloaded on request (CC-BY-SA-3.0) with own evaluator. |
| [RapidRAW](https://github.com/CyberTimon/RapidRAW) | **AGPL-3.0** (`LICENSE`) | Very active (merges daily) | Windows, macOS, Linux; Android project present (`src-tauri/gen/android`) | Tauri 2 + React + wgpu, same stack as ours. RAW via **rawler (LGPL-2.1)**, moxcms, ort; renders with a wgpu surface **under a transparent webview** (`render/gpu/display.rs`, `platform/wayland_subsurface.rs`, `macOSPrivateApi`); models: BiRefNet-lite, EfficientSAM3, SAM ViT-B, LaMa, NIND denoise, Depth Anything V2 S, CLIP, MediaPipe selfie | **Ideas only.** Study how it composites wgpu under the webview and its Tauri command layout. Never copy code. |
| [CalibRaw](https://github.com/Duecki1/CalibRaw) | **GPL-3.0** (`COPYING`) | Active (Dec 2026) | Linux, Windows, macOS, **Android** (egui `android-native-activity`) | Rust + egui + wgpu, rawler + LibRaw, ort with CoreML/XNNPACK, sidecar files | **Ideas only.** Evidence that Rust + wgpu + ort runs on Android. |
| [darktable](https://github.com/darktable-org/darktable) | GPL-3.0 (`LICENSE`) | Mature, active | Desktop | Reference algorithms: highlight reconstruction (inpaint opposed / guided laplacians), filmic/sigmoid, local laplacian local contrast, profiled denoise, diffuse-or-sharpen | **Ideas only** (papers + behaviour). |
| [RawTherapee](https://github.com/Beep6581/RawTherapee) | GPL-3.0 (`LICENSE`) | Mature, active | Desktop | Demosaic (AMaZE, RCD, LMMSE, dual-demosaic), capture sharpening, CIECAM | **Ideas only**; RCD and AMaZE are published algorithms we can re-implement from the papers. |
| [ART](https://github.com/artraweditor/ART) | GPL-3.0-or-later (`LICENSE.txt`) | Active (Dec 2026) | Desktop | RawTherapee fork, simpler UI, local editing with masks | **Ideas only** (UI simplification). |

---

## 2. Rust crates per area

"Use" = take the crate. "Own" = write it ourselves, with the reason. Milestone = where it is needed.

### RAW decoding and DNG

| Option | Licence | Latest / updated | Notes | Verdict | M |
|---|---|---|---|---|---|
| [rsraw-sys](https://crates.io/crates/rsraw-sys) (replaced by our `libraw-sys`, T6) | MIT wrapper; **bundles LibRaw 0.21.3** (LGPL-2.1 or CDDL-1.0) | 0.1.1 / 2026-03 | Compiles LibRaw **statically** from source (`build.rs`, `cc`). The crates.io "MIT" hides the LibRaw licence. LibRaw 0.21.3 is from Sep 2024: newer cameras missing | **Use now, under CDDL-1.0** (file-level copyleft allows static linking; ship LibRaw source + notices). Plan a fork/upgrade to current LibRaw for G4 | M2 |
| [craft-raw](https://github.com/storytold/craft-libs/tree/main/crates/raw) | MIT OR Apache-2.0 | git only, daily | Pure Rust, no `unsafe`, wasm-ready, DNG read **and write** | **Evaluate** as second decoder (iOS/Web builds without C++, DNG export); keep LibRaw for camera coverage | M2–M3 |
| [rawler / dnglab](https://github.com/dnglab/dnglab) | **LGPL-2.1-only** | 0.8.0 / 2026-08 | Good DNG writer, used by RapidRAW/CalibRaw | **Ideas only** (static LGPL) | – |
| [rawloader](https://crates.io/crates/rawloader) / imagepipe | **LGPL-2.1 / LGPL-3.0** | 2026-08 | | **Ideas only** | – |

### Catalogue (SQLite)

| Option | Licence | Latest / updated | Verdict | M |
|---|---|---|---|---|
| [rusqlite](https://crates.io/crates/rusqlite) + `bundled` | MIT (SQLite itself public domain) | 0.44.0 / 2026-12-10 | **Use.** Sync API fits a single-user local DB; `bundled` builds FTS5 + R-tree in (`libsqlite3-sys` `build.rs`: `-DSQLITE_ENABLE_FTS5`), same SQLite on all 4 platforms. Used by RAWmakase | M4 |
| [sqlx](https://crates.io/crates/sqlx) | MIT OR Apache-2.0 | 0.9.1 / 2026-11 | Skip: async + compile-time DB checks add weight without benefit here | – |
| [tauri-plugin-sql](https://crates.io/crates/tauri-plugin-sql) | Apache-2.0 OR MIT | 2.7.0 | **Avoid**: exposes raw SQL to the webview; keep the DB behind Rust commands | – |
| [sqlite-vec](https://crates.io/crates/sqlite-vec) | MIT/Apache-2.0 | 0.1.9 / 2026-05 | Use for CLIP vector search inside the same DB (pre-1.0; fallback: brute force over f16 vectors, fine to ~100 k photos) | M5 |

### XMP and EXIF metadata

| Option | Licence | Latest / updated | Notes | Verdict | M |
|---|---|---|---|---|---|
| [quick-xml](https://crates.io/crates/quick-xml) | MIT | 0.42.0 | Port of our `presets/xmp.ts` (Camera Raw settings) on top of it | **Use** for our own crs: read/write | M2/M4 |
| [craft-metadata](https://github.com/storytold/craft-libs/tree/main/crates/metadata) | MIT OR Apache-2.0 | git only | EXIF+IPTC+XMP read/write, `merge_xmp` keeps foreign properties byte-for-byte, extended XMP, JPEG/PNG/WebP/TIFF/CR3/JXL walkers | **Evaluate first** for sidecar merge (avoids writing a merger) | M4 |
| [xmp_toolkit](https://crates.io/crates/xmp_toolkit) | MIT OR Apache-2.0 (wraps Adobe XMP SDK, BSD-3) | 2.0.0 / 2026-12-14 | Full Adobe semantics; builds C++ (incl. iOS/Android via NDK per README) | Fallback if round-trip fidelity of third-party sidecars fails | M4 |
| [xmp-writer](https://crates.io/crates/xmp-writer) | MIT OR Apache-2.0 | 0.3.4 | Write-only | Not needed | – |
| [kamadak-exif](https://crates.io/crates/kamadak-exif) | BSD-2-Clause | 0.6.2 / 2026-11 | Mature EXIF reader (TIFF/JPEG/HEIF/PNG/WebP) | **Use** for reading | M2 |
| [nom-exif](https://crates.io/crates/nom-exif) | MIT (`LICENSE`; crates.io shows "non-standard" only because it uses `license-file`) | 3.8.0 / 2026-09 | EXIF + video metadata; CR3 support **unverified** | Alternative reader | – |
| [little_exif](https://crates.io/crates/little_exif) | MIT OR Apache-2.0 | 0.6.23 / 2026-01 | **Writes** EXIF into JPEG, PNG, TIFF, WebP, JXL, HEIF/AVIF (README) | **Use** for export metadata | M2 |
| [img-parts](https://crates.io/crates/img-parts) | MIT OR Apache-2.0 | 0.4.2 | Insert ICC/EXIF/XMP segments into JPEG/PNG/WebP | **Use** (replaces `export/containers.ts`) | M2 |
| [rexiv2](https://crates.io/crates/rexiv2) / gexiv2 | **GPL-3.0** | 2023 | Exiv2 bindings; stale | **Avoid** | – |

### Image codecs

| Format | Use | Licence | Notes | M |
|---|---|---|---|---|
| PNG, TIFF 8/16-bit/float | [image](https://crates.io/crates/image) 0.25 (in use) → [png](https://crates.io/crates/png), [tiff](https://crates.io/crates/tiff) | MIT OR Apache-2.0 / MIT | Replaces our `lib/tiff.ts`, `tiffWriter.ts`, PNG encoder | M2 |
| JPEG decode | [zune-jpeg](https://crates.io/crates/zune-jpeg) (already inside `image`) | MIT OR Apache-2.0 OR Zlib | | M2 |
| JPEG encode | [jpeg-encoder](https://crates.io/crates/jpeg-encoder) (default), [mozjpeg-rs](https://crates.io/crates/mozjpeg-rs) for smaller files | (MIT OR Apache-2.0) AND IJG / BSD-3-Clause | mozjpeg-rs is pure Rust (no mozjpeg-sys in its dependencies), very young (0.10, Dec 2026): benchmark before switching. `jpegli` crate is stale (2024) | M2 |
| WebP encode | libwebp via [libwebp-sys](https://crates.io/crates/libwebp-sys) (in use); decode [image-webp](https://crates.io/crates/image-webp) | BSD-3-Clause (+ WebM patent grant) / MIT; MIT OR Apache-2.0 | T29: image-webp's lossy encoder (no segments or RD optimisation, fixed loop filter) needed 1.6–1.9× the bytes of libwebp for the same SSIMULACRA2 on a real photo; libwebp with the browsers' settings gives the web app's exact bitstream | M2 |
| AVIF | encode [ravif](https://crates.io/crates/ravif) + rav1e; decode [rav1d](https://crates.io/crates/rav1d) (+ [yuv](https://crates.io/crates/yuv)) | BSD-3 / BSD-2 / BSD-2 / BSD-3 OR Apache | **Trap:** `zenavif` (used by RapidRAW) is **AGPL-3.0 or commercial** | M2+ |
| JPEG XL | decode [jxl-oxide](https://crates.io/crates/jxl-oxide) (or [jxl](https://crates.io/crates/jxl) = libjxl's Rust decoder, BSD-3); encode [jixel](https://crates.io/crates/jixel) | MIT OR Apache-2.0 / BSD-3 OR Apache-2.0 | **Traps:** `jpegxl-rs` is **GPL-3.0**; `jxl-encoder` is **AGPL-3.0 or commercial** | M2+ |
| HEIC/HEIF | Decode via the OS (ImageIO on Apple, Android `ImageDecoder`), fallback [heic-rs](https://crates.io/crates/heic-rs) | MIT OR Apache-2.0 | **Patent risk** (HEVC pools) is a legal question for the owner; libheif is LGPL; on Windows the HEVC codec extension is a paid Store item, which breaks "costs nothing" → pure-Rust fallback needed there. Export HEIC: not planned | M2+ |
| Gain-map HDR JPEG | [craft-gainmap](https://github.com/storytold/craft-libs/tree/main/crates/gainmap) | MIT OR Apache-2.0 | ISO 21496-1 / Apple / Adobe gain maps; evaluate when HDR export lands (G9) | later |

### Colour management and resampling

| Option | Licence | Latest / updated | Verdict | M |
|---|---|---|---|---|
| [moxcms](https://crates.io/crates/moxcms) | BSD-3-Clause OR Apache-2.0 | 0.9.3 / 2026-12-11 | **Use.** Pure Rust, fast, used by `image`, RapidRAW, RAWmakase. Builds **and encodes** profiles (`ColorProfile::encode`, `new_display_p3`, `new_bt2020`, `new_pro_photo_rgb`, `new_adobe_rgb`…) → replaces our `export/icc.ts` generator | M2 |
| [lcms2](https://crates.io/crates/lcms2) | MIT (Little CMS: MIT) | 6.3.0 | C dependency; keep only as a test oracle (RAWmakase measured moxcms against lcms 2.19) | tests |
| [qcms](https://crates.io/crates/qcms) | MIT | 0.3.0 / 2024-01 | Firefox's display-only CMS, no profile writing; skip | – |
| [craft-cms](https://github.com/storytold/craft-libs/tree/main/crates/cms) | MIT OR Apache-2.0 | git only | Soft proofing, gamut check, CMYK: evaluate for G9 print/proof | later |
| [fast_image_resize](https://crates.io/crates/fast_image_resize) | MIT OR Apache-2.0 | 6.2.0 / 2026-11 | **Use** for previews/thumbnails/export (SIMD, f32 supported); verify against `export/resize.ts` (Lanczos in linear light) with a golden test | M2 |
| Lens corrections | Own evaluator + [Lensfun](https://github.com/lensfun/lensfun) database downloaded on request | DB: CC-BY-SA-3.0; library: LGPL-3.0 | Same route as RAWmakase. **Trap:** `lensfun` crate (lensfun-rs) is **LGPL-3.0** | M3 |

### GPU

| Option | Licence | Verdict | M |
|---|---|---|---|
| [wgpu](https://crates.io/crates/wgpu) 31 (in use) | MIT OR Apache-2.0 | **Use** (Metal, Vulkan, DX12; also Android Vulkan, iOS Metal) | M2–M3 |
| Display under the Tauri webview | – | **Own**, following RapidRAW's *idea* (transparent webview, wgpu surface behind it, Wayland subsurface, `macOSPrivateApi`). Until then: render in Rust, send a small preview to the webview. Mobile feasibility of the under-webview surface is **unverified** | M2 |

### Local AI runtime

| Option | Licence | Latest / updated | Notes | Verdict | M |
|---|---|---|---|---|---|
| [ort](https://crates.io/crates/ort) + ONNX Runtime | MIT OR Apache-2.0; ONNX Runtime MIT (`LICENSE`, Microsoft) | 2.0.0-rc.15 / 2026-10 (ORT 1.31) | Execution providers in `ort-sys`: CoreML, DirectML, NNAPI, XNNPACK, QNN; iOS and Android targets present. Used by RapidRAW, RAWmakase, CalibRaw (Android) | **Use** (`load-dynamic` on desktop, static on iOS). Pin the release candidate exactly | M5 |
| [tract](https://crates.io/crates/tract-onnx) | MIT OR Apache-2.0 | 0.23.11 / 2026-11 | Pure Rust CPU, no GPU; small | Fallback (web/WASM, tiny models) | M5 |
| [candle](https://crates.io/crates/candle-core) | MIT OR Apache-2.0 | 0.11.1 | Model code must be ported to Rust (LightCraft did this for SAM 3) | Only if a model has no good ONNX export | – |
| [burn](https://crates.io/crates/burn) | MIT OR Apache-2.0 | 0.22.1 | wgpu backend is attractive but young for production inference | Watch | – |

Note (**unverified**, reported in RAWmakase's dependencies.md): Microsoft took down the GitHub
release archives of ONNX Runtime in Nov 2026; the NuGet package `Microsoft.ML.OnnxRuntime` carries the
same binaries. Our build scripts should pin binaries by SHA-256 from either source.

### AI models (weights licences)

| Task | Model | Weights licence | Source checked | Verdict |
|---|---|---|---|---|
| Click/box segmentation | **SAM 2.1** (hiera-tiny/small) | Apache-2.0 | [facebookresearch/sam2 LICENSE](https://github.com/facebookresearch/sam2); RAWmakase uses `onnx-community/sam2.1-hiera-small-ONNX` | **Use** (desktop) |
| | **EfficientSAM** / **MobileSAM** | Apache-2.0 | [EfficientSAM](https://github.com/yformer/EfficientSAM), [MobileSAM](https://github.com/ChaoningZhang/MobileSAM) `LICENSE` | **Use** (phones) |
| | SAM 3 | **SAM License** (custom, non-OSI) | [facebookresearch/sam3 LICENSE](https://github.com/facebookresearch/sam3) | **Avoid** unless the owner accepts its terms |
| Subject / background | **BiRefNet** (general-lite) | MIT (code repo; weights card on HF **unverified**) | [ZhengPeng7/BiRefNet](https://github.com/ZhengPeng7/BiRefNet) | **Use**, noting training data DIS5K is non-commercial (owner decision, as RAWmakase records) |
| | RMBG 1.4 / 2.0 / 3.0 (BRIA) | **CC BY-NC 4.0**, commercial needs paid agreement | [Bria-AI/RMBG-2.0 README](https://github.com/Bria-AI/RMBG-2.0) | **Avoid (licence trap)** |
| | MediaPipe selfie multiclass (in use) | Apache-2.0 | [LICENSES.md](LICENSES.md) | Keep (people, hair, skin, clothes) |
| Sky | UperNet ConvNeXt (ADE20K) | MIT (per RAWmakase; HF card **unverified**); ADE20K images non-commercial research | RAWmakase dependencies.md | Candidate; owner decision on training data |
| | SegFormer | **NVIDIA Source Code License: non-commercial** | [NVlabs/SegFormer LICENSE](https://github.com/NVlabs/SegFormer) | **Avoid** |
| Inpainting / object removal | **MI-GAN** | MIT (`LICENSE-WEIGHTS`) | [Picsart-AI-Research/MI-GAN](https://github.com/Picsart-AI-Research/MI-GAN) | **Use** (mobile-sized) |
| | LaMa | Apache-2.0 (repo; trained on Places2) | [advimman/lama](https://github.com/advimman/lama) | **Use** (desktop, higher quality) |
| Denoise (RAW) | RawNIND UtNet2 | GPL-3.0 **or** CC BY 4.0 (dual, per RAWmakase / author statement; repo `LICENSE` is GPL-3.0) | [trougnouf/rawnind_jddc](https://github.com/trougnouf/rawnind_jddc) | Use under **CC BY 4.0** with credit, once the author's dual licence is confirmed in writing by us |
| Denoise (RGB) | NAFNet / SCUNet | MIT / Apache-2.0 | [NAFNet](https://github.com/megvii-research/NAFNet), [SCUNet](https://github.com/cszn/SCUNet) | **Use** |
| Super-resolution | Real-ESRGAN | BSD-3-Clause | [xinntao/Real-ESRGAN](https://github.com/xinntao/Real-ESRGAN) | **Use** |
| Text search | OpenAI CLIP (ViT-B/32) | MIT | [openai/CLIP](https://github.com/openai/CLIP) | **Use** |
| | SigLIP | Apache-2.0 | [google-research/big_vision](https://github.com/google-research/big_vision) | **Use** (better quality; multilingual variants) |
| | MobileCLIP | **Apple ML Research Model TOU: research only** | [apple/ml-mobileclip LICENSE_MODELS](https://github.com/apple/ml-mobileclip) | **Avoid** |
| Faces | YuNet (detect) + SFace (embed) | MIT / Apache-2.0 (OpenCV Zoo) | [opencv_zoo YuNet LICENSE](https://github.com/opencv/opencv_zoo) | **Use** (also used by digiKam, RAWmakase) |
| | InsightFace / SCRFD / ArcFace packs | Code MIT; **models non-commercial research only** | [insightface README](https://github.com/deepinsight/insightface) | **Avoid** |
| Depth (lens blur) | Depth Anything V2 **Small** | Apache-2.0; Base/Large/Giant **CC-BY-NC-4.0** | [Depth-Anything-V2 README](https://github.com/DepthAnything/Depth-Anything-V2) | Small only |

Rule for M5: every model is downloaded on request (not in the app binary, keeps G13 < 50 MB),
pinned by SHA-256, with its licence and credit installed beside it; record weights licence **and**
training-data terms in [LICENSES.md](LICENSES.md) before adding a model.

### Peer-to-peer sync

| Option | Licence | Latest / updated | Verdict | M |
|---|---|---|---|---|
| [iroh](https://crates.io/crates/iroh) | MIT OR Apache-2.0 | 1.7.0 / 2026-12-10 | **Use** for transport: QUIC, end-to-end encrypted, hole punching, relay fallback ([README](https://raw.githubusercontent.com/n0-computer/iroh/main/README.md)). Public relays are run by n0 (free, but a third-party server): offer LAN-only by default (+ [mdns-sd](https://crates.io/crates/mdns-sd), Apache-2.0 OR MIT), relay opt-in or self-hosted. iOS/Android support **unverified** here | M6 |
| [libp2p](https://crates.io/crates/libp2p) | MIT | 0.57.1 | More moving parts than we need for "my own devices" | – |
| [automerge](https://crates.io/crates/automerge) / [yrs](https://crates.io/crates/yrs) / [loro](https://crates.io/crates/loro) | MIT / MIT / MIT | 0.12 / 0.28 / 1.21 | **Probably not needed**: our records are small documents and the TS sync engine already has per-record bases + three-way merge (`src/modules/sync/merge.ts`). Port that; revisit a CRDT (loro is most active) only for concurrent edits of one edit history | M6 |

### Tauri 2 plugins (all Apache-2.0 OR MIT)

| Plugin | Mobile | Verdict | M |
|---|---|---|---|
| [dialog](https://github.com/tauri-apps/plugins-workspace/tree/v2/plugins/dialog) 2.9 | Android + iOS ✅ | **Use** | M1 |
| [fs](https://github.com/tauri-apps/plugins-workspace/tree/v2/plugins/fs) 2.8 | Android + iOS ✅ per its own README (workspace table says "?"); scoped, Android content URIs and iOS sandbox limit paths | **Use**, but heavy file I/O goes through our Rust commands | M1 |
| [store](https://github.com/tauri-apps/plugins-workspace/tree/v2/plugins/store) 2.5 | ✅ | **Use** for settings only (catalogue = SQLite) | M1 |
| [os](https://github.com/tauri-apps/plugins-workspace/tree/v2/plugins/os) 2.4 | ✅ | Use if needed | M1 |
| updater | ❌ on mobile | Desktop only (stores update mobile) | later |
| Photo library access (PhotoKit / MediaStore) | no official plugin | **Own** small mobile plugin (Swift/Kotlin) | M1–M4 |

---

## 3. Summary per area (use X / write ourselves)

| Area | Decision | One-line reason | M |
|---|---|---|---|
| RAW decode | LibRaw via our `libraw-sys` (vendored snapshot, CDDL), evaluate craft-raw | Widest camera support today; pure-Rust path for iOS/web later | M2 |
| DNG write | craft-raw `dngwrite` (evaluate) else own | rawler is LGPL | M3 |
| Develop pipeline | **Own** (port of TS engine, golden-tested) | Our look must match the web app and Lightroom presets; no library does that | M3 |
| Catalogue | rusqlite bundled + FTS5 | Proven, local, same everywhere | M4 |
| XMP | quick-xml + ported TS mapping; craft-metadata for merge | Lightroom mapping is our own domain knowledge | M2/M4 |
| EXIF | kamadak-exif (read), little_exif + img-parts (write) | Mature, permissive | M2 |
| Codecs | image/png/tiff, jpeg-encoder, libwebp (encode), ravif/rav1d, jxl-oxide/jixel | Permissive, pure Rust except libwebp (C, the browsers' WebP encoder); avoid zenavif/jxl-encoder/jpegxl-rs | M2 |
| Colour | moxcms | Pure Rust, writes ICC profiles | M2 |
| Resize | fast_image_resize | SIMD, no reason to write our own | M2 |
| Lens | Own evaluator + Lensfun DB download | Library LGPL; DB CC-BY-SA | M3 |
| GPU | wgpu + own webview compositing | Already in use | M2 |
| AI runtime | ort (+ tract fallback) | Hardware EPs on all 4 platforms | M5 |
| AI models | SAM2.1/EfficientSAM, BiRefNet, MI-GAN/LaMa, NAFNet, Real-ESRGAN, CLIP/SigLIP, YuNet/SFace | Permissive weights; avoid RMBG, SegFormer, MobileCLIP, InsightFace, SAM 3, DA-V2 Base+ | M5 |
| Vector search | sqlite-vec or brute force | Stays in the one DB | M5 |
| Sync | iroh + ported TS merge engine | Encrypted P2P without our own server | M6 |
| Shell | Tauri 2 + dialog/fs/store; own photo-library plugin | Official plugins cover desktop + mobile | M1 |

---

## 4. Already in the TypeScript app: port, don't reinvent

| TS module | Action | Why |
|---|---|---|
| `develop/*`, `develop/pipeline/*` (colour science, curves, masks, retouch, creative, auto/suggestions) | **Port as-is** to `pe-develop` (in progress, golden tests) | Our own maths; equality with the web app is the spec |
| `presets/*` (`xmp.ts`, `convert.ts`, `lrtemplate.ts`, `dng.ts`, `values.ts`, `pepFormat.ts`) | **Port as-is** (XML parsing → quick-xml) | Lightroom-to-our-settings mapping exists nowhere else under a usable licence |
| `develop/editDocument.ts`, `.pepedit`, `.pepreset`, `.peworkflow` formats | **Port** (serde, same JSON) | Files must stay compatible (G8) |
| `hdr/*`, `panorama/*` | **Port**; compare with LightCraft `crates/merge` (MIT/Apache) before porting | Ours is tested; LightCraft's may be more complete |
| `sync/engine.ts`, `sync/merge.ts` | **Port** logic; replace Supabase side with iroh transport | Merge rules already tested |
| `catalog/*` (IndexedDB) | **Replace storage** with rusqlite; port `query.ts`/`keywords.ts` semantics | SQLite + FTS5 does search better |
| `raw/rawDecoder.ts` (libraw-wasm) | **Replace** with pe-raw (`libraw-sys`) | Native LibRaw, same settings |
| `import/metadata.ts`, `import/cr3.ts` (exifr) | **Replace** with kamadak-exif / nom-exif | Maintained crates |
| `export/icc.ts` | **Replace** with moxcms profile builders | Same profiles, less code |
| `export/resize.ts` | **Replace** with fast_image_resize (golden test vs TS output) | SIMD speed |
| `export/containers.ts`, `export/metadata.ts` | **Replace** with img-parts + little_exif | Segment/EXIF writing solved |
| `lib/tiff.ts`, `lib/tiffWriter.ts`, PNG encoder | **Replace** with tiff / png crates | Solved |
| `ai/*` (MediaPipe) | **Replace runtime** with ort; keep `refine.ts` (guided filter) logic as a port | Same models can run as ONNX |
| `workspace`, `shortcuts`, `workflow`, UI state | **Keep in TS** (runs in the Tauri webview) | UI layer is reused, not ported |
| `server/` (Stripe), Supabase cloud | **Drop** from the local product | "Nothing costs money", fully local |

---

## Not verified (could not check from here)

- Hugging Face model cards (host blocked): BiRefNet weights licence on HF, UperNet ConvNeXt card,
  SAM 2.1 ONNX export repo, RMBG HF metadata. Repository licences above were checked instead.
- iroh and craft-libs crates building for iOS/Android (no mobile toolchain run here).
- wgpu surface under a Tauri webview on Android/iOS.
- nom-exif CR3 support; mozjpeg-rs output quality vs. mozjpeg.
- The ONNX Runtime release-archive takedown (only reported by RAWmakase).
- HEVC/HEIC patent obligations (legal question for the owner).
