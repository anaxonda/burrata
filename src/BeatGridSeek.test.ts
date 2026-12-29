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
  it("runs a frame loop only while playing on a visible page", async () => {
    const hide = (hidden: boolean) => { Object.defineProperty(document, "visibilityState", { configurable: true, get: () => hidden ? "hidden" : "visible" }); document.dispatchEvent(new Event("visibilitychange")); };
    await render({ playing: true }); expect(raf).toHaveBeenCalled();
    destroy?.(); raf!.mockRestore(); hide(true);
    await render({ playing: true }); expect(raf).not.toHaveBeenCalled();
    hide(false);
  });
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
  it("shows both levels on locked radio and drops the unit first at 320px", async () => {
    const props = { isLive: true, track: { ...track, provenance: {} }, pair: { bpm: 146, other: 73 },
      live: { generation: 1, seekSerial: 0, trackId: "t", bpm: 146, confidence: .8, windowSeconds: 12, lastBeatAgoMs: 0, beatPhaseConfidence: .7 } };
    const width = vi.spyOn(Element.prototype, "clientWidth", "get").mockReturnValue(320);
    try {
      const t = await render(props);
      expect(t.querySelector(".g-info")?.textContent).toBe("LIVE · 146 / 73");
      destroy?.();
      const hidden = await render({ ...props, showLiveBpm: false });
      expect(hidden.querySelector(".g-info")?.textContent).toBe("LIVE");
    } finally { width.mockRestore(); }
  });
  it("live radio: beat ticks only, no waveform, slim line or scrubbing", async () => {
    const t = await render({ isLive: true, duration: 0, track: { ...track, provenance: {} }, live: { generation: 1, seekSerial: 0, trackId: "t", bpm: 120, confidence: 0.8, windowSeconds: 12, lastBeatAgoMs: 100, beatPhaseConfidence: 0.7 }, liveAtMs: 0 });
    expect(t.querySelector(".g-ticks")).not.toBeNull(); expect(t.querySelector(".slim")).toBeNull(); expect(t.querySelector(".g-trackline")).toBeNull();
    expect(t.querySelector(".bgs-grid")?.getAttribute("aria-disabled")).toBe("true"); expect(t.querySelector(".g-info")?.textContent).toContain("LIVE");
  });
  it("ignores saved grids while beat detection is off, and prints a live BPM only when asked", async () => {
    const live = { generation: 1, seekSerial: 0, trackId: "t", bpm: 128, confidence: 0.8, windowSeconds: 12, lastBeatAgoMs: 100, beatPhaseConfidence: 0.7 };
    const bare = { ...track, provenance: {} };
    const off = await render({ track: bare, beatOff: true });
    expect(off.querySelector(".g-info")?.textContent).toContain("Beat detection off");
    destroy?.(); const saved = await render({ beatOff: true, showLiveBpm: false });
    expect(saved.querySelector(".g-info")?.textContent).not.toContain("120 BPM");
    expect(saved.querySelector(".g-info")?.textContent).toContain("Beat detection off");
    destroy?.(); const hidden = await render({ track: bare, live, showLiveBpm: false });
    expect(hidden.querySelector(".g-info")?.textContent).not.toContain("BPM");
  });
  it("shows loading in the slim line or in its place, and in words when it takes long", async () => {
    for (const props of [{ zoom: 12 }, { zoom: "whole" }, { zoom: 12, slim: false }, { zoom: 12, duration: 0, positionSec: 0 }, { isLive: true, duration: 0 }]) {
      const t = await render({ ...props, loading: true });
      expect(t.querySelectorAll(".slim-loading").length, JSON.stringify(props)).toBe(1);
      expect(t.querySelector(".g-info")?.textContent).not.toBe("Loading…");
      destroy?.();
    }
    const slow = await render({ zoom: 12, loading: true, loadingSlow: true });
    expect(slow.querySelector(".g-info")?.textContent).toBe("Loading…");
    destroy?.();
    expect((await render({ zoom: 12, loadingSlow: true })).querySelector(".slim-loading")).toBeNull();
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
  it("shared marker layer: bookmarks, note anchors and detected spans show as passive markers in window and whole mode", async () => {
    const bookmarks = [{ id: "b1", name: "A", note: "", positionSeconds: 60 }, { id: "b2", name: "B", note: "", positionSeconds: 120 }];
    const noteAnchors = [{ id: "n1", positionSeconds: 90, body: "x" }];
    const w = await render({ zoom: 12, bookmarks, noteAnchors });
    expect(w.querySelectorAll(".g-trackline .mk-dot")).toHaveLength(2); expect(w.querySelectorAll(".g-trackline .mk-note")).toHaveLength(1);
    expect(w.querySelectorAll("button.bookmark-marker")).toHaveLength(0);
    destroy?.(); const whole = await render({ zoom: "whole", bookmarks, noteAnchors });
    const dots = whole.querySelectorAll<HTMLElement>(".bgs-grid > .seek-markers .mk-dot, .bgs-grid .mk-dot");
    expect(dots).toHaveLength(2); expect(dots[0]!.style.left).toBe("25%");
  });
  function gridWithSurface(t: HTMLElement, width = 600) {
    const grid = t.querySelector(".bgs-grid") as HTMLElement;
    Object.defineProperty(grid, "clientWidth", { value: width }); grid.getBoundingClientRect = () => ({ left: 0, top: 0, width, height: 64, right: width, bottom: 64, x: 0, y: 0, toJSON() {} }) as DOMRect;
    grid.setPointerCapture = () => {};
    const ev = (type: string, x: number) => { const e = new MouseEvent(type, { clientX: x, clientY: 10, bubbles: true }) as any; e.pointerId = 1; e.pointerType = "mouse"; return e; };
    return { grid, ev };
  }
  it("seek gesture is shared: a click on the whole track seeks there, a keyboard step seeks relative to now, both snapping in beat-grid mode", async () => {
    const onSeek = vi.fn();
    const t = await render({ zoom: "whole", snap: true, onSeek, canSeek: true });
    const { grid, ev } = gridWithSurface(t);
    grid.dispatchEvent(ev("pointerdown", 301)); grid.dispatchEvent(ev("pointerup", 301)); // 301/600 * 240 = 120.4 -> nearest 0.5 s beat
    expect(onSeek).toHaveBeenCalledTimes(1); expect(onSeek.mock.calls[0]![0]).toBeCloseTo(120.5, 5);
    onSeek.mockClear();
    grid.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowRight", bubbles: true }));
    expect(onSeek).toHaveBeenCalledTimes(1); expect(onSeek.mock.calls[0]![0]).toBeCloseTo(125.5, 5); // the seek just made is still held (120.5) + 5 s, on a beat
    onSeek.mockClear();
    grid.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowLeft", shiftKey: true, bubbles: true }));
    expect(onSeek.mock.calls[0]![0]).toBeCloseTo(110.5, 5); // 125.5 - 15 s
  });
  it("without snap the same gestures seek to the exact time; a drag does not seek until release", async () => {
    const onSeek = vi.fn();
    const t = await render({ zoom: 12, snap: false, onSeek, canSeek: true });
    const { grid, ev } = gridWithSurface(t);
    grid.dispatchEvent(ev("pointerdown", 300)); grid.dispatchEvent(ev("pointermove", 275)); await tick();
    expect(onSeek).not.toHaveBeenCalled(); expect(t.querySelector(".g-tip")?.textContent).toBe("1:03"); // 63.5 s shown as 1:03
    grid.dispatchEvent(ev("pointerup", 275));
    expect(onSeek).toHaveBeenCalledTimes(1); expect(onSeek.mock.calls[0]![0]).toBeCloseTo(63.5, 5);
  });
  it("not seekable: no gesture seeks", async () => {
    const onSeek = vi.fn();
    const t = await render({ zoom: "whole", onSeek, canSeek: false });
    const { grid, ev } = gridWithSurface(t);
    grid.dispatchEvent(ev("pointerdown", 300)); grid.dispatchEvent(ev("pointerup", 300));
    grid.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowRight", bubbles: true }));
    expect(onSeek).not.toHaveBeenCalled();
  });
  it("context menu asks for a bookmark at the time under the pointer (window and whole)", async () => {
    const onBookmarkRequest = vi.fn();
    const t = await render({ zoom: 12, onBookmarkRequest });
    const { grid } = gridWithSurface(t);
    const menu = (x: number) => grid.dispatchEvent(new MouseEvent("contextmenu", { clientX: x, clientY: 20, bubbles: true, cancelable: true }));
    menu(450); // 150 px right of the now-line = +3 s of a 12 s / 600 px window
    expect(onBookmarkRequest).toHaveBeenCalledTimes(1);
    expect(onBookmarkRequest.mock.calls[0]![0]).toMatchObject({ kind: "add", anchor: { x: 450, y: 20 } });
    expect(onBookmarkRequest.mock.calls[0]![0].positionSeconds).toBeCloseTo(66, 1);
    destroy?.(); const w = await render({ zoom: "whole", onBookmarkRequest: onBookmarkRequest.mockClear() });
    const s2 = gridWithSurface(w); s2.grid.dispatchEvent(new MouseEvent("contextmenu", { clientX: 150, clientY: 20, bubbles: true, cancelable: true }));
    expect(onBookmarkRequest.mock.calls[0]![0].positionSeconds).toBeCloseTo(60, 5);
  });
  it("docks to the bottom with no duplicate title while the Now Playing page is scrolled, and publishes its height for the page padding", async () => {
    const shell = document.createElement("div"); shell.className = "app-shell"; document.body.append(shell);
    const view = document.createElement("div"); view.className = "now-playing-view"; shell.append(view);
    raf = vi.spyOn(globalThis, "requestAnimationFrame").mockImplementation(() => 1 as never);
    const mountAt = document.createElement("div"); shell.append(mountAt);
    const instance = mount(BeatGridSeek, { target: mountAt, props: { track, duration: 240, positionSec: 63, showTitle: true } as never });
    destroy = () => unmount(instance); await tick(); await tick();
    const root = mountAt.querySelector(".bgs")!;
    expect(root.classList.contains("docked")).toBe(false); expect(mountAt.querySelector(".g-title")).not.toBeNull();
    view.scrollTop = 300; view.dispatchEvent(new Event("scroll")); await tick();
    expect(root.classList.contains("docked")).toBe(true); expect(mountAt.querySelector(".g-title")).toBeNull();
    view.scrollTop = 0; view.dispatchEvent(new Event("scroll")); await tick();
    expect(root.classList.contains("docked")).toBe(false); expect(mountAt.querySelector(".g-title")).not.toBeNull();
  });
});

