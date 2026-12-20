// Fails early, with a clear message, when the runtime files in public/vendor are missing.
// Without them RAW import breaks with only "Importing a module script failed" in the browser.
import { findVendorProblems } from "./vendor-files.mjs";

const problems = findVendorProblems();
if (problems.length) {
  console.error("Vendor files are missing, so RAW import and AI masks will not work:");
  for (const problem of problems) console.error(`  - ${problem}`);
  console.error('Fix: run "npm install" (or "node scripts/copy-vendor.mjs") and start again.');
  process.exit(1);
}
console.log("vendor files OK");
