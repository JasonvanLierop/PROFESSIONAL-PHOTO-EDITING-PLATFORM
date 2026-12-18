import { defineConfig, globalIgnores } from "eslint/config";
import nextVitals from "eslint-config-next/core-web-vitals";
import nextTs from "eslint-config-next/typescript";

const eslintConfig = defineConfig([
  ...nextVitals,
  ...nextTs,
  // The app's components, state and shared helpers use a module only through its index.ts.
  {
    files: ["src/components/**", "src/state/**", "src/lib/**"],
    rules: {
      "no-restricted-imports": [
        "error",
        { patterns: [{ group: ["@/modules/*/*", "**/modules/*/*"], message: "Import from the module's index (\"@/modules/<name>\") instead of its files." }] },
      ],
    },
  },
  // Override default ignores of eslint-config-next.
  globalIgnores([
    // Default ignores of eslint-config-next:
    ".next/**",
    "out/**",
    "build/**",
    "next-env.d.ts",
    // Third-party runtime files copied by scripts/copy-vendor.mjs.
    "public/vendor/**",
    // Rust build output (gigabytes, no JavaScript) and generated files of the Tauri app.
    "native/target/**",
    "src-tauri/target/**",
    "src-tauri/gen/**",
    // Agent worktrees: full copies of the repository, linted in their own checkout.
    ".claude/**",
  ]),
]);

export default eslintConfig;
