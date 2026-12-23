import { describe, expect, it } from "vitest";
import { beatSource, liveBeatFrom, resolveBeatModel } from "./beat-source";
import { correctSpin, spinLockFor, spinTarget, stepsPerTurn, wrapAngle, SPIN_UPDATE_MS, SMALL_RATE, type SpinLock, type SpinState } from "./spin-lock";

type Src = Parameters<typeof spinTarget>[1];
/** A song whose beat position is `beats(t)`; `bar` null = bar number unknown (live). */
const song = (bpm: number, beatsPerBar = 4, opts: { known?: boolean; offset?: (t: number) => number; bpmAt?: (t: number) => number } = {}) => {
  const beats = (t: number) => {
    if (!opts.bpmAt) return t * bpm / 60 + (opts.offset?.(t) ?? 0);
    let b = 0; for (let x = 0; x < t; x += 0.05) b += opts.bpmAt(x) / 60 * Math.min(0.05, t - x);
    return b;
  };
  return (t: number): Src => {
    const b = beats(t), n = Math.floor(b + 1e-9);
    return { bpm: opts.bpmAt?.(t) ?? bpm, phase: Math.max(0, b - n), beatInBar: ((n % beatsPerBar) + beatsPerBar) % beatsPerBar, beatsPerBar, bar: opts.known === false ? null : Math.floor(n / beatsPerBar) + 1 };
  };
};

/** Drive the controller as the view does: one speed per update, the disc integrates it. */
function run(lock: SpinLock, at: (t: number) => Src, seconds: number, start = 0) {
  const dt = SPIN_UPDATE_MS / 1000;
  let angle = start, state: SpinState = { speed: 0, error: 0 }, t = 0;
  const log: { t: number; angle: number; speed: number; omega: number; error: number }[] = [];
  for (; t < seconds - 1e-9; t += dt) {
    const target = spinTarget(lock, at(t));
    state = correctSpin(state, angle, target);
    log.push({ t, angle, speed: state.speed, omega: target.omega, error: wrapAngle(target.deg - angle, target.period) });
    angle += state.speed * dt;
  }
  return log;
}
const worst = (log: { t: number; error: number }[], after: number, before = Infinity) => Math.max(...log.filter(e => e.t >= after && e.t < before).map(e => Math.abs(e.error)));

