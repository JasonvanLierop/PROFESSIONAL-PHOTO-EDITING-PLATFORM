import { WorkerChannel } from "@/lib/workerJob";
import type { RgbaImage } from "./refine";
import type { AiPlane, AiPlaneLookup, SegmentRequest, SegmentResponse } from "./segmentTypes";
import { AI_TARGET_SOURCE, type AiSource, type AiTarget } from "./targets";

/**
 * Computed AI mask planes per photo, kept in memory for the last few photos. Each source (people
 * model, objects model, sky estimate) is computed once per photo, when a mask first needs one of
 * its targets; Develop renders without the mask meanwhile and export waits for it.
 */

interface Entry {
  planes: Map<AiTarget, AiPlane>;
  running: Map<AiSource, Promise<void>>;
  errors: Map<AiSource, string>;
}

let versionCounter = 0;

export class AiMaskCache {
  private readonly entries = new Map<string, Entry>();

  constructor(
    private readonly compute: (request: SegmentRequest) => Promise<SegmentResponse>,
    /** Photos whose planes are kept (photos with a computation running are kept as well). */
    private readonly capacity = 3,
  ) {}

  /** The planes computed so far for the photo `key`. */
  lookup(key: string): AiPlaneLookup {
    const entry = this.entries.get(key);
    return (target) => entry?.planes.get(target) ?? null;
  }

  /** Why a source needed for `targets` failed for this photo, or null. */
  error(key: string, targets: Iterable<AiTarget>): string | null {
    const entry = this.entries.get(key);
    if (!entry) return null;
    for (const t of targets) {
      const e = entry.errors.get(AI_TARGET_SOURCE[t]);
      if (e) return e;
    }
    return null;
  }

  /**
   * Computes the missing planes of `targets` for the photo `key` from `input` (called at most
   * once). Sources that failed before are only tried again with `retryFailed`; otherwise their
   * error is thrown at once. Rejects with the first failure. Aborting `options.signal` stops the
   * waiting, not the computation (other callers may share it); it still finishes and is kept.
   */
  async ensure(
    key: string,
    input: () => RgbaImage,
    targets: Iterable<AiTarget>,
    options: { retryFailed?: boolean; signal?: AbortSignal } = {},
  ): Promise<void> {
    options.signal?.throwIfAborted();
    const entry = this.entry(key);
    const sources = new Set<AiSource>();
    for (const t of targets) if (!entry.planes.has(t)) sources.add(AI_TARGET_SOURCE[t]);
    let image: RgbaImage | null = null;
    const jobs: Promise<void>[] = [];
    for (const source of sources) {
      const failed = entry.errors.get(source);
      if (failed !== undefined && !options.retryFailed) {
        jobs.push(Promise.reject(new Error(failed)));
        continue;
      }
      let job = entry.running.get(source);
      if (!job) {
        image ??= input();
        entry.errors.delete(source);
        // Each request gets its own copy: the worker takes ownership of the pixels.
        const request: SegmentRequest = { source, image: { ...image, data: image.data.slice() } };
        const width = image.width;
        const height = image.height;
        job = this.compute(request)
          .then((reply) => {
            if (!reply.ok) throw new Error(reply.error);
            for (const [target, data] of Object.entries(reply.planes) as [AiTarget, Float32Array][]) {
              if (data.length !== width * height) throw new Error("The AI worker returned a plane of the wrong size.");
              entry.planes.set(target, { plane: { width, height, data }, version: `ai:${key}:${target}:${++versionCounter}` });
            }
          })
          .catch((error: unknown) => {
            entry.errors.set(source, (error as Error).message || String(error));
            throw error;
          })
          .finally(() => entry.running.delete(source));
        entry.running.set(source, job);
      }
      jobs.push(job);
    }
    const all = Promise.all(jobs);
    const signal = options.signal;
    if (!signal) {
      await all;
      return;
    }
    all.catch(() => undefined); // a failure after the caller stopped waiting is stored, not thrown
    let onAbort = () => {};
    try {
      await Promise.race([all, new Promise<never>((_, reject) => signal.addEventListener("abort", (onAbort = () => reject(signal.reason)), { once: true }))]);
    } finally {
      signal.removeEventListener("abort", onAbort);
    }
  }

  /** Forgets everything (tests). */
  clear(): void {
    this.entries.clear();
  }

  private entry(key: string): Entry {
    let entry = this.entries.get(key);
    if (entry) {
      this.entries.delete(key); // most recently used last
    } else {
      entry = { planes: new Map(), running: new Map(), errors: new Map() };
    }
    this.entries.set(key, entry);
    // Oldest first; the requested entry and entries with a computation running stay, so no
    // result is stored where lookup() cannot find it.
    for (const [old, e] of this.entries) {
      if (this.entries.size <= this.capacity) break;
      if (old !== key && e.running.size === 0) this.entries.delete(old);
    }
    return entry;
  }
}

/**
 * The worker keeps its models and their WebAssembly memory (a few hundred MB) loaded between
 * requests; after this long without one it is stopped to give that memory back.
 */
const AI_IDLE_MS = 60_000;

const channel = new WorkerChannel<SegmentRequest, SegmentResponse>(
  () => new Worker(new URL("./segment.worker.ts", import.meta.url), { type: "module" }),
  () => ({ ok: false, error: "AI masks need web workers, which are not available here." }),
  AI_IDLE_MS,
);

/** A computation that takes longer (from when the worker receives it) is stopped: a stalled worker. */
const AI_TIMEOUT_MS = 120_000;

/** The app's AI mask planes (computed in a web worker). */
export const aiMasks = new AiMaskCache((request) => channel.run(request, [request.image.data.buffer], undefined, AI_TIMEOUT_MS));
