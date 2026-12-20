// Runtime files that must be served as-is (not bundled) from public/vendor.
// Shared by copy-vendor.mjs (copies them) and verify-vendor.mjs (checks they are there).
import { cpSync, mkdirSync, mkdtempSync, readFileSync, renameSync, rmSync, statSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

export const root = fileURLToPath(new URL("..", import.meta.url));

/**
 * One entry per vendor package: the folder its files go to and, per file, the source path
 * (relative to the repository root) and the file name in the target folder.
 * `version` points at the package.json whose version is logged after copying.
 */
export const vendors = [
  {
    // LibRaw (WebAssembly): its Emscripten worker starts workers of itself, a cyclic worker
    // graph that the production bundler cannot chunk. The browser loads it directly from
    // /vendor/libraw/ instead (see src/modules/raw/rawDecoder.ts).
    name: "libraw-wasm",
    target: "public/vendor/libraw",
    version: "node_modules/libraw-wasm/package.json",
    files: [
      ...["index.js", "worker.js", "libraw.js", "libraw.wasm"].map((f) => [`node_modules/libraw-wasm/dist/${f}`, f]),
      // LibRaw's licences travel with it (third_party/README.md).
      ...["COPYRIGHT", "LICENSE.LGPL", "LICENSE.CDDL"].map((f) => [`third_party/LibRaw/${f}`, f]),
    ],
  },
  {
    // MediaPipe Tasks Vision (WebAssembly): loaded at run time by the AI worker from
    // /vendor/mediapipe/ (see src/modules/ai/segment.worker.ts).
    name: "@mediapipe/tasks-vision",
    target: "public/vendor/mediapipe",
    version: "node_modules/@mediapipe/tasks-vision/package.json",
    files: [
      ...["vision_wasm_internal.js", "vision_wasm_internal.wasm"].map((f) => [`node_modules/@mediapipe/tasks-vision/wasm/${f}`, f]),
      ...["LICENSE", "NOTICE"].map((f) => [`node_modules/@mediapipe/tasks-vision/${f}`, f]),
    ],
  },
];

const isNonEmptyFile = (file) => {
  const stat = statSync(file, { throwIfNoEntry: false });
  return Boolean(stat?.isFile() && stat.size > 0);
};

/**
 * Copies every vendor package into place, all-or-nothing per package: the files go to a
 * temporary folder next to the target first, and only a complete copy replaces the old folder.
 * A failed copy therefore never leaves an empty or half-filled target behind.
 * Throws when a source file is missing or empty. Returns the copied packages and versions.
 */
export function copyVendors(base = root) {
  const copied = [];
  for (const vendor of vendors) {
    const missing = vendor.files.filter(([from]) => !isNonEmptyFile(path.join(base, from))).map(([from]) => from);
    if (missing.length) {
      throw new Error(`${vendor.name}: missing or empty source file(s): ${missing.join(", ")}. Run "npm install".`);
    }
    const target = path.join(base, vendor.target);
    mkdirSync(path.dirname(target), { recursive: true });
    const temp = mkdtempSync(`${target}.tmp-`);
    try {
      for (const [from, to] of vendor.files) cpSync(path.join(base, from), path.join(temp, to));
      rmSync(target, { recursive: true, force: true });
      renameSync(temp, target);
    } catch (error) {
      rmSync(temp, { recursive: true, force: true });
      throw error;
    }
    const { version } = JSON.parse(readFileSync(path.join(base, vendor.version), "utf8"));
    copied.push({ name: vendor.name, version, target: vendor.target });
  }
  return copied;
}

/** Lists vendor files that are missing or empty in public/vendor (an empty list: all good). */
export function findVendorProblems(base = root) {
  const problems = [];
  for (const vendor of vendors) {
    for (const [, to] of vendor.files) {
      const file = path.posix.join(vendor.target, to);
      const stat = statSync(path.join(base, file), { throwIfNoEntry: false });
      if (!stat?.isFile()) problems.push(`${file} is missing`);
      else if (stat.size === 0) problems.push(`${file} is empty`);
    }
  }
  return problems;
}
