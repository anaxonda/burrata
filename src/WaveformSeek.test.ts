// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, describe, expect, it, vi } from "vitest";
import { createClassComponent } from "svelte/legacy";
// @ts-expect-error Svelte internal client runtime has no public declarations
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import WaveformSeek from "./WaveformSeek.svelte";
import SeekSlider from "./SeekSlider.svelte";
import { emptyWaveform, localWaveformSnapshot, observeWaveformSegment } from "./lib/waveform-data";
import type { DetectedTrackObservation } from "./lib/playing-track-detection";
import { minmaxPlan } from "./lib/beat-strip-render";

/** The waveform is one canvas: what was observed is on its data attributes, what was drawn is counted through a stubbed 2D context. */
const barsOf = (t: ParentNode) => Number(t.querySelector(".waveform")?.getAttribute("data-bars"));
const runsOf = (t: ParentNode) => Number(t.querySelector(".waveform")?.getAttribute("data-unknown-runs"));
function stubCanvas() {
  const counts = { fillRect: 0, strokeRect: 0 };
  const ctx = new Proxy({}, { get: (_t, k: string) => k === "fillRect" ? () => { counts.fillRect++; } : k === "strokeRect" ? () => { counts.strokeRect++; } : () => {}, set: () => true });
  const spy = vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(ctx as never);
  return { counts, restore: () => spy.mockRestore() };
}

let destroy: (() => void) | undefined;
afterEach(() => { destroy?.(); destroy = undefined; document.body.innerHTML = ""; vi.useRealTimers(); vi.restoreAllMocks(); });
async function settle() { for (let i = 0; i < 8; i++) await Promise.resolve(); await tick(); }