describe("record spin lock", () => {
  it("applies only to follow-tempo choices at ×1", () => {
    expect(spinLockFor("bar", 1)).toBe("bar");
    expect(spinLockFor("bars2", 1)).toBe("bars2");
    expect(spinLockFor("beat", 1)).toBe("beat");
    expect(spinLockFor("bar", 1.25)).toBeNull();
    expect(spinLockFor("record", 1)).toBeNull();
    expect(spinLockFor("still", 1)).toBeNull();
  });
  it("uses the ring's angle: a quarter turn per beat in 4/4, a third in 3/4, half as fast over two bars", () => {
    for (let beat = 0; beat < 4; beat++) expect(spinTarget("bar", song(120)(beat * 0.5)).deg).toBeCloseTo(beat * 90);
    expect(spinTarget("bar", song(120, 3)(0.5)).deg).toBeCloseTo(120);
    expect(spinTarget("bars2", song(120)(2.5)).deg).toBeCloseTo(225); // second beat of the second bar
    expect(spinTarget("bar", song(120)(0)).omega).toBeCloseTo(180);
    expect(spinTarget("bars2", song(120)(0)).omega).toBeCloseTo(90);
  });
  it("locks from any start angle to under 3 degrees on the beats, 60 to 180 BPM, and never turns backwards", () => {
    for (const lock of ["bar", "bars2", "beat"] as const) for (const bpm of [60, 87, 120, 128, 180]) for (let start = 0; start < 360; start += 37) {
      const log = run(lock, song(bpm), 20, start);
      expect(worst(log, 9)).toBeLessThan(3);
      expect(Math.min(...log.map(e => e.speed))).toBeGreaterThan(0);
    }
  });
  it("eases a large error in about two seconds at ordinary tempos, without sudden speed changes", () => {
    for (const start of [90, 180, 270]) {
      const log = run("bar", song(120), 8, start);
      expect(worst(log, 2.5)).toBeLessThan(12);
      for (let i = 1; i < log.length; i++) expect(Math.abs(log[i]!.speed - log[i - 1]!.speed)).toBeLessThanOrEqual(log[i]!.omega * 0.36);
    }
  });
  it("corrects small errors by at most 4% and holds still inside the dead zone", () => {
    const log = run("bar", song(120), 10, -6);
    for (const e of log.slice(1)) expect(Math.abs(e.speed / e.omega - 1)).toBeLessThanOrEqual(SMALL_RATE + 1e-9);
    expect(worst(log, 4)).toBeLessThan(1.5);
    for (const e of run("bar", song(120), 5, 0.5)) expect(e.speed).toBe(e.omega);
  });
  it("follows tempo drift", () => {
    const log = run("bar", song(120, 4, { bpmAt: t => 120 + 6 * Math.sin(t / 10) }), 60);
    expect(worst(log, 3)).toBeLessThan(3);
  });
  it("re-aligns gently after a seek and after the one moves by a beat", () => {
    for (const jump of [1, 2.5, -1]) for (const lock of ["bar", "bars2"] as const) {
      const log = run(lock, song(124, 4, { offset: t => t >= 20 ? jump : 0 }), 40);
      expect(worst(log, 10, 20)).toBeLessThan(3);
      expect(worst(log, 27)).toBeLessThan(3);
      expect(Math.min(...log.map(e => e.speed))).toBeGreaterThan(0);
    }
  });
  it("keeps the nearer half in two-bar mode when the bar number is unknown", () => {
    // A re-estimate shifts the count by a whole bar: nothing moves.
    const log = run("bars2", song(120, 4, { known: false, offset: t => t >= 10 ? 4 : 0 }), 20, 180);
    for (const e of log) expect(e.speed).toBe(e.omega);
    // One beat of shift: an eighth of a turn, not five eighths.
    const shifted = run("bars2", song(120, 4, { known: false, offset: t => t >= 10 ? 1 : 0 }), 20);
    expect(Math.max(...shifted.map(e => Math.abs(e.error)))).toBeLessThanOrEqual(45.01);
    expect(worst(shifted, 14)).toBeLessThan(3);
  });
  it("catches up again after a beat was lost and found elsewhere", () => {
    const found = run("bar", song(100), 10, 0);
    const end = found[found.length - 1]!;
    // Unlocked for 7 s at the last speed, slightly off the real tempo, then locked again.
    const again = run("bar", song(100), 20, end.angle + end.speed * 7.6);
    expect(worst(again, 8)).toBeLessThan(3);
  });
  it("does not drift over ten minutes", () => {
    for (const lock of ["bar", "bars2"] as const) expect(worst(run(lock, song(127.3), 600), 10)).toBeLessThan(3);
  });
  it("works with the real beat sources: stored 3/4 grid and live estimate", () => {
    const grid = resolveBeatModel({ provenance: { bpmAnalysis: { status: "complete", bpm: 90, confidence: 0.9, beatGrid: { firstBeatMs: 500, beatsPerBar: 3, downbeatOffsetMs: 500, downbeatConfidence: 0.9, sections: [] } } } })!;
    const at = (t: number) => beatSource(grid, { positionSec: t, nowMs: 0 }, 200);
    const log = run("bar", at, 30, 300);
    expect(worst(log, 8)).toBeLessThan(3);
    expect(spinTarget("bar", at(0.7 + 2 / 3)).deg).toBeCloseTo(120);
    const live = resolveBeatModel({ live: liveBeatFrom({ bpm: 120, confidence: 0.9, lastBeatAgoMs: 0, beatPhaseConfidence: 0.4 } as never, 0) })!;
    expect(spinTarget("bars2", beatSource(live, { positionSec: 1, nowMs: 1000 }, 0)).period).toBe(180);
  });
  it("steps about 30 times a second on a grid that contains every beat position", () => {
    for (const seconds of [1, 2, 3, 4, 8]) {
      const n = stepsPerTurn(seconds);
      expect(n % 12).toBe(0);
      expect(n).toBeGreaterThanOrEqual(48);
      if (seconds >= 1.6) expect(Math.abs(n / seconds - 30)).toBeLessThanOrEqual(6);
    }
  });
});
