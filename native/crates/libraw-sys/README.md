# libraw-sys

Builds [LibRaw](https://github.com/LibRaw/LibRaw) from the sources in `vendor/LibRaw` into a
static library and declares the part of its C API that `pe-raw` uses.

## Vendored version

| | |
|---|---|
| Version | LibRaw **0.23.0-Snapshot202611** (`libraw_version()`) |
| Upstream | `master` at commit `81b02b2d1a20fccdf6cc957fe4a689671be37554` (2026-12-15) |
| SHA-256 | `e2f80fce38b3f0a0f776eebc80ad83ad4df260668b8ea6b705dbcc3e1143150f` of `git archive --format=tar --prefix=LibRaw/ 81b02b2d` |
| Licence | LGPL-2.1 or CDDL-1.0, at the user's choice. We link statically and use it under **CDDL-1.0**: see `vendor/LibRaw/COPYRIGHT`, `LICENSE.CDDL`, `LICENSE.LGPL` and [docs/LICENSES.md](../../../docs/LICENSES.md) |

Why a snapshot and not the newest release (0.22.3, 2026-10-24): LibRaw adds cameras in its
snapshots; the 0.22 releases only take bug fixes. Snapshot 202611 adds, among others, the Canon EOS
R6 Mark III, Nikon Z5 II / ZR and HE/HE* files (Z6 III, Z8, Z9, Zf), Sony A7 V / A7R VI, Fujifilm
X-E5 / X-T30 III and Ricoh GR IV (see upstream `Changelog.txt`). The commit is the snapshot plus
the memory-safety fixes made since (CR3, CRX, DNG, Nikon HE, EXIF parsers).

Only what the build needs is kept: `libraw/*.h`, `internal/*.h`, the library sources that
upstream's `Makefile.am` lists, and the licence files. Nothing is changed.

## Updating

```bash
./update-libraw.sh <commit-or-tag>   # replaces vendor/LibRaw, prints commit + SHA-256
```

Then update the table above, run the RAW tests (`cargo test --release -p pe-raw`, fixtures from
`scripts/fetch-fixtures.sh`), and compare decodes against the previous version. If the C API
changed, check `src/lib.rs` and `src/shim.cpp` against `vendor/LibRaw/libraw/libraw.h`.

## Build options

Built with the `cc` crate for every target (Linux, macOS, Windows MSVC and GNU, iOS, Android); no
libclang, CMake or system LibRaw is needed. Defines:

- none for threads: without `LIBRAW_NOTHREADS`, LibRaw keeps decoder state per processor, so one
  processor per thread is safe. No OpenMP.
- `USE_ZLIB`: deflate-compressed DNGs (see below). zlib comes from the
  [`libz-sys`](https://crates.io/crates/libz-sys) crate with its `static` feature, which builds
  the zlib sources it bundles with `cc` as well, and passes the header's folder to `build.rs`
  (`DEP_Z_INCLUDE`). Its symbols are hidden (`-fvisibility=hidden`), so they cannot clash with a
  system zlib that other libraries of the app load. Two exceptions, both decided by libz-sys:
  on Android it links the system's `libz.so` (part of the NDK and of every Android release; the
  header is in the NDK's sysroot), and on Windows it takes vcpkg's zlib if vcpkg is set up
  (`VCPKG_ROOT` or `vcpkg integrate install`) and has zlib installed (`VCPKGRS_DISABLE=1` turns
  this off); CI's runners have neither, so there it builds its own.
- Windows: `LIBRAW_NODLL` (static library) and `ws2_32` for winsock's byte-order functions.
- Fuzzing only (`--cfg fuzzing`, set by cargo-fuzz in `native/fuzz`): compiled with clang,
  `-fsanitize=fuzzer-no-link` and the Rust code's sanitizer, so libFuzzer sees LibRaw's coverage
  and AddressSanitizer checks LibRaw's memory accesses too. zlib itself is not instrumented
  (libz-sys compiles it with its own flags); it is fuzzed upstream (OSS-Fuzz). LibRaw's code that
  sizes zlib's buffers is.

C++ runtime: `cc` links libc++ on Apple targets, libstdc++ on Linux and MinGW, the MSVC runtime
on MSVC, and **`libc++_shared`** on Android, so the Android app must bundle `libc++_shared.so`
(the NDK and Tauri's Android build do this), or build with `CXXSTDLIB=c++_static`.

| Target | Status (2026-12-18, with zlib) |
|---|---|
| x86_64 Linux | built and tested (all pe-raw tests, five RAW fixtures, deflate DNGs) |
| x86_64 Windows GNU (MinGW-w64) | cross-built and linked (pe-raw's test executables, zlib static: no zlib DLL imported); not run (Wine does not start in our sandbox) |
| aarch64 macOS | LibRaw + shim + zlib compile (zig's macOS headers and libc++); not linked or run |
| 32-bit ARM Linux (musl) | compiles, including the layout assertions on a 32-bit target |
| Windows MSVC, iOS, Android | not built here (no MSVC/Windows SDK, Xcode or NDK); CI builds them: native-windows (MSVC, on push), app-android (NDK, on push), native-macos and app-apple (macOS and iOS, manual). Nothing MSVC-specific is in our build: no GCC-only flags, `cc` passes `/EHsc` and `/W0`, and upstream LibRaw ships its own MSVC build files |

Left out on purpose (each needs another C library and is not needed for camera RAW files):

| Option | What it would add |
|---|---|
| `USE_JPEG` | Lossy (JPEG) DNG, as written by "lossy compressed DNG" exports |
| `USE_DNGSDK` | JPEG XL DNG (DNG 1.7) via the Adobe DNG SDK |
| `USE_LCMS` | Output to an embedded camera ICC profile (we convert colour ourselves) |
| `USE_X3FTOOLS`, `USE_6BY9RPI`, RawSpeed, GoPro SDK | Sigma X3F, Raspberry Pi raw, alternative decoders, GoPro |

Apart from zlib this matches the previous `rsraw-sys` build, so no file that decoded before stops
decoding.

### Deflate-compressed DNGs

LibRaw needs zlib for one decoder only, `deflate_dng_load_raw` (`src/decoders/fp_dng.cpp`).
Without zlib it is a stub that throws, so such files opened but failed in `unpack` with
`LIBRAW_DATA_ERROR` ("Corrupted data or unexpected EOF"): an error, never wrong pixels.

What it decodes: DNGs with compression 8 (deflate) and floating-point samples of 16, 24 or 32
bits, with the floating-point predictor 3, 34894 or 34895, in strips or tiles, as a Bayer
sensor (one sample) or linear RGB/RGBA (three or four). These are the HDR and panorama merges
of Lightroom, Camera Raw and HDRMerge. Not decoded, with or without zlib: deflate with integer
samples (8-bit files are refused when opened, 16-bit ones fail in `unpack`) and JPEG XL DNGs
(DNG 1.7, would need the Adobe DNG SDK). Camera and phone DNGs are normally uncompressed or
lossless JPEG, which decode without zlib, or JPEG XL in recent phones.

How LibRaw maps the floats: before demosaicing it converts them to 14-bit integers
(`convertFloatToInt`), scaling so that the larger of the white level and the brightest sample
becomes white. HDR highlights above the white level are therefore kept, but the whole image
comes out darker by as many stops as they reach above it, and very wide merges lose precision in
the deepest shadows. pe-raw's tests (`tests/float_dng.rs`) pin this behaviour.

Notes for upstream (`deflate_dng_load_raw`, found while testing; memory-safe, but wrong pixels):

- A predictor other than 34894/34895, e.g. 1 (none), is decoded as predictor 3.
- `uncompress`'s output length is not checked: a valid stream holding less than a tile leaves
  the previous tile's pixels in its place.
- A floating-point DNG without a `WhiteLevel` tag gets the integer default `2^bits − 1`, so 16-
  and 24-bit files decode almost black; the DNG specification's default for floating point
  is 1.0.

## Bindings

Hand-written in `src/lib.rs` (21 functions), not generated by bindgen. `libraw_data_t`
contains `long`, `time_t`, `FILE *` and other platform-dependent types, so one committed bindgen
file would be wrong on Windows or 32-bit Android, and generating per target needs libclang in every
cross build. Instead `libraw_data_t` is opaque; options without a C setter, image sizes and the
photo metadata go through `src/shim.cpp`, which uses plain C types only. The layouts that do cross
the boundary (`libraw_processed_image_t`, `pe_libraw_sizes`, `pe_libraw_photo_info`) are checked
at compile time in both the C++ (`static_assert`) and the Rust (`const` assertions) code.

The decoding steps are only declared as the shim's `pe_libraw_open_buffer`, `pe_libraw_unpack`,
`pe_libraw_dcraw_process` and `pe_libraw_dcraw_make_mem_image`, which catch every C++ exception
and return an error code: LibRaw's own `dcraw_process` lets `std::exception`s other than
`bad_alloc` through and `dcraw_make_mem_image` catches nothing, and an exception that unwinds into
Rust is undefined behaviour.

## Untrusted files

Every file is decoded natively, without the browser's sandbox, so `pe-raw` treats each one as
hostile (`pe-raw/src/limits.rs`). LibRaw's own guards (file size, `max_raw_memory_mb` for raw
buffers, 64k sides) stay on; on top of them `pe-raw` sets `max_raw_memory_mb` from its pixel
limit, checks the sizes the header claims after `open_buffer` (before `unpack` allocates) and the
output size after `dcraw_process` (before `dcraw_make_mem_image` allocates), and refuses files
claiming far more pixels than their bytes can hold: LibRaw fills missing data with zeros, so a
256 KB truncated ARW used to develop as a full 26 MP image.

`native/fuzz` fuzzes `open_buffer` → `unpack` → `dcraw_process` → `dcraw_make_mem_image` with
AddressSanitizer. First runs (2026-12-18, this snapshot, half size): 30 min on the parsers
(1.08 M inputs, 339 LibRaw functions incl. 33 `parse_*`) and 14 min on the decoders with 4 MiB
inputs (CRX, lossless JPEG, Nikon, Sony ARW2): no crashes, leaks, timeouts or excessive
allocations. With zlib (2026-12-18): 10 min seeded only with the floating-point DNGs in
`native/fuzz/seeds/raw` (1.3 M inputs, reaching 90 of `deflate_dng_load_raw`'s 196 edges and 61
of `uncompressed_fp_dng_load_raw`'s 130): no findings. Findings that are LibRaw bugs are written
up below for upstream.

Notes for upstream (code review, not reachable through `pe-raw`):

- C API (`src/libraw_c_api.cpp`): the entry points are not exception-safe. `dcraw_process`
  catches only `bad_alloc` and `LibRaw_exceptions`, `dcraw_make_mem_image` catches nothing, so
  any other exception unwinds into the C caller. Our shim catches everything instead.
- `LibRaw::dcraw_make_mem_image` (`src/postprocessing/mem_image.cpp`): `data_size` is `unsigned`,
  so it is truncated for images of 4 GiB or more; on 32-bit targets `sizeof(...) + ds` is also
  truncated when converted to `malloc`'s `size_t`, after which `copy_mem_image` writes `ds` bytes
  into the smaller block. Earlier allocations of the same size fail first in practice.
