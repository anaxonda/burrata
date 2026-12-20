import { describe, expect, it } from "vitest";
import {
  describeDelay, downsampleTo8k, effectiveMs, estimateDelay, loadWebRecord, recordFromHost, saveWebRecord, webSystemDelayMs,
  WEAK_MESSAGE, type OutputDelayRecord,
} from "./output-delay";

const FS = 8000;
function lcg(seed: number) { let s = seed >>> 0; return () => { s = (Math.imul(s, 1664525) + 1013904223) >>> 0; return s / 2 ** 31 - 1; }; }
function song(seconds: number): Float32Array {
  const n = seconds * FS, out = new Float32Array(n), rnd = lcg(7);
  for (let i = 0; i < n; i++) {
    const t = i / FS, env = Math.exp(-((t * 2.3) % 1) * 9);
    out[i] = 0.5 * env * rnd() + 0.2 * Math.sin(2 * Math.PI * (220 + 55 * (Math.floor(t * 0.37) % 5)) * t);
  }
  return out;
}
function scenario(delayMs: number, noise: number, gain: number) {
  const ref = song(11), m = 8 * FS, r = ref.length, lag = Math.round(delayMs / 1000 * FS), rnd = lcg(99);
  const mic = new Float32Array(m);
  for (let i = 0; i < m; i++) { const idx = r - m + i - lag; mic[i] = (idx >= 0 ? ref[idx] : 0) * gain + noise * rnd(); }
  return { ref, mic };
}
const rec = (p: Partial<OutputDelayRecord> = {}): OutputDelayRecord => ({ deviceKey: "k", label: "Living room", kind: "airplay", systemDelayMs: null, measuredDelayMs: null, measuredAt: null, manualAdjustMs: 0, ...p });

describe("estimateDelay", () => {
  it.each([0, 120, 1840, 2900])("finds a %i ms delay", (ms) => {
    const { ref, mic } = scenario(ms, 0.02, 0.3);
    const e = estimateDelay(ref, mic);
    expect(e.ok).toBe(true);
    if (e.ok) expect(Math.abs(e.delayMs - ms)).toBeLessThan(3);
  });
  it("copes with loud room noise", () => {
    const { ref, mic } = scenario(1840, 0.15, 0.3);
    const e = estimateDelay(ref, mic);
    expect(e.ok && Math.abs(e.delayMs - 1840) < 5).toBe(true);
  });
  it("refuses silence and noise with the retry message", () => {
    const { ref } = scenario(500, 0, 0);
    expect(estimateDelay(ref, new Float32Array(8 * FS))).toMatchObject({ ok: false, message: WEAK_MESSAGE });
    expect(estimateDelay(ref, scenario(500, 0.2, 0).mic)).toMatchObject({ ok: false, reason: "weak" });
  });
  it("downsamples to 8 kHz", () => {
    expect(downsampleTo8k(new Float32Array(48000).fill(0.5), 48000).length).toBe(8000);
  });
});

describe("effective delay", () => {
  it("is measured, else system, plus manual", () => {
    expect(effectiveMs(rec())).toBe(0);
    expect(effectiveMs(rec({ systemDelayMs: 1500, manualAdjustMs: -60 }))).toBe(1440);
    expect(effectiveMs(rec({ systemDelayMs: 1500, measuredDelayMs: 1840, manualAdjustMs: 40 }))).toBe(1880);
  });
  it("describes the source", () => {
    expect(describeDelay(rec({ measuredDelayMs: 1840 }))).toBe("AirPlay Living room: +1.84 s (measured)");
    expect(describeDelay(rec({ systemDelayMs: 1500 }))).toBe("AirPlay Living room: +1.50 s (reported by system)");
  });
  it("reads host answers defensively", () => {
    expect(recordFromHost({ deviceKey: "a", manualAdjustMs: 99999, systemDelayMs: "x" })).toMatchObject({ manualAdjustMs: 2000, systemDelayMs: null });
  });
});

describe("browser store", () => {
  const memory = () => { const m = new Map<string, string>(); return { getItem: (k: string) => m.get(k) ?? null, setItem: (k: string, v: string) => void m.set(k, v) }; };
  it("keeps one record per output and forgets empty ones", () => {
    const s = memory();
    saveWebRecord(s, { ...rec({ deviceKey: "web:a", kind: "web", measuredDelayMs: 300, measuredAt: 1, manualAdjustMs: 20 }) });
    saveWebRecord(s, { ...rec({ deviceKey: "web:b", kind: "web", manualAdjustMs: -10 }) });
    expect(loadWebRecord(s, "web:a", "A", 100)).toMatchObject({ measuredDelayMs: 300, manualAdjustMs: 20, systemDelayMs: 100 });
    expect(loadWebRecord(s, "web:b", "B", null).manualAdjustMs).toBe(-10);
    saveWebRecord(s, rec({ deviceKey: "web:b", kind: "web" }));
    expect(loadWebRecord(s, "web:b", "B", null).manualAdjustMs).toBe(0);
  });
  it("derives the system part from AudioContext latencies", () => {
    expect(webSystemDelayMs({ outputLatency: 0.18, baseLatency: 0.01 })).toBe(190);
    expect(webSystemDelayMs({ baseLatency: 0.01 })).toBeNull();
  });
});
