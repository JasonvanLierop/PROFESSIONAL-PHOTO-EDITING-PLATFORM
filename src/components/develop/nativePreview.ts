import type { NativeEngine, NativePhoto, NativeRender, RgbaFrame } from "@/lib/nativeEngine";
import type { DevelopSettings } from "@/modules/develop";

/**
 * Develop's preview rendered by the Rust engine inside the app (see Viewport): the same engine
 * that exports RAW photos there, so the preview shows what an export will contain. Frames cross
 * the IPC as raw RGBA, so the engine renders no more pixels than the screen shows, and one frame
 * at a time (frames that would be stale are skipped). What it cannot render, the browser does.
 */

/** Largest factor the engine downscales by (MAX_DOWNSCALE in src-tauri/src/engine.rs). */
export const MAX_DOWNSCALE = 16;

/**
 * Whether a frame is rendered by the native engine: in the app (`engine`), when switched on, for
 * a photo the engine keeps (RAW photos), and without a mask overlay: the browser draws that, as
 * the colour pickers then read the photo without the overlay at once.
 */
export function rendersNatively(engine: NativeEngine | null, enabled: boolean, photo: NativePhoto | undefined, overlay: boolean): photo is NativePhoto {
  return !!engine && enabled && !!photo && !overlay;
}

/**
 * The whole factor the frame can be downscaled by and still have a pixel for every device pixel
 * it covers on screen. `out`: its size at the decoded preview's size; `shown`: its size on
 * screen in device pixels.
 */
export function previewDownscale(out: [number, number], shown: [number, number]): number {
  if (!(out[0] > 0 && out[1] > 0 && shown[0] > 0 && shown[1] > 0)) return 1;
  return Math.min(MAX_DOWNSCALE, Math.max(1, Math.floor(Math.min(out[0] / shown[0], out[1] / shown[1]))));
}

/** RGBA8 pixels of a frame on screen. */
export interface Pixels {
  data: Uint8ClampedArray;
  width: number;
  height: number;
}

/**
 * The colour at output pixel (x, y) of a frame that is `outWidth` pixels wide at the preview's
 * size, read from `pixels`, which may be that frame downscaled. Null outside the frame.
 */
export function sampleRgb(pixels: Pixels, x: number, y: number, outWidth: number): [number, number, number] | null {
  const scale = outWidth > 0 ? pixels.width / outWidth : 1;
  const px = Math.floor(x * scale);
  const py = Math.floor(y * scale);
  if (px < 0 || py < 0 || px >= pixels.width || py >= pixels.height) return null;
  const i = (py * pixels.width + px) * 4;
  return [pixels.data[i], pixels.data[i + 1], pixels.data[i + 2]];
}

/** One frame for the native engine, and what to do with the outcome. */
export interface NativeJob {
  photo: NativePhoto;
  settings: DevelopSettings;
  downscale: number;
  show(frame: RgbaFrame): void;
  /** Renders the frame in the browser instead: the engine cannot do a setting, or failed. */
  fallBack(): void;
}

/**
 * Renders jobs one at a time. A job requested while one renders replaces the job waiting, so a
 * slow frame never queues stale work: the newest settings are rendered next.
 */
export class NativePreview {
  private running = false;
  private waiting: NativeJob | null = null;
  /** Bumped by `cancel`: the answer to a job requested before is dropped. */
  private generation = 0;
  /** Why the last fallback happened, so each reason is logged once. */
  private lastReason = "";

  constructor(private readonly engine: Pick<NativeEngine, "render">) {}

  request(job: NativeJob): void {
    this.waiting = job;
    if (!this.running) void this.drain();
  }

  /** Drops the waiting job and the answer to the running one (another photo, unmounting). */
  cancel(): void {
    this.waiting = null;
    this.generation++;
  }

  private async drain(): Promise<void> {
    this.running = true;
    while (this.waiting) {
      const job = this.waiting;
      this.waiting = null;
      const generation = this.generation;
      let answer: NativeRender | Error;
      try {
        answer = await this.engine.render(job.photo, job.settings, job.downscale);
      } catch (error) {
        answer = error instanceof Error ? error : new Error(String(error));
      }
      if (generation !== this.generation) continue;
      try {
        if (!(answer instanceof Error) && "frame" in answer) {
          this.lastReason = "";
          job.show(answer.frame);
        } else {
          this.log(answer instanceof Error ? `failed: ${answer.message}` : `cannot do ${answer.unsupported.join(", ")} yet`);
          job.fallBack();
        }
      } catch (error) {
        // A drawing error must not stop later frames.
        console.error("Showing the preview failed:", error);
      }
    }
    this.running = false;
  }

  private log(reason: string): void {
    if (reason === this.lastReason) return;
    this.lastReason = reason;
    console.info(`Develop preview in the browser: the native engine ${reason}.`);
  }
}