describe("BeatGridSeek with an output delay", () => {
  const fill = (t: ParentNode) => t.querySelector<HTMLElement>(".slim .fill")!.style.transform;
  it("draws the slim line at the heard time, holding at a fresh seek", async () => {
    const t = await render({ zoom: 12, positionSec: 62, latencyMs: 2000 });
    expect(fill(t)).toBe(`scaleX(${(60 / 240).toFixed(4)})`);
    destroy?.();
    const held = await render({ zoom: 12, positionSec: 62, latencyMs: 2000, seekTarget: 62 });
    expect(fill(held)).toBe(`scaleX(${(62 / 240).toFixed(4)})`);
  });
  it("steps and drags from the heard time", async () => {
    const onSeek = vi.fn();
    const t = await render({ zoom: 12, positionSec: 65, latencyMs: 2000, onSeek, canSeek: true });
    const grid = t.querySelector(".bgs-grid") as HTMLElement;
    grid.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowRight", bubbles: true }));
    expect(onSeek.mock.calls[0]![0]).toBeCloseTo(68, 5);
    destroy?.(); onSeek.mockClear();
    const dragged = await render({ zoom: 12, positionSec: 65, latencyMs: 2000, onSeek, canSeek: true });
    const surface = dragged.querySelector(".bgs-grid") as HTMLElement;
    surface.getBoundingClientRect = () => ({ left: 0, top: 0, width: 600, height: 64, right: 600, bottom: 64, x: 0, y: 0, toJSON() {} }) as DOMRect;
    surface.setPointerCapture = () => {};
    const ev = (type: string, x: number) => { const e = new MouseEvent(type, { clientX: x, clientY: 10, bubbles: true }) as any; e.pointerId = 1; e.pointerType = "mouse"; return e; };
    surface.dispatchEvent(ev("pointerdown", 300)); surface.dispatchEvent(ev("pointermove", 250)); surface.dispatchEvent(ev("pointerup", 250));
    expect(onSeek.mock.calls[0]![0]).toBeCloseTo(64, 5);
  });
});
