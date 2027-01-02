// @vitest-environment jsdom
import { afterEach, expect, it, vi } from "vitest";
import { forgetSystemDelay, knownSystemDelayMs, readSystemDelayMs, restWebAudio, systemDelayMs, webAudioContext } from "./output-delay";

const made: Context[] = [];
class Context {
  state = "running"; baseLatency = 0.01; reads = 0;
  constructor() { made.push(this); }
  get outputLatency(): number { return ++this.reads > 2 ? 0.05 : 0; }
  resume = vi.fn(async () => { this.state = "running"; });
  suspend = vi.fn(async () => { this.state = "suspended"; });
  close = vi.fn(async () => { this.state = "closed"; });
}
afterEach(() => { vi.useRealTimers(); vi.unstubAllGlobals(); made.length = 0; forgetSystemDelay(); localStorage.clear(); });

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

// Opening a running context can stop the song on an iPhone, so a browser page never does it on its own.
it("opens no context in a browser at start, during playback or after five minutes, and shows the stored value", async () => {
  vi.useFakeTimers(); vi.stubGlobal("AudioContext", Context);
  const onReading = vi.fn();
  expect(systemDelayMs("web:default", false, onReading)).toBeNull();
  localStorage.setItem("burrata.system-delay.v1", JSON.stringify({ "web:default": 80 }));
  for (let poll = 0; poll < 25; poll++) {
    expect(systemDelayMs("web:default", false, onReading)).toBe(80);
    await vi.advanceTimersByTimeAsync(15_000);
  }
  expect(made).toHaveLength(0);
  expect(onReading).not.toHaveBeenCalled();
});

it("in an app reads once, without making the caller wait, and shares a reading in flight", async () => {
  vi.useFakeTimers(); vi.stubGlobal("AudioContext", Context);
  const onReading = vi.fn();
  expect(systemDelayMs("desk", true, onReading)).toBeNull();
  const both = [readSystemDelayMs("desk"), readSystemDelayMs("desk")];
  expect(made).toHaveLength(1);
  await vi.advanceTimersByTimeAsync(500);
  expect(await Promise.all(both)).toEqual([60, 60]);
  expect(onReading).toHaveBeenCalledWith(60);
  expect(made.map(context => context.state)).toEqual(["closed"]);
  await vi.advanceTimersByTimeAsync(20 * 60_000);
  expect(systemDelayMs("desk", true, onReading)).toBe(60);
  expect(made).toHaveLength(1);
  expect(knownSystemDelayMs("desk")).toBe(60);
});

it("asks an output again that reported nothing", async () => {
  vi.useFakeTimers();
  let latency = 0;
  vi.stubGlobal("AudioContext", class extends Context { get outputLatency() { return latency; } });
  const silent = readSystemDelayMs("desk");
  await vi.advanceTimersByTimeAsync(3000);
  expect(await silent).toBeNull();
  latency = 0.04;
  await vi.advanceTimersByTimeAsync(60_000);
  const again = readSystemDelayMs("desk");
  await vi.advanceTimersByTimeAsync(100);
  expect(await again).toBe(50);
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