describe("WaveformSeek", () => {
  it("renders observed bins with real gaps and an accessible seek range", async () => {
    let waveform = emptyWaveform(12, "song", 120, 12);
    waveform = observeWaveformSegment(waveform, { generation: 12, trackId: "song", startSeconds: 0, endSeconds: 10, min: -0.6, max: 0.5 });
    waveform = observeWaveformSegment(waveform, { generation: 12, trackId: "song", startSeconds: 70, endSeconds: 80, min: -0.4, max: 0.8 });
    const target = document.createElement("div"); document.body.append(target);
    const instance = mount(WaveformSeek, { target, props: { position: 50, duration: 120, disabled: false, onSeek: vi.fn(), waveform, generation: 12, trackId: "song" } as never });
    destroy = () => unmount(instance); await settle();
    const input = target.querySelector<HTMLInputElement>('[aria-label="Playback position, waveform"]');
    expect(input).not.toBeNull();
    expect(input?.title).toContain("Observed playback only");
    const status = target.querySelector(`#${input?.getAttribute("aria-describedby")}`);
    expect(status?.tagName).toBe("SPAN");
    expect(status?.classList.contains("sr-only")).toBe(true);
    expect(barsOf(target)).toBe(2);
    expect(target.textContent).toContain("Observed playback only");
    expect(target.textContent).toContain("blank areas have not been analyzed");
    expect(runsOf(target)).toBeGreaterThan(0);
    expect(target.querySelector(".waveform-elapsed-rail")).not.toBeNull();
  });

  it("shows unknown timeline as a dotted rail without inventing waveform bars", async () => {
    let waveform = emptyWaveform(19, "long-mix", 7_200, 1_200);
    waveform = observeWaveformSegment(waveform, {
      generation: 19, trackId: "long-mix", startSeconds: 0, endSeconds: 300, min: -0.55, max: 0.6,
    });
    const target = document.createElement("div"); document.body.append(target);
    const instance = mount(WaveformSeek, { target, props: {
      position: 300, duration: 7_200, disabled: false, onSeek: vi.fn(), waveform, generation: 19, trackId: "long-mix",
    } as never });
    destroy = () => unmount(instance); await settle();

    expect(barsOf(target)).toBe(50);
    expect(runsOf(target)).toBe(1);
    expect(minmaxPlan(waveform).unknown).toEqual([[50, 1200]]);
    expect(target.querySelector<HTMLElement>(".waveform-elapsed-rail")?.style.transform).toBe("scaleX(0.041666666666666664)");
    const range = target.querySelector<HTMLInputElement>('[aria-label="Playback position, waveform"]')!;
    expect(range.min).toBe("0");
    expect(range.max).toBe("7200");
    expect(range.getAttribute("aria-describedby")).toBeTruthy();
  });

  it("commits keyboard/input changes at the unchanged seek position", async () => {
    vi.useFakeTimers();
    const onSeek = vi.fn(); const target = document.createElement("div"); document.body.append(target);
    const instance = mount(WaveformSeek, { target, props: { position: 7.5, duration: 90, disabled: false, onSeek, waveform: null, generation: 2, trackId: "song" } as never });
    destroy = () => unmount(instance); await settle();
    const input = target.querySelector<HTMLInputElement>('[aria-label="Playback position"]')!;
    input.value = "23.4"; input.dispatchEvent(new Event("input", { bubbles: true })); await settle();
    vi.advanceTimersByTime(151); await settle();
    expect(onSeek).toHaveBeenCalledOnce();
    expect(onSeek).toHaveBeenCalledWith(23.4);
  });

  it.each(["waveform", "fallback"] as const)("cancels a pending %s seek when the same track is played at a different queue occurrence", async mode => {
    vi.useFakeTimers();
    const onSeek = vi.fn();
    const waveform = mode === "waveform"
      ? localWaveformSnapshot({ generation: 2, trackId: "repeated-song", durationSeconds: 90, bins: [{ min: -0.2, max: 0.3 }], complete: true })
      : null;
    const component = createClassComponent({ component: WaveformSeek, target: document.body, props: {
      position: 4, duration: 90, disabled: false, onSeek, waveform, generation: 2, trackId: "repeated-song", seekIdentity: "first-entry",
    } });
    destroy = () => component.$destroy();
    await settle();
    const input = document.querySelector<HTMLInputElement>(mode === "waveform" ? ".waveform-range" : ".waveform-standard input")!;
    input.value = "70";
    input.dispatchEvent(new Event("input", { bubbles: true }));
    component.$set({ position: 5, seekIdentity: "second-entry" });
    await settle();
    vi.advanceTimersByTime(151);
    expect(onSeek).not.toHaveBeenCalled();
    expect(input.value).toBe("5");
  });

  it("previews and seeks an unobserved part of the full timeline without seeking on hover", async () => {
    vi.useFakeTimers();
    const onSeek = vi.fn();
    let waveform = emptyWaveform(19, "long-mix", 7_200, 1_200);
    waveform = observeWaveformSegment(waveform, {
      generation: 19, trackId: "long-mix", startSeconds: 0, endSeconds: 300, min: -0.5, max: 0.5,
    });
    const target = document.createElement("div"); document.body.append(target);
    const instance = mount(WaveformSeek, { target, props: {
      position: 300, duration: 7_200, disabled: false, onSeek, waveform, generation: 19, trackId: "long-mix",
    } as never });
    destroy = () => unmount(instance); await settle();
    const range = target.querySelector<HTMLInputElement>('[aria-label="Playback position, waveform"]')!;
    vi.spyOn(range, "getBoundingClientRect").mockReturnValue({ left: 10, width: 200 } as DOMRect);
    range.dispatchEvent(new MouseEvent("pointermove", { bubbles: true, clientX: 160 }));
    await settle();
    expect(target.querySelector(".waveform-hover-time")?.textContent).toBe("1:30:00");
    expect(range.title).toContain("Click or drag anywhere");
    expect(onSeek).not.toHaveBeenCalled();
    range.value = "5400";
    range.dispatchEvent(new Event("input", { bubbles: true }));
    vi.advanceTimersByTime(151); await settle();
    expect(onSeek).toHaveBeenCalledExactlyOnceWith(5400);
  });

  it("hides stale waveform generations or durations instead of drawing them for another track", async () => {
    const waveform = emptyWaveform(2, "old-song", 100, 10);
    const target = document.createElement("div"); document.body.append(target);
    const instance = mount(WaveformSeek, { target, props: { position: 8, duration: 100, disabled: false, onSeek: vi.fn(), waveform, generation: 3, trackId: "new-song" } as never });
    destroy = () => unmount(instance); await settle();
    expect(target.querySelector(".waveform")).toBeNull();
    const input = target.querySelector<HTMLInputElement>('[aria-label="Playback position"]');
    expect(input).not.toBeNull();
    expect(input?.value).toBe("8");
    expect(input?.max).toBe("100");
    expect(target.textContent).toContain("Standard seek bar shown");
  });

  it("uses the standard seek slider while a matching snapshot has only null bins", async () => {
    const waveform = emptyWaveform(4, "pending-song", 45, 16);
    const target = document.createElement("div"); document.body.append(target);
    const instance = mount(WaveformSeek, { target, props: {
      position: 12.5, duration: 45, disabled: false, onSeek: vi.fn(), waveform, generation: 4, trackId: "pending-song",
    } as never });
    destroy = () => unmount(instance); await settle();
    const input = target.querySelector<HTMLInputElement>('[aria-label="Playback position"]');
    expect(input).not.toBeNull();
    expect(input?.value).toBe("12.5");
    expect(input?.max).toBe("45");
    expect(target.querySelector(".waveform")).toBeNull();
    expect(target.querySelector(".waveform-status")?.textContent).toContain("Standard seek bar shown");
  });

  it("switches from the seek slider to waveform bars when valid samples arrive", async () => {
    const onSeek = vi.fn();
    const pending = emptyWaveform(8, "arriving-song", 20, 4);
    const target = document.createElement("div"); document.body.append(target);
    const instance = createClassComponent({ component: WaveformSeek, target, props: {
      position: 3, duration: 20, disabled: false, onSeek, waveform: pending, generation: 8, trackId: "arriving-song",
    } as never }) as unknown as { $set: (props: { waveform: typeof pending }) => void };
    destroy = () => unmount(instance as never); await settle();
    expect(target.querySelector('[aria-label="Playback position"]')).not.toBeNull();
    expect(target.querySelector(".waveform")).toBeNull();

    const populated = observeWaveformSegment(pending, {
      generation: 8, trackId: "arriving-song", startSeconds: 0, endSeconds: 5, min: -0.3, max: 0.4,
    });
    const input = target.querySelector<HTMLInputElement>("input.seek")!;
    input.dispatchEvent(new Event("pointerdown", { bubbles: true }));
    input.value = "10";
    input.dispatchEvent(new Event("input", { bubbles: true }));
    instance.$set({ waveform: populated });
    await settle();
    expect(target.querySelector("input.seek")).toBe(input);
    input.value = "15";
    input.dispatchEvent(new Event("input", { bubbles: true }));
    window.dispatchEvent(new Event("pointerup"));
    expect(onSeek).toHaveBeenCalledExactlyOnceWith(15);
    await settle();
    expect(target.querySelector('[aria-label="Playback position, waveform"]')).not.toBeNull();
    expect(target.querySelector('[aria-label="Playback position"]')).toBeNull();
    expect(barsOf(target)).toBe(1);
  });

  it("shows a disabled timeline label when duration is unknown or invalid", async () => {
    for (const duration of [Number.NaN, 0]) {
      document.body.innerHTML = "";
      const target = document.createElement("div"); document.body.append(target);
      const instance = mount(WaveformSeek, { target, props: {
        position: 9, duration, disabled: false, onSeek: vi.fn(), waveform: null, generation: 2, trackId: "song",
      } as never });
      await settle();
      const range = target.querySelector<HTMLInputElement>('[aria-label="Playback position unavailable"]');
      expect(range?.disabled).toBe(true);
      expect(range?.getAttribute("aria-valuetext")).toBe("Duration unavailable");
      expect(target.querySelector(".waveform-unavailable-label")?.textContent).toBe("Timeline unavailable");
      expect(target.querySelector(".waveform")).toBeNull();
      expect(target.querySelector("[role=status]")?.textContent).toContain("duration is unknown");
      await unmount(instance);
    }
  });

  it("makes quiet analyzed files easier to see without filling unmeasured bins", async () => {
    const waveform = localWaveformSnapshot({
      generation: 7, trackId: "quiet-song", durationSeconds: 4,
      bins: [null, { min: -0.02, max: 0.01 }, null, { min: -0.01, max: 0.02 }],
      complete: false,
    });
    const target = document.createElement("div"); document.body.append(target);
    const instance = mount(WaveformSeek, { target, props: {
      position: 1, duration: 4, disabled: false, onSeek: vi.fn(), waveform, generation: 7, trackId: "quiet-song",
    } as never });
    destroy = () => unmount(instance); await settle();

    const bars = minmaxPlan(waveform).bars;
    expect(barsOf(target)).toBe(2);
    expect(bars).toHaveLength(2);
    expect(bars[0]!.bottom - bars[0]!.top).toBeGreaterThan(10);
    expect(bars[1]!.bottom - bars[1]!.top).toBeGreaterThan(10);
  });

  it("moves HTML progress overlays while keeping dense waveform bars static", async () => {
    const waveform = localWaveformSnapshot({
      generation: 11, trackId: "dense-long-song", durationSeconds: 120,
      bins: Array.from({ length: 1_200 }, (_, index) => ({ min: -0.4 + index % 3 / 100, max: 0.45 - index % 5 / 100 })),
      complete: true,
    });
    const canvas = stubCanvas();
    const target = document.createElement("div"); document.body.append(target);
    Object.defineProperty(HTMLElement.prototype, "clientWidth", { configurable: true, get: () => 600 });
    Object.defineProperty(HTMLElement.prototype, "clientHeight", { configurable: true, get: () => 32 });
    const instance = createClassComponent({ component: WaveformSeek, target, props: {
      position: 30, duration: 120, disabled: false, onSeek: vi.fn(), waveform, generation: 11, trackId: "dense-long-song",
    } as never }) as unknown as { $set: (props: { position: number }) => void };
    destroy = () => unmount(instance as never); await settle();
    const drawn = canvas.counts.fillRect;
    const rail = target.querySelector<HTMLElement>(".waveform-elapsed-rail")!;
    const played = target.querySelector<HTMLElement>(".waveform-played-region")!;
    expect(barsOf(target)).toBe(1_200);
    expect(drawn).toBe(1_200);
    expect(rail.tagName).toBe("DIV");
    expect(rail.getAttribute("aria-hidden")).toBe("true");
    expect(rail.style.transform).toBe("scaleX(0.25)");
    expect(played.style.transform).toBe("scaleX(0.25)");

    instance.$set({ position: 60 }); await settle();
    expect(rail.style.transform).toBe("scaleX(0.5)");
    expect(played.style.transform).toBe("scaleX(0.5)");
    expect(canvas.counts.fillRect).toBe(drawn); // moving the playhead never redraws the canvas
    delete (HTMLElement.prototype as { clientWidth?: number }).clientWidth; delete (HTMLElement.prototype as { clientHeight?: number }).clientHeight;
    expect(target.querySelector<HTMLInputElement>('[aria-label="Playback position, waveform"]')?.value).toBe("60");
  });

  it("shows optional approximate detected-track ranges across the waveform", async () => {
    const waveform = localWaveformSnapshot({
      generation: 7, trackId: "mix", durationSeconds: 100,
      bins: Array.from({ length: 10 }, () => ({ min: -0.2, max: 0.3 })), complete: true,
    });
    const detections: DetectedTrackObservation[] = [{
      title: "Song", artist: "Artist", detectedAtSeconds: 30, capturedStartSeconds: 20,
      capturedEndSeconds: 45, observedAt: "2026-01-01T00:00:00Z",
    }];
    const target = document.createElement("div"); document.body.append(target);
    const instance = mount(WaveformSeek, { target, props: {
      position: 1, duration: 100, disabled: false, onSeek: vi.fn(), waveform,
      generation: 7, trackId: "mix", detections,
    } as never });
    destroy = () => unmount(instance); await settle();
    const marker = target.querySelector<HTMLElement>(".detection-marker");
    expect(marker?.style.left).toBe("20%");
    expect(marker?.style.width).toBe("25%");
    expect(marker?.title).toContain("Artist — Song");
    expect(barsOf(target)).toBe(10);
    expect(target.querySelector(".waveform-status")?.textContent).toBe("Full audio waveform");
  });

  it("shows the same approximate ranges when waveform seeking is disabled", async () => {
    const detections: DetectedTrackObservation[] = [{
      title: "Song", artist: "Artist", detectedAtSeconds: 30, capturedStartSeconds: 20,
      capturedEndSeconds: 45, observedAt: "2026-01-01T00:00:00Z",
    }];
    const target = document.createElement("div"); document.body.append(target);
    const instance = mount(SeekSlider, { target, props: {
      position: 5, duration: 100, disabled: false, onSeek: vi.fn(), detections,
    } as never });
    destroy = () => unmount(instance); await settle();
    const marker = target.querySelector<HTMLElement>(".detection-marker");
    expect(marker?.style.left).toBe("20%");
    expect(marker?.style.width).toBe("25%");
    expect(target.querySelector('[aria-label="Playback position"]')).not.toBeNull();
  });
});

