// Copies runtime files that must be served as-is (not bundled) into public/vendor.
// The file list and the reasons per package live in scripts/vendor-files.mjs.
import { copyVendors } from "./vendor-files.mjs";

try {
  for (const { name, version, target } of copyVendors()) console.log(`copied ${name} ${version} to ${target}`);
} catch (error) {
  console.error(`copy-vendor failed: ${error instanceof Error ? error.message : error}`);
  process.exit(1);
}
