#!/usr/bin/env bash
# Fuzzes pe-raw's decoders with cargo-fuzz (libFuzzer + AddressSanitizer). LibRaw is instrumented
# too (libraw-sys/build.rs), so memory errors inside it are found as well.
#
#   ./fuzz.sh seed                    # fills corpus/<target>/ (RAW samples: npm run fixtures)
#   ./fuzz.sh run <target> [seconds]  # default 1800 s, 2 processes; targets:
#       decode_raw        LibRaw's parsers (seeds: the samples' headers, seeds/raw), fast
#       decode_raw_large  LibRaw's decoders on real compressed data, slow
#       decode_image      JPEG, PNG and TIFF through the image crate
#
# Needs: rustup toolchain install nightly; cargo install cargo-fuzz; clang.
# Findings land in artifacts/<target>/. Reproduce one with `cargo +nightly fuzz run <target>
# <file>`, shrink it with `cargo +nightly fuzz tmin <target> <file>`, fix it, and add the small
# input as a regression test in crates/pe-raw/tests/hostile_files.rs.
set -euo pipefail
cd "$(dirname "$0")"
FIXTURES=../../tests/fixtures

seed() {
  mkdir -p corpus/decode_raw corpus/decode_raw_large corpus/decode_image
  # Cut samples: the first 64 or 256 KiB hold the headers (fast to parse); at 2 or 4 MiB the
  # real raw data starts, which the decoders then read until the cut.
  local file kib
  for file in "$FIXTURES"/raw/*; do
    [[ -f "$file" ]] || continue
    for kib in 64 256; do
      head -c $((kib * 1024)) "$file" > "corpus/decode_raw/$(basename "$file").$kib"
    done
    for kib in 2048 4096; do
      head -c $((kib * 1024)) "$file" > "corpus/decode_raw_large/$(basename "$file").$kib"
    done
  done
  # Tiny floating-point DNGs (deflate, as HDR merges write them; built like pe-raw's
  # tests/float_dng.rs): no sample uses that decoder.
  cp seeds/raw/* corpus/decode_raw/
  cp seeds/image/* "$FIXTURES"/images/*.jpg corpus/decode_image/
  ls corpus/*
}

run() {
  local target="${1:?target: decode_raw, decode_raw_large or decode_image}" seconds="${2:-1800}"
  mkdir -p "artifacts/$target"
  # libFuzzer cuts inputs to 1 MiB unless told otherwise; decode_raw_large's seeds are 4 MiB.
  local max_len=1048576
  [[ "$target" == decode_raw_large ]] && max_len=4194304
  # -malloc_limit_mb: the targets' limits allow at most 32 MP (decode_raw_large), so any single
  # allocation of 1 GB is one the limits did not bound. -fork keeps going after a finding.
  cargo +nightly fuzz run --sanitizer address "$target" "corpus/$target" -- \
    -fork="${FORKS:-2}" -ignore_crashes=1 -ignore_ooms=1 -ignore_timeouts=1 -max_len="$max_len" \
    -max_total_time="$seconds" -timeout=30 -rss_limit_mb=3072 -malloc_limit_mb=1024 \
    -artifact_prefix="artifacts/$target/"
}

case "${1:-}" in
  seed) seed ;;
  run) shift; run "$@" ;;
  *) sed -n '2,15p' "$0"; exit 2 ;;
esac
