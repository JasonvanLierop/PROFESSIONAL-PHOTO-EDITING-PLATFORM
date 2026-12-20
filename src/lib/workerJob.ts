/**
 * Runs one job in a dedicated web worker and resolves with its single reply. `create` must
 * contain the literal `new Worker(new URL("./x.worker.ts", import.meta.url), …)` expression so
 * the bundler finds and bundles the worker. Aborting `signal` stops the worker and rejects with
 * the signal's reason. `fallback` runs the job inline where workers are unavailable.
 */
export function runInWorker<Request, Response>(
  create: () => Worker,
  request: Request,
  transfer: Transferable[],
  fallback: (request: Request) => Response,
  signal?: AbortSignal,
): Promise<Response> {
  if (typeof Worker === "undefined") return Promise.resolve(fallback(request));
  signal?.throwIfAborted();
  return new Promise((resolve, reject) => {
    const worker = create();
    const onAbort = () => {
      worker.terminate();
      reject(signal!.reason);
    };
    signal?.addEventListener("abort", onAbort, { once: true });
    const finish = (settle: () => void) => {
      signal?.removeEventListener("abort", onAbort);
      worker.terminate();
      settle();
    };
    worker.onmessage = (e: MessageEvent<Response>) => finish(() => resolve(e.data));
    worker.onerror = (e) => finish(() => reject(new Error(e.message || "The background task stopped unexpectedly.")));
    worker.postMessage(request, transfer);
  });
}

/**
 * A dedicated web worker that answers requests one at a time, each with a single reply, so a
 * series of jobs reuses one worker and only one job's input is in flight at once. `create` must
 * contain the literal `new Worker(new URL(…), …)` expression (see runInWorker). Where workers
 * are unavailable, requests run inline through `fallback`.
 */
export class WorkerChannel<Request, Response> {
  private worker: Worker | null = null;
  private queue: Promise<unknown> = Promise.resolve();
  /** Requests sent or queued and not yet settled. */
  private pending = 0;
  private idleTimer: ReturnType<typeof setTimeout> | undefined;

  /**
   * @param idleMs when set, the worker is stopped once it has had no request for this long, so
   *   what it loaded (models, WebAssembly memory) is given back; the next request starts a new one.
   */
  constructor(
    private readonly create: () => Worker,
    private readonly fallback: (request: Request) => Response,
    private readonly idleMs?: number,
  ) {}

  /**
   * Sends `request` after the requests before it are answered. Aborting `signal` stops the
   * worker. With `timeoutMs`, a request the worker has not answered that long after receiving it
   * stops the worker and rejects (the next request starts a new one).
   */
  run(request: Request, transfer: Transferable[], signal?: AbortSignal, timeoutMs?: number): Promise<Response> {
    clearTimeout(this.idleTimer);
    this.pending++;
    const job = this.queue.then(() => this.send(request, transfer, signal, timeoutMs));
    this.queue = job.catch(() => undefined);
    void job.then(
      () => this.settled(),
      () => this.settled(),
    );
    return job;
  }

  private settled(): void {
    this.pending--;
    if (this.pending === 0 && this.idleMs !== undefined) this.idleTimer = setTimeout(() => this.close(), this.idleMs);
  }

  /** Stops the worker (a later request starts a new one). */
  close(): void {
    clearTimeout(this.idleTimer);
    this.worker?.terminate();
    this.worker = null;
  }

  private send(request: Request, transfer: Transferable[], signal?: AbortSignal, timeoutMs?: number): Promise<Response> {
    signal?.throwIfAborted();
    if (typeof Worker === "undefined") return Promise.resolve(this.fallback(request));
    const worker = (this.worker ??= this.create());
    return new Promise((resolve, reject) => {
      const timer =
        timeoutMs === undefined
          ? undefined
          : setTimeout(() => {
              settle();
              this.close();
              reject(new Error(`The background task took longer than ${Math.round(timeoutMs / 1000)} s and was stopped.`));
            }, timeoutMs);
      const settle = () => {
        clearTimeout(timer);
        signal?.removeEventListener("abort", onAbort);
        worker.onmessage = null;
        worker.onerror = null;
      };
      const onAbort = () => {
        settle();
        this.close();
        reject(signal!.reason);
      };
      signal?.addEventListener("abort", onAbort, { once: true });
      worker.onmessage = (e: MessageEvent<Response>) => {
        settle();
        resolve(e.data);
      };
      worker.onerror = (e) => {
        settle();
        this.close();
        reject(new Error(e.message || "The background task stopped unexpectedly."));
      };
      worker.postMessage(request, transfer);
    });
  }
}
