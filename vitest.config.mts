import { defineConfig } from "vitest/config";
import { sep } from "node:path";
import { fileURLToPath } from "node:url";

const fromRoot = (path: string) => fileURLToPath(new URL(path, import.meta.url));

/** Large folders inside the repository that hold no tests: Rust build output and agent worktrees. */
const notWatched = ["native/target", "src-tauri/target", ".claude"].map(fromRoot);

export default defineConfig({
  resolve: {
    alias: { "@": fromRoot("./src") },
  },
  // Watch mode would otherwise put a file watcher on every folder of the Rust build output.
  server: {
    watch: { ignored: (path: string) => notWatched.some((dir) => path === dir || path.startsWith(dir + sep)) },
  },
  test: {
    include: ["src/**/*.test.ts", "supabase/**/*.test.ts", "scripts/**/*.test.mjs"],
    environment: "node",
  },
});
