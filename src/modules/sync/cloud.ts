import { createClient, type SupabaseClient } from "@supabase/supabase-js";
import { isLocalBuild } from "@/lib/buildTarget";

/**
 * The Supabase project the app syncs with, from the build's environment. Without it the app
 * works as before, on this device only, and shows no cloud features. The installable app never
 * syncs (it is local-only): no account, plans or billing either, since those all need this.
 */
export interface CloudConfig {
  url: string;
  anonKey: string;
}

export function cloudConfig(): CloudConfig | null {
  if (isLocalBuild()) return null;
  // Written out in full: Next.js puts NEXT_PUBLIC_ values into the browser build only like this.
  const url = process.env.NEXT_PUBLIC_SUPABASE_URL;
  const anonKey = process.env.NEXT_PUBLIC_SUPABASE_ANON_KEY;
  return url && anonKey ? { url, anonKey } : null;
}

let client: SupabaseClient | null = null;

/** A request that gets no answer in this time fails (a sync must not hang on a dead connection). */
const REQUEST_TIMEOUT_MS = 60_000;

/** A signal that aborts when any of `signals` does (AbortSignal.any is newer than Safari 17.4). */
function anySignal(signals: AbortSignal[]): AbortSignal {
  if (typeof AbortSignal.any === "function") return AbortSignal.any(signals);
  const controller = new AbortController();
  for (const signal of signals) {
    if (signal.aborted) {
      controller.abort(signal.reason);
      break;
    }
    signal.addEventListener("abort", () => controller.abort(signal.reason), { once: true });
  }
  return controller.signal;
}

/** Files (an original can be hundreds of MB) get longer than other requests. */
const FILE_TIMEOUT_MS = 30 * 60_000;

const fetchWithTimeout: typeof fetch = (input, init) => {
  const url = typeof input === "string" ? input : input instanceof URL ? input.href : input.url;
  const timeout = AbortSignal.timeout(url.includes("/storage/v1/object/") ? FILE_TIMEOUT_MS : REQUEST_TIMEOUT_MS);
  const signal = init?.signal ? anySignal([init.signal, timeout]) : timeout;
  return fetch(input, { ...init, signal });
};

/** The app's Supabase client (one per page; it keeps the sign-in in local storage). */
export function cloudClient(): SupabaseClient | null {
  // Never in the installable app, which then leaves the Supabase library out (see isLocalBuild).
  if (process.env.NEXT_PUBLIC_BUILD_TARGET === "local") return null;
  const config = cloudConfig();
  if (!config) return null;
  client ??= createClient(config.url, config.anonKey, {
    auth: { persistSession: true, autoRefreshToken: true },
    global: { fetch: fetchWithTimeout },
  });
  return client;
}
