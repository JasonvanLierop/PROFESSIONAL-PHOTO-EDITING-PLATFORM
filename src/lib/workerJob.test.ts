import { afterEach, describe, expect, it, vi } from "vitest";
import { WorkerChannel } from "./workerJob";

/** A stand-in worker that answers each message after `delays[n]` ms (never when the delay is null). */
class FakeWorker {
  static created = 0;
  static terminated = 0;
  static delays: (number | null)[] = [];
  onmessage: ((e: MessageEvent) => void) | null = null;
  onerror: ((e: ErrorEvent) => void) | null = null;
  constructor() {
    FakeWorker.created++;
  }
  postMessage(data: unknown) {
    const delay = FakeWorker.delays.shift();
    if (delay === null || delay === undefined) return;
    setTimeout(() => this.onmessage?.({ data } as MessageEvent), delay);
  }
  terminate() {
    FakeWorker.terminated++;
  }
}

afterEach(() => vi.unstubAllGlobals());

describe("WorkerChannel", () => {
  it("times a request from when the worker receives it, and replaces a stalled worker", async () => {
    vi.stubGlobal("Worker", FakeWorker);
    FakeWorker.created = 0;
    FakeWorker.terminated = 0;
    // First request: 60 ms (within its 100 ms); second: queued behind it, then 60 ms — it would
    // time out if its clock started when it was queued. Third: never answered. Fourth: answered.
    FakeWorker.delays = [60, 60, null, 5];
    const channel = new WorkerChannel<string, string>(() => new FakeWorker() as unknown as Worker, (r) => r);
    const first = channel.run("a", [], undefined, 100);
    const second = channel.run("b", [], undefined, 100);
    const third = channel.run("c", [], undefined, 100);
    const fourth = channel.run("d", [], undefined, 100);
    await expect(first).resolves.toBe("a");
    await expect(second).resolves.toBe("b");
    await expect(third).rejects.toThrow("took longer than");
    await expect(fourth).resolves.toBe("d");
    expect(FakeWorker.terminated).toBe(1);
    expect(FakeWorker.created).toBe(2);
  });

  it("stops an idle worker after idleMs, and starts a new one for the next request", async () => {
    vi.stubGlobal("Worker", FakeWorker);
    FakeWorker.created = 0;
    FakeWorker.terminated = 0;
    FakeWorker.delays = [5, 5, 5];
    const channel = new WorkerChannel<string, string>(() => new FakeWorker() as unknown as Worker, (r) => r, 50);
    await expect(channel.run("a", [])).resolves.toBe("a");
    // A request within idleMs reuses the worker.
    await new Promise((r) => setTimeout(r, 20));
    await expect(channel.run("b", [])).resolves.toBe("b");
    expect(FakeWorker.terminated).toBe(0);
    await new Promise((r) => setTimeout(r, 80));
    expect(FakeWorker.terminated).toBe(1);
    await expect(channel.run("c", [])).resolves.toBe("c");
    expect(FakeWorker.created).toBe(2);
    channel.close();
  });
});
