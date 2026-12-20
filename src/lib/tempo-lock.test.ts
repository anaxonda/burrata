import { describe, expect, it } from "vitest";
import { TempoLock } from "./tempo-lock";
import type { LiveBpmEstimate } from "./types";

const P = 500; // 120 BPM
const est = (bpm: number, now: number, confidence = 0.8, phaseOffset = 0): LiveBpmEstimate => { const p = 60000 / bpm; return { generation: 1, seekSerial: 0, trackId: "t", bpm, confidence, windowSeconds: 12,
  lastBeatAgoMs: (((now - phaseOffset) % p) + p) % p, beatPhaseConfidence: 0.4 }; };
const onBeat = (anchor: number, period: number, t: number) => { const d = ((t - anchor) % period + period) % period; return Math.min(d, period - d); };

describe("TempoLock", () => {
  it("keeps the beats through a 6 s dropout, on the same beat grid, with confidence faded but never below the floor", () => {
    const lock = new TempoLock(); let t = 1000; let last = null as ReturnType<TempoLock["feed"]>;
    for (; t < 20000; t += 2000) last = lock.feed(est(120, t), t);
    const full = last!.confidence;
    for (let k = 0; k < 3; k++, t += 2000) { last = lock.feed(null, t); expect(last).not.toBeNull(); expect(last!.confidence).toBeGreaterThanOrEqual(0.4); expect(onBeat(last!.anchorMs, P, 0)).toBeLessThan(15); }
    expect(last!.confidence).toBeLessThan(full);
    const back = lock.feed(est(120, t), t)!;
    expect(onBeat(back.anchorMs, P, 0)).toBeLessThan(15); // no phase jump after the break
  });
  it("ignores a brief different tempo, re-locks after 8 s of it, and drops after 10 s of nothing", () => {
    const lock = new TempoLock(); let t = 0;
    for (; t < 10000; t += 2000) lock.feed(est(120, t), t);
    for (let k = 0; k < 2; k++, t += 2000) expect(lock.feed(est(90, t), t)!.bpm).toBeGreaterThan(115);
    for (let k = 0; k < 2; k++, t += 2000) lock.feed(est(120, t), t);
    let o = lock.feed(null, t);
    for (let k = 0; k < 6; k++, t += 2000) o = lock.feed(est(90, t), t);
    expect(o!.bpm).toBeLessThan(95);
    for (let k = 0; k < 4; k++, t += 2000) o = lock.feed(null, t);
    expect(o).not.toBeNull();
    for (let k = 0; k < 2; k++, t += 2000) o = lock.feed(null, t);
    expect(o).toBeNull();
  });
  it("nudges the phase smoothly instead of jumping", () => {
    const lock = new TempoLock(); let t = 0;
    for (; t < 10000; t += 2000) lock.feed(est(120, t), t);
    const before = lock.feed(est(120, t), t)!; t += 2000;
    const after = lock.feed(est(120, t, 0.8, 100), t)!;
    const shift = ((after.anchorMs - before.anchorMs) % P + P) % P;
    expect(Math.min(shift, P - shift)).toBeLessThan(40);
  });
  it("follows a slow drift (120 -> 126 BPM over 3 min) like a PLL, within 1 BPM", () => {
    const lock = new TempoLock(); let out = null as ReturnType<TempoLock["feed"]>; let phase = 0, prev = 0; const maxErr: number[] = [];
    for (let t = 0; t <= 180000; t += 2000) {
      const bpm = 120 + 6 * t / 180000;
      // True beat times of the drifting recording: integrate the phase.
      phase += (t - prev) / 60000 * bpm; prev = t;
      const ago = ((phase % 1) + 1) % 1 * (60000 / bpm);
      out = lock.feed({ ...est(bpm, t), lastBeatAgoMs: ago }, t);
      if (t > 20000) maxErr.push(Math.abs(out!.bpm - bpm));
    }
    expect(Math.max(...maxErr)).toBeLessThan(1);
  });
});