describe("WaveformSeek focus and width", () => {
  function props(generation: number) {
    let waveform = emptyWaveform(12, "song", 120, 12);
    waveform = observeWaveformSegment(waveform, { generation: 12, trackId: "song", startSeconds: 0, endSeconds: 10, min: -0.6, max: 0.5 });
    return { position: 50, duration: 120, disabled: false, onSeek: vi.fn(), waveform, generation, trackId: "song" };
  }
  it("takes focus on click and keeps it while a seek makes the waveform stale", async () => {
    stubCanvas();
    const target = document.createElement("div"); document.body.append(target);
    const component = createClassComponent({ component: WaveformSeek as never, target, props: props(12) as never });
    destroy = () => component.$destroy(); await settle();
    const range = () => target.querySelector<HTMLInputElement>('input[type="range"]')!;
    range().dispatchEvent(new MouseEvent("pointerdown", { bubbles: true, cancelable: true }));
    expect(document.activeElement).toBe(range());
    component.$set({ generation: 13 } as never); await settle();
    expect(range().getAttribute("aria-label")).toBe("Playback position");
    expect(document.activeElement).toBe(range());
  });
  it("does not let the drawn canvas width hold the player bar wide", async () => {
    // jsdom has no layout: the containment that lets the bar shrink below the canvas is checked at its source.
    const source = (await import("./WaveformSeek.svelte?raw")).default as string;
    expect(source).toMatch(/\.waveform-seek\{[^}]*contain:inline-size/);
  });
});
