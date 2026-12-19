// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, describe, expect, it, vi } from "vitest";
// @ts-expect-error Svelte internal client runtime has no public declarations
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import BeatGridSeek from "./BeatGridSeek.svelte";

(globalThis as any).ResizeObserver = class { observe() {} disconnect() {} unobserve() {} };
const track = { id: "t", title: "x", artist: "y", key: "Am", provenance: { bpmAnalysis: { bpm: 120, confidence: 0.9, beatGrid: { firstBeatMs: 0, beatsPerBar: 4, downbeatOffsetMs: 0, sections: [{ startMs: 0, bpm: 120 }] } } } } as any;
let destroy: (() => void) | undefined; let raf: ReturnType<typeof vi.spyOn> | undefined;
afterEach(() => { destroy?.(); destroy = undefined; document.body.innerHTML = ""; raf?.mockRestore(); });
async function render(props: Record<string, unknown>) {
  raf = vi.spyOn(globalThis, "requestAnimationFrame").mockImplementation(() => 1 as never);
  const target = document.createElement("div"); document.body.append(target);
  const instance = mount(BeatGridSeek, { target, props: { track, duration: 240, positionSec: 63, ...props } as never });
  destroy = () => unmount(instance);
  for (let i = 0; i < 6; i++) await Promise.resolve(); await tick();
  return target;
}
describe("BeatGridSeek", () => {
  it("window mode: grid, BPM and Camelot key, slim seek line, times", async () => {
    const t = await render({ zoom: 12 });
    expect(t.querySelector(".g-trackline")).not.toBeNull();
    expect(t.querySelector(".g-info")?.textContent).toContain("120 BPM"); expect(t.querySelector(".g-info")?.textContent).toContain("8A"); expect(t.querySelector(".bgs-grid")?.textContent?.trim()).toBe("");
    expect(t.querySelector(".slim")).not.toBeNull();
    expect(t.querySelector(".g-dur")?.textContent).toBe("4:00"); expect(t.querySelector(".g-zoom")?.textContent?.trim()).toBe("12 s");
  });
  it("whole track hides the slim line and shows a playhead; the slim line can be switched off", async () => {
    const w = await render({ zoom: "whole" });
    expect(w.querySelector(".slim")).toBeNull(); expect(w.querySelector(".g-playhead")).not.toBeNull(); expect(w.querySelector(".g-zoom")?.textContent?.trim()).toBe("Whole");
    destroy?.(); const n = await render({ zoom: 12, slim: false }); expect(n.querySelector(".slim")).toBeNull();
  });
  it("reduce motion shows the whole track instead of a sliding window", async () => {
    const t = await render({ zoom: 12, reducedMotion: true }); expect(t.querySelector(".g-trackline")).toBeNull(); expect(t.querySelector(".g-playhead")).not.toBeNull();
  });
  it("live radio: beat ticks only, no waveform, slim line or scrubbing", async () => {
    const t = await render({ isLive: true, duration: 0, track: { ...track, provenance: {} }, live: { generation: 1, seekSerial: 0, trackId: "t", bpm: 120, confidence: 0.8, windowSeconds: 12, lastBeatAgoMs: 100, beatPhaseConfidence: 0.7 }, liveAtMs: 0 });
    expect(t.querySelector(".g-ticks")).not.toBeNull(); expect(t.querySelector(".slim")).toBeNull(); expect(t.querySelector(".g-trackline")).toBeNull();
    expect(t.querySelector(".bgs-grid")?.getAttribute("aria-disabled")).toBe("true"); expect(t.querySelector(".g-info")?.textContent).toContain("LIVE");
  });
  it("revealed: fades out and is inert; tapping the time asks to reveal the normal bar", async () => {
    const onReveal = vi.fn();
    const t = await render({ revealed: true, onReveal }); expect(t.querySelector(".bgs")?.classList.contains("revealed")).toBe(true);
    destroy?.(); const t2 = await render({ onReveal }); (t2.querySelector(".g-cur") as HTMLElement).click(); expect(onReveal).toHaveBeenCalledTimes(1);
  });
  it("dragging seeks on release (with snap to the nearest beat)", async () => {
    const onSeek = vi.fn();
    const t = await render({ zoom: 12, snap: true, onSeek, canSeek: true });
    const grid = t.querySelector(".bgs-grid") as HTMLElement;
    Object.defineProperty(grid, "clientWidth", { value: 600 }); grid.getBoundingClientRect = () => ({ left: 0, top: 0, width: 600, height: 64, right: 600, bottom: 64, x: 0, y: 0, toJSON() {} }) as DOMRect;
    grid.setPointerCapture = () => {};
    const ev = (type: string, x: number) => { const e = new MouseEvent(type, { clientX: x, clientY: 10, bubbles: true }) as any; e.pointerId = 1; e.pointerType = "mouse"; return e; };
    grid.dispatchEvent(ev("pointerdown", 300)); grid.dispatchEvent(ev("pointermove", 250)); // 50 px left = +1 s of a 12 s / 600 px window
    grid.dispatchEvent(ev("pointerup", 250));
    expect(onSeek).toHaveBeenCalledTimes(1);
    expect(onSeek.mock.calls[0]![0]).toBeCloseTo(64, 5); // 63 + 1 = 64, 120 BPM beats every 0.5 s
  });
  it("title block: title always visible, artist and album are links; placement classes for bar, across and full width", async () => {
    const onArtist = vi.fn(), onAlbum = vi.fn();
    const t = await render({ showTitle: true, album: "Night Drive", onArtist, onAlbum });
    expect(t.querySelector(".g-title strong")?.textContent).toBe("x");
    const [artist, album] = [...t.querySelectorAll<HTMLButtonElement>(".g-sub button")];
    expect(artist!.textContent).toBe("y"); expect(album!.textContent).toBe("Night Drive");
    artist!.click(); album!.click(); expect(onArtist).toHaveBeenCalledTimes(1); expect(onAlbum).toHaveBeenCalledTimes(1);
    const root = () => t.querySelector<HTMLElement>(".bgs")!;
    expect(root().classList.contains("bar")).toBe(true); expect(root().classList.contains("over")).toBe(false);
    destroy?.(); const across = await render({ placement: "across" });
    expect(across.querySelector(".bgs")!.classList.contains("across")).toBe(true); expect(across.querySelector(".bgs")!.classList.contains("over")).toBe(true);
    for (const [gridVertical, cls, over] of [["top", "vtop", true], ["centre", "vcentre", true], ["bottom", "", false]] as const) {
      destroy?.(); const full = await render({ placement: "full", gridVertical });
      const bgs = full.querySelector(".bgs")!;
      expect(bgs.classList.contains("full")).toBe(true); expect(bgs.classList.contains("over")).toBe(over); if (cls) expect(bgs.classList.contains(cls)).toBe(true);
    }
  });
});
