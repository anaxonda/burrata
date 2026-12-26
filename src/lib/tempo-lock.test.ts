import { describe, expect, it } from "vitest";
import { LiveGridLock, LivePhaseClock, TempoLock } from "./tempo-lock";
import { effectiveStrength, liveBeatFrom, resolveBeatModel } from "./beat-source";
import { lockedAsEstimate } from "./tempo-lock";
import type { LiveBpmEstimate } from "./types";

const P = 500; // 120 BPM
const est = (bpm: number, now: number, confidence = 0.8, phaseOffset = 0): LiveBpmEstimate => { const p = 60000 / bpm; return { generation: 1, seekSerial: 0, trackId: "t", bpm, confidence, windowSeconds: 12,
  lastBeatAgoMs: (((now - phaseOffset) % p) + p) % p, beatPhaseConfidence: 0.4 }; };
const grid = (ms: number, bpm = 120, phase = 0) => ({
  ...est(bpm, ms, 0.8, phase), windowEndSeconds: ms / 1000, trailingGrid: true,
});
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

it("keeps the old phase at a tempo update and slews without crossing a beat twice", async () => {
  const { LivePhaseClock } = await import("./tempo-lock");
  const clock = new LivePhaseClock();
  clock.at(0, 0, 120);
  const before = clock.at(500, 0, 120);
  expect(clock.at(500, 540, 121)).toBeCloseTo(before);
  let last = before;
  for (let t = 505; t <= 2500; t += 5) {
    const pos = clock.at(t, 540, 121);
    expect(pos - last).toBeGreaterThan(0);
    expect(pos - last).toBeLessThan(0.014);
    last = pos;
  }
  expect(last).toBeCloseTo(1 + (2500 - 540) * 121 / 60000, 2);
});

it("anchors to consumed PCM despite late delivery and applies residual output delay once", async () => {
  const { LivePhaseClock } = await import("./tempo-lock");
  const { beatSource } = await import("./beat-source");
  const lock = new TempoLock();
  const e = { ...est(120, 12000), windowEndSeconds: 12 };
  const out = lock.feed(e, 12137)!;
  const m = resolveBeatModel({ live: liveBeatFrom(e, out.anchorMs) })!;
  const clock = new LivePhaseClock();
  // 2 s sink delay, of which 340 ms is already in the engine song clock.
  const read = (nowMs: number) => beatSource(m, {positionSec: 13.66, nowMs}, 1660, clock);
  expect(read(15000).phase).toBeCloseTo(0);
  expect(read(16000).phase).toBeCloseTo(0);
});

it("follows strong attacks through an accelerando without taking a single offbeat", () => {
  const lock = new TempoLock();
  const observation = (t: number, bpm: number, ago: number) =>
    lock.feed({...est(bpm,t), lastBeatAgoMs: ago, beatPhaseConfidence: 0.7}, t)!;
  observation(12000, 118.5, 190);
  const next = observation(18000, 118.9, 145);
  expect(next.bpm).toBeGreaterThan(119);
  expect(next.anchorMs).toBeCloseTo(17855);
  const p = 60000 / next.bpm;
  const flip = observation(24000, 119.3, (6145 + p/2) % p);
  expect(onBeat(flip.anchorMs, p, next.anchorMs)).toBeLessThan(10);
});

it("does not start a pulse from periodic energy without a beat phase", () => {
  const lock = new TempoLock();
  expect(lock.feed({...est(120, 12000), beatPhaseConfidence: 0.05}, 12000)).toBeNull();
  expect(lock.feed({...est(120, 18000), lastBeatAgoMs: null}, 18000)).toBeNull();
  expect(lock.feed(est(120, 24000), 24000)).not.toBeNull();
  expect(lock.feed(null, 30000)).not.toBeNull();
});

