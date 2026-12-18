//! Compiles the vendored LibRaw (vendor/LibRaw) and src/shim.cpp into one static library.
//!
//! Built with zlib (deflate-compressed DNGs, from the libz-sys crate) and without the other
//! optional dependencies (libjpeg, LCMS, Adobe DNG SDK, RawSpeed): see README.md for what that
//! leaves out. Thread safety needs no flag: unless LIBRAW_NOTHREADS is defined, LibRaw keeps all
//! decoder state per processor, so separate processors may run on separate threads.

use std::path::{Path, PathBuf};

const LIBRAW: &str = "vendor/LibRaw";

fn main() {
    let mut sources = vec![PathBuf::from("src/shim.cpp")];
    collect_cpp(&Path::new(LIBRAW).join("src"), &mut sources);
    sources.sort();

    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap();
    let mut build = cc::Build::new();
    // LibRaw's own builds silence warnings too (-w, /W0); cc would show them all otherwise.
    build
        .cpp(true)
        .include(LIBRAW)
        .files(&sources)
        .warnings(false)
        .define("USE_ZLIB", None);
    // zlib.h: libz-sys passes the include directories of the zlib it built or found (a
    // comma-separated list). None on Android, where it links the system's zlib without looking:
    // the header is then in the NDK's sysroot.
    if let Ok(dirs) = std::env::var("DEP_Z_INCLUDE") {
        for dir in dirs.split(',') {
            build.include(dir);
        }
    }
    if target_os == "windows" {
        // Static library: no __declspec(dllimport) on the API. LibRaw uses winsock for ntohs etc.
        build.define("LIBRAW_NODLL", None);
        println!("cargo:rustc-link-lib=ws2_32");
    }
    if std::env::var_os("CARGO_CFG_FUZZING").is_some() {
        instrument_for_fuzzing(&mut build);
    }
    build.compile("raw");

    println!("cargo:rerun-if-changed={LIBRAW}");
    println!("cargo:rerun-if-changed=src/shim.cpp");
}

/// Under cargo-fuzz (`--cfg fuzzing`, see native/fuzz): instruments LibRaw like the Rust code,
/// with libFuzzer's coverage and the same sanitizer, so bugs inside LibRaw are found as well.
/// The flags need clang (`CXX` may name another clang).
fn instrument_for_fuzzing(build: &mut cc::Build) {
    if std::env::var_os("CXX").is_none() {
        build.compiler("clang++");
    }
    build.flag("-fsanitize=fuzzer-no-link").flag("-fno-omit-frame-pointer");
    // e.g. "address" for `cargo fuzz run --sanitizer address` (the default).
    if let Ok(sanitizers) = std::env::var("CARGO_CFG_SANITIZE") {
        for sanitizer in sanitizers.split(',') {
            build.flag(format!("-fsanitize={sanitizer}"));
        }
    }
}

fn collect_cpp(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display())) {
        let path = entry.unwrap().path();
        if path.is_dir() {
            collect_cpp(&path, out);
        } else if path.extension().is_some_and(|e| e == "cpp") {
            out.push(path);
        }
    }
}
