import { afterEach, expect, it, vi } from "vitest";
import { forgetSystemDelay, readSystemDelayMs, restWebAudio, webAudioContext } from "./output-delay";

const made: Context[] = [];
class Context {
  state = "running"; baseLatency = 0.01; reads = 0;
  constructor() { made.push(this); }
  get outputLatency() { return ++this.reads > 2 ? 0.05 : 0; }
  resume = vi.fn(async () => { this.state = "running"; });
  suspend = vi.fn(async () => { this.state = "suspended"; });
  close = vi.fn(async () => { this.state = "closed"; });
}
afterEach(() => { vi.useRealTimers(); vi.unstubAllGlobals(); made.length = 0; forgetSystemDelay(); });

// A context left running keeps a silent stream open for as long as the app runs.
it("reads the system delay from a context of its own, closes it, and does not reopen it at every poll", async () => {
  vi.useFakeTimers(); vi.stubGlobal("AudioContext", Context);
  const first = readSystemDelayMs("speakers");
  await vi.advanceTimersByTimeAsync(500);
  expect(await first).toBe(60);
  expect(made.map(context => context.state)).toEqual(["closed"]);
  expect(await readSystemDelayMs("speakers")).toBe(60);
  expect(made).toHaveLength(1);
  const other = readSystemDelayMs("headphones");
  await vi.advanceTimersByTimeAsync(500);
  expect(await other).toBe(60);
  expect(made).toHaveLength(2);
});

it("suspends the shared context once unused, closes it later, and makes a new one for the next sound", async () => {
  vi.useFakeTimers(); vi.stubGlobal("AudioContext", Context);
  const first = webAudioContext() as unknown as Context;
  restWebAudio(1000);
  expect(first.state).toBe("suspended");
  // Used again before the pause is over: the same one, still open.
  expect(webAudioContext()).toBe(first);
  await vi.advanceTimersByTimeAsync(2000);
  expect(first.close).not.toHaveBeenCalled();
  restWebAudio(1000);
  await vi.advanceTimersByTimeAsync(1000);
  expect(first.state).toBe("closed");
  expect(webAudioContext()).not.toBe(first);
  restWebAudio(0); await vi.advanceTimersByTimeAsync(0);
});
