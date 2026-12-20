import { describe, expect, it } from "vitest";
import { TempoLock } from "./tempo-lock";
import { effectiveStrength, liveBeatFrom, resolveBeatModel } from "./beat-source";
import { lockedAsEstimate } from "./tempo-lock";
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
  it("ignores a brief different tempo, and re-locks after 8 s of it", () => {
    const lock = new TempoLock(); let t = 0;
    for (; t < 10000; t += 2000) lock.feed(est(120, t), t);
    for (let k = 0; k < 2; k++, t += 2000) expect(lock.feed(est(90, t), t)!.bpm).toBeGreaterThan(115);
    for (let k = 0; k < 2; k++, t += 2000) lock.feed(est(120, t), t);
    let o = lock.feed(null, t);
    for (let k = 0; k < 6; k++, t += 2000) o = lock.feed(est(90, t), t);
    expect(o!.bpm).toBeLessThan(95);
  });
  const locked = () => { const lock = new TempoLock(); let t = 0; for (; t < 10000; t += 2000) lock.feed(est(120, t), t); return { lock, t }; };
  it("holds the lock and phase through 60 s of null / low-confidence estimates, and held beats stay at least Subtle", () => {
    const { lock, t: t0 } = locked(); let t = t0; let o = null as ReturnType<TempoLock["feed"]>;
    for (let k = 0; k < 30; k++, t += 2000) { o = lock.feed(k % 2 ? null : { ...est(65.8, t, 0.1), beatPhaseConfidence: 0.05 }, t); expect(o).not.toBeNull(); }
    expect(o!.bpm).toBeCloseTo(120, 1); expect(onBeat(o!.anchorMs, P, 0)).toBeLessThan(15);
    const e = lockedAsEstimate(o!, est(120, t));
    const beat = liveBeatFrom(e.estimate, e.atMs, 4, true)!;
    expect(effectiveStrength("strong", beat.confidence)).not.toBe("off");
  });
  it("resets on a track change and on a seek", () => {
    for (const change of [{ trackId: "other" }, { seekSerial: 1 }]) {
      const { lock, t } = locked();
      expect(lock.feed({ ...est(120, t, 0.1), ...change }, t)).toBeNull(); // new owner, weak estimate: nothing locked
      expect(lock.feed({ ...est(100, t + 2000), ...change }, t + 2000)!.bpm).toBeCloseTo(100, 0); // re-locks from the new estimates
    }
  });
  it("low-confidence disagreeing estimates never move the lock; agreeing ones only nudge the phase gently", () => {
    const { lock, t } = locked(); const before = lock.feed(null, t)!;
    for (let k = 1; k <= 10; k++) { const o = lock.feed({ ...est(90, t + k * 2000, 0.2), beatPhaseConfidence: 0.4 }, t + k * 2000)!; expect(o.bpm).toBe(before.bpm); expect(onBeat(o.anchorMs, P, 0)).toBeLessThan(15); }
    const t2 = t + 22000, nudged = lock.feed(est(120, t2, 0.2, 100), t2)!;
    expect(onBeat(nudged.anchorMs, P, 0)).toBeGreaterThan(1); expect(onBeat(nudged.anchorMs, P, 0)).toBeLessThan(20);
    expect(nudged.bpm).toBeCloseTo(120, 3);
    const half = lock.feed(est(60, t2 + 2000, 0.2), t2 + 2000)!; expect(half.bpm).toBeCloseTo(120, 3);
  });
  it("a full-track beat grid keeps priority over the live lock", () => {
    const { lock, t } = locked(); const o = lock.feed(null, t)!; const e = lockedAsEstimate(o, est(120, t));
    const provenance = { bpmAnalysis: { bpm: 90, status: "ok", beatGrid: { firstBeatMs: 0, beatsPerBar: 4 } } };
    const m = resolveBeatModel({ provenance, live: liveBeatFrom(e.estimate, e.atMs, 4, true) });
    expect(m!.source).toBe("grid");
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
