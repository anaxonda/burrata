// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from "vitest";
import { createRedrawGate, createTileStrip, readCssColors } from "./seek-canvas";
import { waveformGain, amplitudeAt, tileSignature, drawWhole, isUsableBin, minmaxPlan, minmaxScale } from "./beat-strip-render";
import type { WaveformSnapshot } from "./waveform-data";

afterEach(() => vi.restoreAllMocks());
const wave = (bins: (WaveformSnapshot["bins"][number])[], durationSeconds = 100): WaveformSnapshot => ({ generation: 1, trackId: "t", durationSeconds, bins, source: "local-analysis", complete: true } as never);
function stubContext() {
  const calls: string[] = [];
  const ctx = new Proxy({}, { get: (_t, k: string) => (...a: unknown[]) => { calls.push(k); void a; return { addColorStop() {} }; }, set: () => true });
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(ctx as never);
  return calls;
}

describe("minmax plan (playback bar waveform)", () => {
  it("scales quiet files up to ~88 % (bounded) and leaves gaps as unknown runs", () => {
    const w = wave([null, { min: -0.02, max: 0.01 }, null, null, { min: -0.01, max: 0.02 }]);
    expect(minmaxScale(w)).toBeCloseTo(14); // 0.88 / 0.02 = 44, bounded to 14
    const plan = minmaxPlan(w);
    expect(plan.bars.map(b => b.x)).toEqual([1, 4]);
    expect(plan.unknown).toEqual([[0, 1], [2, 4]]);
    expect(minmaxPlan(null)).toEqual({ bars: [], unknown: [] });
  });
  it("rejects out-of-range bins", () => {
    expect(isUsableBin({ min: -1.2, max: 0.5 })).toBe(false);
    expect(isUsableBin({ min: 0.4, max: 0.1 })).toBe(false);
    expect(isUsableBin({ min: -0.4, max: 0.4 })).toBe(true);
  });
  it("drawWhole in minmax style draws one rect per observed bin and no beat lines when none are given", () => {
    const calls = stubContext();
    const canvas = document.createElement("canvas");
    drawWhole(canvas, { style: "minmax", width: 300, height: 32, dpr: 2, waveform: wave(Array.from({ length: 30 }, () => ({ min: -0.3, max: 0.4 }))), gain: 1, duration: 100, color: "#0f0" });
    expect(calls.filter(c => c === "fillRect")).toHaveLength(30);
    expect(canvas.width).toBe(600); expect(canvas.style.width).toBe("300px");
  });
});

describe("redraw gate and tile strip: nothing is redrawn unless an input changed", () => {
  it("gate reports a change only for a new key or data reference", () => {
    const g = createRedrawGate(), a = {}, b = {};
    expect(g.changed("k", a)).toBe(true); expect(g.changed("k", a)).toBe(false);
    expect(g.changed("k2", a)).toBe(true); expect(g.changed("k2", b)).toBe(true); g.reset(); expect(g.changed("k2", b)).toBe(true);
  });
  it("tiles are created for the window, cached across frames, redrawn on a key change, and dropped when far away", () => {
    stubContext();
    const host = document.createElement("div"); document.body.append(host);
    const strip = createTileStrip(); const request = vi.fn(() => ({ dpr: 1, variant: "a" as const, colors: { accent: "#fff", tint: "#fff", line: "#fff", barLine: "#fff" }, gain: 1, grid: null, cum: [] }));
    const frame = (centreSec: number, key: string, nowMs: number) => ({ host, centreSec, windowSec: 12, pps: 10, height: 40, key, waveform: wave([{ min: -0.5, max: 0.5 }]), request, nowMs });
    strip.ensure(frame(30, "a", 0)); const first = request.mock.calls.length; expect(first).toBeGreaterThan(0); expect(host.querySelectorAll("canvas").length).toBe(strip.size);
    strip.ensure(frame(30.5, "a", 16)); expect(request.mock.calls.length).toBe(first); // same key, same bins: cached
    strip.ensure(frame(30.5, "b", 32)); expect(request.mock.calls.length).toBe(first * 2); // new key: redrawn
    strip.ensure(frame(300, "b", 48)); expect(strip.size).toBeLessThanOrEqual(3); // far away tiles are removed
    strip.clear(); expect(strip.size).toBe(0); expect(host.querySelectorAll("canvas")).toHaveLength(0);
  });
  it("readCssColors resolves custom properties with fallbacks", () => {
    const el = document.createElement("div"); el.style.setProperty("--accent", " #123456 "); document.body.append(el);
    expect(readCssColors(el, { accent: "--accent|#000", missing: "--nope|#abcdef" })).toEqual({ accent: "#123456", missing: "#abcdef" });
  });
});

