// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, describe, expect, it, vi } from "vitest";
// @ts-expect-error Svelte internal client runtime has no public declarations
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import BeatViews from "./BeatViews.svelte";
import { BeatHandover } from "./lib/beat-handover";

class RO { observe() {} disconnect() {} unobserve() {} }
(globalThis as any).ResizeObserver = RO;
const track = { id: "t", title: "x", artist: "y", key: "Am", provenance: { bpmAnalysis: { bpm: 120, confidence: 0.9, beatGrid: { firstBeatMs: 0, beatsPerBar: 4, downbeatOffsetMs: 0, sections: [{ startMs: 0, bpm: 120 }] } } } } as any;
let destroy: (() => void) | undefined;
let raf: ReturnType<typeof vi.spyOn> | undefined;
afterEach(() => { destroy?.(); destroy = undefined; document.body.innerHTML = ""; raf?.mockRestore(); });
async function render(props: Record<string, unknown>) {
  raf = vi.spyOn(globalThis, "requestAnimationFrame").mockImplementation(() => 1 as never);
  const target = document.createElement("div"); document.body.append(target);
  const instance = mount(BeatViews, { target, props: { track, ...props } as never });
  destroy = () => unmount(instance);
  for (let i = 0; i < 6; i++) await Promise.resolve(); await tick();
  return target;
}

describe("BeatViews", () => {
  it("draws nothing at all when every effect is Off", async () => {
    const t = await render({ playing: true });
    expect(t.querySelector(".bv-dot-beat, .bv-glow")).toBeNull();
  });
  it("reduce motion turns every effect off", async () => {
    const t = await render({ playing: true, pulse: "strong", ring: "strong", reducedMotion: true });
    expect(t.querySelector(".bv-dot-beat, .bv-glow")).toBeNull();
  });
  it("shows one ring dot per beat of the bar", async () => {
    const t = await render({ playing: false, ring: "subtle" });
    expect(t.querySelectorAll(".bv-dot-beat").length).toBe(4);
  });
  it("runs the animation loop only while playing and visible", async () => {
    await render({ playing: true, pulse: "subtle" });
    const running = (raf!.mock.calls.length);
    destroy?.(); raf!.mockClear();
    await render({ playing: false, pulse: "subtle" });
    const paused = raf!.mock.calls.length; // at most the single settled frame
    destroy?.(); raf!.mockClear();
    await render({ playing: true, pageHidden: true, pulse: "subtle" });
    expect(running).toBeGreaterThanOrEqual(1);
    expect(paused).toBeLessThanOrEqual(2);
    expect(raf!.mock.calls.length).toBeLessThanOrEqual(2);
  });
  it("live sources (no analysed grid) keep pulse and ring", async () => {
    const t = await render({ track: { ...track, provenance: {} }, playing: true, ring: "strong", live: { generation: 1, seekSerial: 0, trackId: "t", bpm: 120, confidence: 0.8, windowSeconds: 12, lastBeatAgoMs: 100, beatPhaseConfidence: 0.7 }, liveAtMs: 0 });
    expect(t.querySelectorAll(".bv-dot-beat").length).toBe(4);
  });
  it("a tempo-only live estimate (BPM, no beat phase: streaming) still shows and animates the ring and pulse", async () => {
    const t = await render({ track: { ...track, provenance: {} }, playing: true, ring: "strong", pulse: "strong", liveAtMs: 1000, live: { generation: 1, seekSerial: 0, trackId: "t", bpm: 83, confidence: 0.9, windowSeconds: 12, lastBeatAgoMs: null, beatPhaseConfidence: null } });
    expect(t.querySelectorAll(".bv-dot-beat").length).toBe(4);
    expect(t.querySelector(".bv-glow")).not.toBeNull();
    expect(raf!.mock.calls.length).toBeGreaterThanOrEqual(1); // the loop is running
  });
  it("does not carry the beat of one playing over to the next playing of the same song", async () => {
    const at = vi.spyOn(BeatHandover.prototype, "at"), owners = new Set<string>();
    for (const playbackIdentity of ["entry-1", "entry-2", "entry-2"]) {
      await render({ playing: true, pulse: "strong", ring: "strong", playbackIdentity });
      (raf!.mock.calls[raf!.mock.calls.length - 1]![0] as FrameRequestCallback)(100);
      destroy?.(); raf!.mockRestore();
    }
    for (const [, owner] of at.mock.calls) owners.add(owner);
    at.mockRestore();
    expect(owners.size).toBe(2);
  });
  it("no beat information at all draws nothing", async () => {
    const t = await render({ track: { ...track, provenance: {} }, playing: true, ring: "strong", live: null });
    expect(t.querySelector(".bv-dot-beat, .bv-glow")).toBeNull();
  });
});