describe("LiveGridLock", () => {
  function steady() {
    const lock = new LiveGridLock();
    for (const t of [9000,12000,15000,18000]) lock.feed(grid(t), t);
    return lock;
  }

  it("requires two distinct eligible windows agreeing in both period and predicted phase", () => {
    for (const first of [
      { ...grid(9000), windowSeconds: 7.9 }, { ...grid(9000), confidence: 0.59 },
      { ...grid(9000), trailingGrid: false }, grid(9000, 60), grid(9000, 124),
      grid(9000, 120, 70), grid(12000),
    ]) {
      const lock = new LiveGridLock();
      expect(lock.feed(first, 9000)).toBeNull();
      expect(lock.feed(grid(12000), 12000)).toBeNull();
    }
    const lock = new LiveGridLock();
    expect(lock.feed(grid(9000, 113), 9100)).toBeNull();
    expect(lock.feed(null, 12000)).toBeNull();
    expect(lock.feed(grid(15000, 113), 15300)?.bpm).toBe(113);
  });

  it("releases a new lock after two misses and ignores the fallback's phase", () => {
    const lock = new LiveGridLock();
    lock.feed(grid(9000), 9000);
    expect(lock.feed(grid(12000), 12000)?.bpm).toBe(120);
    expect(lock.measured).toBe(true);
    expect(lock.feed({ ...grid(15000, 80), trailingGrid: false }, 15000)?.bpm).toBe(120);
    expect(lock.measured).toBe(false);
    expect(lock.feed(null, 18000)).toBeNull();
  });

  it("holds a confirmed beat through a ten second break but expires on prolonged silence", () => {
    const lock = steady();
    for (const t of [21000,24000,27000,30000]) {
      expect(lock.feed(null, t)?.anchorMs).toBe(t);
    }
    expect(lock.feed(null, 33000)).toBeNull();
    expect(steady().feed(grid(36000), 36000)).toBeNull();
    const resumed = steady();
    expect(resumed.feed(null, 28000)?.bpm).toBe(120);
    expect(resumed.feed(grid(30000), 30000)?.bpm).toBe(120);
  });

  it("keeps the confirmed beat while windows disagree, then switches once to the beat that is confirmed next", () => {
    const lock = steady();
    expect(lock.feed(grid(21000, 120, 250), 21000)?.anchorMs).toBe(21000);
    // Doubt: the old beat goes on, unmeasured, instead of disappearing.
    expect(lock.feed(grid(24000, 90, 100), 24000)?.anchorMs).toBe(24000);
    expect(lock.measured).toBe(false);
    expect(lock.feed(grid(27000, 120, 250), 27000)?.anchorMs).toBe(26750);
    expect(lock.measured).toBe(true);
    expect(lock.feed(null, 30000)?.anchorMs).toBe(29750);
  });

  it("does not carry a doubted beat beyond fifteen seconds without a new one", () => {
    const lock = steady();
    lock.feed(grid(21000, 90, 100), 21000);
    expect(lock.feed(grid(24000, 70, 300), 24000)?.bpm).toBe(120);
    expect(lock.feed(null, 30000)?.bpm).toBe(120);
    expect(lock.feed(null, 33000)).toBeNull();
  });

  it("clears both candidates and locks across playback boundaries", () => {
    for (const change of [{ generation: 2 }, { trackId: "other" }, { seekSerial: 2 }, { radioBeatEpoch: 1 }]) {
      const lock = steady();
      expect(lock.feed({ ...grid(21000), ...change }, 21000)).toBeNull();
      lock.reset();
      expect(lock.feed({ ...grid(24000), ...change }, 24000)).toBeNull();
    }
    expect(new LiveGridLock().feed(est(120, 9000), 9000)?.bpm).toBe(120);
  });
});

describe("radio model handover", () => {
  it("uses a gated window immediately and holds briefly through a late poll", () => {
    const lock = new LiveGridLock();
    const gated = { ...est(120, 1000), modelGrid: true, trailingGrid: true };
    expect(lock.feed(gated, 1000)?.bpm).toBe(120);
    expect(lock.feed(null, 2000)?.bpm).toBe(120);
    expect(lock.measured).toBe(false);
    expect(lock.feed(null, 9100)?.anchorMs).toBe(9000);
    expect(lock.feed(null, 15000)?.bpm).toBe(120);
    expect(lock.feed(null, 16100)).toBeNull();
  });
  it("accepts native phase on the same clock after a missed model deadline", () => {
    const lock = new LiveGridLock();
    const input = { ...est(120, 1000), trailingGrid: true };
    const first = lock.feed({ ...input, modelGrid: true }, 1000)!;
    const next = lock.feed(input, 2000)!;
    expect(lock.measured).toBe(true);
    expect(next.anchorMs - first.anchorMs).toBe(1000);
  });
  it("lets the light method take over from a model that went quiet, without a gap", () => {
    const lock = new LiveGridLock();
    lock.feed({ ...est(120, 1000), modelGrid: true, trailingGrid: true }, 1000);
    // The light method hears the beat half a period away.
    const shown = [4000, 7000, 10000, 13000].map(now => lock.feed(grid(now, 120, 250), now));
    expect(shown.every(Boolean)).toBe(true);
    expect(shown[3]!.anchorMs).toBe(12750);
    expect(lock.measured).toBe(true);
  });
  it("goes from the light method to the model without a gap or a jump, whatever the difference", () => {
    for (const [bpm, ago] of [[120, 60], [120, 250], [60, 500], [200, 100]]) {
      const lock = new LiveGridLock(), clock = new LivePhaseClock();
      let locked = null as ReturnType<LiveGridLock["feed"]>;
      const beats: number[] = [];
      let count = NaN;
      for (let now = 9000; now <= 40000; now += 10) {
        if (now % 3000 === 0) {
          locked = now < 21000 ? lock.feed(grid(now), now)
            : lock.feed({ ...grid(now, bpm, 21000 - ago), modelGrid: true }, now);
        }
        if (now < 12000) continue;
        expect(locked).not.toBeNull();
        const at = Math.floor(clock.at(now, locked!.anchorMs, locked!.bpm) + 1e-6);
        if (at > count) beats.push(now);
        // Never back.
        if (count === count) expect(at).toBeGreaterThanOrEqual(count);
        count = at;
      }
      const gaps = beats.slice(1).map((beat, i) => beat - beats[i]);
      const [short, long] = [Math.min(500, 60000 / bpm), Math.max(500, 60000 / bpm)];
      expect(Math.min(...gaps), `${bpm}/${ago}`).toBeGreaterThan(short * 0.75);
      expect(Math.max(...gaps), `${bpm}/${ago}`).toBeLessThan(long * 1.3);
      // On the model's beats in the end.
      const last = beats[beats.length - 1], off = (last - 21000 + ago) % (60000 / bpm);
      expect(Math.min(off, 60000 / bpm - off)).toBeLessThan(25);
    }
  });
});
