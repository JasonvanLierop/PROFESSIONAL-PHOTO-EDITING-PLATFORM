import { mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { copyVendors, findVendorProblems, vendors } from "./vendor-files.mjs";

let base;

/** Creates every vendor source file (and package.json) in a scratch repository. */
function createSources() {
  for (const vendor of vendors) {
    for (const [from] of vendor.files) {
      mkdirSync(path.dirname(path.join(base, from)), { recursive: true });
      writeFileSync(path.join(base, from), `content of ${from}`);
    }
    mkdirSync(path.dirname(path.join(base, vendor.version)), { recursive: true });
    writeFileSync(path.join(base, vendor.version), JSON.stringify({ version: "9.9.9" }));
  }
}

beforeEach(() => {
  base = mkdtempSync(path.join(tmpdir(), "vendor-test-"));
});
afterEach(() => {
  rmSync(base, { recursive: true, force: true });
});

describe("copyVendors", () => {
  it("copies all files and reports versions (happy path)", () => {
    createSources();
    const copied = copyVendors(base);
    expect(copied.map((c) => c.name)).toEqual(vendors.map((v) => v.name));
    expect(copied.every((c) => c.version === "9.9.9")).toBe(true);
    expect(findVendorProblems(base)).toEqual([]);
    const lib = vendors[0];
    expect(readFileSync(path.join(base, lib.target, "worker.js"), "utf8")).toBe("content of node_modules/libraw-wasm/dist/worker.js");
  });

  it("replaces an old copy completely and leaves no temp folders", () => {
    createSources();
    mkdirSync(path.join(base, vendors[0].target), { recursive: true });
    writeFileSync(path.join(base, vendors[0].target, "stale.js"), "old");
    copyVendors(base);
    expect(readdirSync(path.join(base, vendors[0].target))).not.toContain("stale.js");
    expect(readdirSync(path.join(base, "public/vendor")).sort()).toEqual(["libraw", "mediapipe"]);
  });

  it("fails without touching the target when a source file is missing", () => {
    createSources();
    copyVendors(base);
    const before = readFileSync(path.join(base, vendors[0].target, "index.js"), "utf8");
    rmSync(path.join(base, "node_modules/libraw-wasm/dist/worker.js"));
    expect(() => copyVendors(base)).toThrow(/libraw-wasm: missing or empty source file\(s\): node_modules\/libraw-wasm\/dist\/worker.js/);
    // The previous, complete copy is still there; no empty folder, no temp folder.
    expect(readFileSync(path.join(base, vendors[0].target, "index.js"), "utf8")).toBe(before);
    expect(readdirSync(path.join(base, "public/vendor")).sort()).toEqual(["libraw", "mediapipe"]);
  });

  it("fails on an empty source file and creates no empty target", () => {
    createSources();
    writeFileSync(path.join(base, "node_modules/libraw-wasm/dist/libraw.wasm"), "");
    expect(() => copyVendors(base)).toThrow(/libraw.wasm/);
    expect(findVendorProblems(base)).toContain("public/vendor/libraw/index.js is missing");
  });

  it("fails when node_modules is absent altogether", () => {
    expect(() => copyVendors(base)).toThrow(/Run "npm install"/);
  });
});

describe("findVendorProblems", () => {
  it("reports every file when public/vendor does not exist", () => {
    const expected = vendors.reduce((n, v) => n + v.files.length, 0);
    expect(findVendorProblems(base)).toHaveLength(expected);
  });

  it("reports an empty folder (the original import bug) and empty files", () => {
    createSources();
    copyVendors(base);
    rmSync(path.join(base, "public/vendor/libraw"), { recursive: true });
    mkdirSync(path.join(base, "public/vendor/libraw"));
    writeFileSync(path.join(base, "public/vendor/mediapipe/NOTICE"), "");
    const problems = findVendorProblems(base);
    expect(problems).toContain("public/vendor/libraw/index.js is missing");
    expect(problems).toContain("public/vendor/libraw/worker.js is missing");
    expect(problems).toContain("public/vendor/mediapipe/NOTICE is empty");
    expect(problems.some((p) => p.includes("vision_wasm_internal"))).toBe(false);
  });
});