describe("level waveform", () => {
  const bin = (amplitude: number) => {
    const samples = Array.from({ length: 200 }, (_, i) => i < 2 ? (i ? -1 : 1) : amplitude * Math.sin(i));
    return { min: Math.min(...samples), max: Math.max(...samples), rms: Math.sqrt(samples.reduce((s, v) => s + v * v, 0) / samples.length) };
  };
  const quiet = bin(0.05), loud = bin(0.7);
  const song = wave([quiet, loud], 2);
  it("separates equally limited peaks on the strip and bar and keeps old bins visible", () => {
    const [a, b] = minmaxPlan(song).bars;
    expect(b.bottom - b.top).toBeGreaterThan(3 * (a.bottom - a.top));
    expect(amplitudeAt(song, 1.5)!).toBeGreaterThan(3 * amplitudeAt(song, 0.5)!);
    const old = wave([{ min: -0.6, max: 0.5 }]);
    expect(amplitudeAt(old, 50)).toBeCloseTo(0.6);
    expect(tileSignature(song, 0)).not.toBe(tileSignature(wave([loud, loud], 2), 0));
    expect(waveformGain(wave([quiet]))).toBeGreaterThan(waveformGain(song));
  });
  it("keeps old heights stable while similar observations arrive", () => {
    const before = { ...song, complete: false, bins: [loud, null] };
    const after = { ...before, bins: [loud, quiet] };
    expect(waveformGain(before)).toBe(waveformGain(after));
    expect(minmaxPlan(before).bars[0]).toEqual(minmaxPlan(after).bars[0]);
  });
  it.each(["#173a64", "#a3d6ff"])("draws the same dynamics with accent %s", color => {
    const lines: number[] = [];
    const ctx = { setTransform() {}, clearRect() {}, beginPath() {}, stroke() {}, moveTo() {},
      lineTo(_x: number, y: number) { lines.push(y); }, strokeStyle: "" };
    drawWhole({ style: {}, getContext: () => ctx } as unknown as HTMLCanvasElement,
      { width: 60, height: 100, dpr: 1, duration: 2, waveform: song, gain: waveformGain(song), color });
    expect(ctx.strokeStyle).toBe(color);
    expect(Math.abs(lines[0] - 50)).toBeLessThan(Math.abs(lines[lines.length - 1] - 50) / 3);
  });
});

describe("waveform scale while a song is still being analysed", () => {
  const song = (levels: number[], complete = false) => ({
    bins: levels.map(rms => ({ min: -Math.min(1, rms * 3), max: Math.min(1, rms * 3), rms })), complete, durationSeconds: levels.length,
  }) as unknown as WaveformSnapshot;
  it("makes a quiet song readable at once and rescales only in coarse steps", () => {
    const quiet = minmaxPlan(song(Array(40).fill(0.02))).bars[0]!;
    expect(quiet.bottom - quiet.top).toBeGreaterThan(50);
    const gains = Array.from({ length: 200 }, (_, n) => minmaxScale(song(Array.from({ length: n + 1 }, (_, i) => 0.05 + i * 0.001))));
    expect(new Set(gains).size).toBeLessThanOrEqual(6);
    for (let i = 1; i < gains.length; i++) expect(gains[i]!).toBeLessThanOrEqual(gains[i - 1]!);
  });
});
