/**
 * True in the installable app's build (Tauri; next.config.ts sets NEXT_PUBLIC_BUILD_TARGET=local):
 * everything runs on the device, so cloud sync, plans and cloud AI are left out. Read on each call
 * rather than at import so that tests can switch it; Next.js inlines the value in its builds.
 *
 * Code that must not be in the local bundle at all (the Supabase and Anthropic clients) compares
 * `process.env.NEXT_PUBLIC_BUILD_TARGET` itself instead of calling this: only a condition the
 * bundler sees in the same expression lets it drop the branch, and with it the library.
 * A dynamic import must sit inside the `if` block (`if (target !== "local") { await import(…) }`):
 * after an early `return` or `throw` Turbopack still bundles it.
 */
export function isLocalBuild(): boolean {
  return process.env.NEXT_PUBLIC_BUILD_TARGET === "local";
}
