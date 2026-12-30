import { describe, expect, it } from "vitest";
import { fitBeatCorrection, gridBeatPosition, gridBeatTimeMs, parseBeatGrid, resolveBeatModel, tempoFactor, type BeatGrid } from "./beat-source";
import { octaveCorrection, decideCorrection, delayConfirmed, fitTaps, BEAT_SET_MESSAGE, followLive, liveFix, liveFixForSong, liveGrid, rebaseLive, retimedBpm, savingRefused, TEMPO_REPLACED_MESSAGE } from "./beat-correction";
import { TAP_ANTICIPATION_MS, TAP_UNEVEN_MESSAGE } from "./tap-delay";
import { trackWithBeatCorrection } from "./stream-grid";
import type { Track } from "./types";

/** Seeded noise, so every run is the same. */
function noise(seed: number) {
  const uniform = () => (seed = (seed * 16807) % 2147483647) / 2147483647;
  for (let i = 0; i < 20; i++) uniform();
  return () => Math.sqrt(-2 * Math.log(uniform())) * Math.cos(2 * Math.PI * uniform());
}

/** A person tapping the beats they hear: song positions at tap time, early as people are, 20 ms jitter, a few slips. */
function tapper(beats: number[], delayMs: number, { jitter = 20, slips = [] as number[], seed = 7 } = {}) {
  const gauss = noise(seed);
  return beats.map((beat, i) => beat + delayMs - TAP_ANTICIPATION_MS + gauss() * jitter + (slips.includes(i) ? 170 : 0));
}

const PERIOD = 500;
/** The beats of the song as it really sounds. */
const truth = (i: number, period = PERIOD) => 20_000 + i * period;
const heard = (count = 12, period = PERIOD) => Array.from({ length: count }, (_, i) => truth(i, period));

function grid(period: number, phase: number, extra: Partial<BeatGrid> = {}): BeatGrid {
  const beatsMs = Array.from({ length: Math.ceil(60_000 / period) }, (_, i) => phase + i * period);
  return { bpm: 60000 / period, confidence: 0.9, firstBeatMs: phase, beatsPerBar: 4, downbeatOffsetMs: beatsMs[4]!, downbeatConfidence: 1,
    beatCount: beatsMs.length, sections: [{ startMs: phase, bpm: 60000 / period }], beatsMs, ...extra };
}
const sectionGrid = (period: number, phase: number) => grid(period, phase, { beatsMs: undefined });

/** Distance from each true beat to the nearest beat of a grid. */
const errorAt = (g: BeatGrid, t: number) => Math.abs(gridBeatTimeMs(g, Math.round(gridBeatPosition(g, t))) - t);
function tapsFor(delayMs: number, count = 12, period = PERIOD, options = {}) {
  const fit = fitTaps(tapper(heard(count, period), delayMs, options), delayMs);
  if (!fit.ok) throw new Error(fit.message);
  return fit.correction;
}

describe("fitting the taps", () => {
  it.each([0, 200, 2000])("finds the beat and the period through %i ms of output delay, jitter and slips", (delay) => {
    let found = 0;
    for (let seed = 1; seed <= 100; seed++) {
      const fit = fitTaps(tapper(heard(), delay, { seed, slips: [3, 9] }), delay);
      if (!fit.ok) continue;
      found++;
      const { referenceMs, periodMs } = fit.correction;
      expect(Math.abs(periodMs - PERIOD)).toBeLessThan(10);
      expect(Math.abs(referenceMs - (20_000 + Math.round((referenceMs - 20_000) / PERIOD) * PERIOD))).toBeLessThan(35);
    }
    expect(found).toBeGreaterThanOrEqual(95);
  });
  it("keeps the beat count across a missed and a doubled tap", () => {
    const taps = tapper(heard(14), 0);
    taps.splice(6, 1);
    taps.splice(3, 0, taps[3]! + 40);
    const fit = fitTaps(taps, 0);
    expect(fit.ok && Math.abs(fit.correction.periodMs - PERIOD) < 8).toBe(true);
  });
  it("refuses uneven or too few taps", () => {
    expect(fitTaps(tapper(heard(), 0, { jitter: 150 }), 0)).toEqual({ ok: false, message: TAP_UNEVEN_MESSAGE });
    expect(fitTaps(tapper(heard(), 0, { slips: [1, 3, 5, 7, 9] }), 0).ok).toBe(false);
    expect(fitTaps(tapper(heard(5), 0), 0)).toEqual({ ok: false, message: "Tap at least 8 times to set the beat." });
  });
});

describe("applying a correction to a grid", () => {
  it.each([["per-beat", grid], ["section", sectionGrid]] as const)("moves a shifted %s grid onto the taps", (_name, make) => {
    for (const delay of [0, 200, 2000]) {
      const wrong = make(PERIOD, 120), c = tapsFor(delay);
      const fit = fitBeatCorrection(wrong, c)!;
      expect(fit.factor).toBe(1);
      expect(fit.shiftMs).toBeLessThan(-90);
      for (const t of heard()) expect(errorAt(fit.grid, t)).toBeLessThan(30);
      expect(decideCorrection(wrong, wrong, c)).toEqual({ kind: "save", message: expect.stringMatching(/^Beat moved by 0\.1[123] s$/) });
      // The downbeat moves with its beat.
      expect(errorAt(fit.grid, fit.grid.downbeatOffsetMs!)).toBeLessThan(1);
    }
  });
  it.each([["per-beat", grid], ["section", sectionGrid]] as const)("turns a half-tempo %s grid into twice as fast, and back", (_name, make) => {
    const slow = make(PERIOD * 2, 0), c = tapsFor(200);
    const fast = fitBeatCorrection(slow, c)!;
    expect(fast.factor).toBe(2);
    expect(fast.grid.bpm).toBeCloseTo(120);
    for (const t of heard()) expect(errorAt(fast.grid, t)).toBeLessThan(30);
    expect(decideCorrection(slow, slow, c)).toEqual({ kind: "save", message: "Now twice as fast" });

    const doubled = make(PERIOD / 2, 0);
    const half = fitBeatCorrection(doubled, c)!;
    expect(half.factor).toBe(0.5);
    expect(half.grid.bpm).toBeCloseTo(120);
    for (const t of heard()) expect(errorAt(half.grid, t)).toBeLessThan(30);
    expect(gridBeatTimeMs(half.grid, 1) - gridBeatTimeMs(half.grid, 0)).toBeCloseTo(PERIOD);
    expect(decideCorrection(doubled, doubled, c).message).toBe("Now half as fast");
  });
  it("leaves a grid that already fits alone, and replaces a tempo no factor explains", () => {
    const right = grid(PERIOD, 0);
    expect(decideCorrection(right, right, tapsFor(200)).kind).toBe("fits");
    const other = grid(430, 0);
    expect(fitBeatCorrection(other, tapsFor(0))).toBeNull();
    expect(decideCorrection(other, other, tapsFor(0))).toEqual({ kind: "save", message: TEMPO_REPLACED_MESSAGE });
    expect([tempoFactor(500, 500), tempoFactor(1500, 500), tempoFactor(500, 1510), tempoFactor(500, 560)]).toEqual([1, 3, 1 / 3, null]);
  });
  it("keeps the local timing of a song whose tempo varies", () => {
    const beats = [0];
    for (let i = 1; i < 200; i++) beats.push(beats[i - 1]! + 480 + 30 * Math.sin(i / 12));
    const played = beats.slice(40, 52);
    const fit = fitTaps(tapper(played, 200, { jitter: 10 }), 200);
    expect(fit.ok).toBe(true);
    if (!fit.ok) return;
    const wrong = grid(480, 0, { beatsMs: beats.map(t => t + 130) });
    const next = fitBeatCorrection(wrong, fit.correction)!.grid;
    for (let i = 30; i < 64; i++) expect(next.beatsMs![i]! - next.beatsMs![i - 1]!).toBeCloseTo(beats[i]! - beats[i - 1]!);
    for (const t of played) expect(errorAt(next, t)).toBeLessThan(40);
  });
  it("is still right after the grid is replaced by one with another phase and level", () => {
    const c = tapsFor(2000);
    for (const replaced of [grid(PERIOD, 260), grid(PERIOD * 2, 90), grid(PERIOD / 2, 40), grid(501, 333)]) {
      const fit = fitBeatCorrection(replaced, c)!;
      for (const t of heard()) expect(errorAt(fit.grid, t)).toBeLessThan(40);
    }
  });
  it("is applied by the one parse every beat view uses, and never written into saved metadata", () => {
    const track = { id: "a", bpm: 120, provenance: { bpmAnalysis: { bpm: 120, confidence: 0.9, beatGrid: { firstBeatMs: 130, beatsPerBar: 4, sections: [{ startMs: 130, bpm: 120 }] } } } } as unknown as Track;
    const { track: corrected, tapped } = trackWithBeatCorrection(track, { referenceMs: 20_000, periodMs: 250 });
    expect(tapped).toBe(false);
    expect(parseBeatGrid(corrected.provenance)!.bpm).toBe(240);
    expect(errorAt(parseBeatGrid(corrected.provenance)!, 20_250)).toBeLessThan(0.001);
    expect(corrected.bpm).toBe(120);
    expect(parseBeatGrid(track.provenance)!.firstBeatMs).toBe(130);
    expect(trackWithBeatCorrection(track, null)).toEqual({ track, tapped: false });
  });
  const analysed = (bpm: number, confidence = 0.9) => ({ id: "a", provenance: { catalog: { id: 1 }, bpmAnalysis: { bpm, confidence, beatGrid: { firstBeatMs: 130, beatsPerBar: 4, sections: [{ startMs: 130, bpm }] } } } }) as unknown as Track;
  it.each([
    ["no analysis", { id: "a", provenance: {} } as unknown as Track], ["no provenance", { id: "a" } as unknown as Track],
    ["an analysis too unsure to show", analysed(120, 0.4)], ["an analysis at another tempo", analysed(140)],
  ])("follows the taps themselves with %s", (_name, track) => {
    const c = tapsFor(200), result = trackWithBeatCorrection(track, c);
    expect(result.tapped).toBe(true);
    const model = resolveBeatModel({ provenance: result.track.provenance });
    expect(model?.source).toBe("grid");
    const shown = parseBeatGrid(result.track.provenance)!;
    expect(Math.abs(shown.bpm - 120)).toBeLessThan(2.5);
    for (const t of heard()) expect(errorAt(shown, t)).toBeLessThan(40);
  });
  it("moves on to analysed beats that agree with the taps", () => {
    const { track, tapped } = trackWithBeatCorrection(analysed(120), tapsFor(200));
    expect(tapped).toBe(false);
    expect(parseBeatGrid(track.provenance)!.bpm).toBe(120);
    for (const t of heard()) expect(errorAt(parseBeatGrid(track.provenance)!, t)).toBeLessThan(30);
  });
  it("accepts any steady taps where there is no analysis to compare with", () => {
    const c = tapsFor(0), own = grid(430, 0);
    expect(decideCorrection(null, null, c)).toEqual({ kind: "save", message: BEAT_SET_MESSAGE });
    expect(decideCorrection(own, null, c)).toEqual({ kind: "save", message: BEAT_SET_MESSAGE });
    expect(decideCorrection(grid(PERIOD, 0), null, c).kind).toBe("fits");
  });
  it("tells a device that may not save from a failure to save", () => {
    expect(savingRefused(Object.assign(new Error("x"), { code: "TOKEN_SCOPE_DENIED" }))).toBe(true);
    expect(savingRefused(Object.assign(new Error("x"), { code: "FAILED", status: 403 }))).toBe(true);
    for (const other of [Object.assign(new Error("x"), { code: "UNREACHABLE", status: 0 }), new Error("disk full"), "text", null]) expect(savingRefused(other)).toBe(false);
  });
});

describe("live beats (radio), this session only", () => {
  it("uses a song's taps on its live tempo: the beat near them, only the tempo far away, nothing when they contradict", () => {
    const taps = tapsFor(200), far = 20_000 + 200 * PERIOD + 130;
    expect(Math.abs(liveFixForSong({ bpm: 60, atMs: 25_130 }, taps)!.offsetMs)).toBeGreaterThan(90);
    expect(liveFixForSong({ bpm: 60, atMs: far }, taps)).toEqual({ factor: 2, offsetMs: 0, beatMs: far });
    expect(liveFixForSong({ bpm: 140, atMs: 25_130 }, taps)).toBeNull();
  });
  it.each([
    ["shifted", PERIOD, 1], ["half tempo", PERIOD * 2, 2], ["double tempo", PERIOD / 2, 0.5],
  ] as const)("corrects a %s lock and keeps following it", (_name, period, factor) => {
    const lock = { bpm: 60000 / period, atMs: 15_130 };
    const fix = liveFix(lock, tapsFor(200))!;
    expect(fix.factor).toBe(factor);
    let held = fix;
    // Each poll the lock reports whichever of its own beats was last.
    for (let at = 20_000; at < 60_000; at += 1_700) {
      const next = followLive(held, { bpm: lock.bpm, atMs: lock.atMs + Math.floor((at - lock.atMs) / period) * period });
      held = next.fix;
      expect(next.lock.bpm).toBeCloseTo(120);
      expect(errorAt(liveGrid(next.lock), truth(Math.round((at - 20_000) / PERIOD)))).toBeLessThan(30);
    }
  });
  it.each([PERIOD, PERIOD * 2, PERIOD / 2])("keeps the tapped beats when another method counts one every %i ms", period => {
    for (const before of [PERIOD, PERIOD * 2, PERIOD / 2]) {
      if (Math.max(period / before, before / period) > 2) continue; // counts as another song
      const old = { bpm: 60000 / before, atMs: 15_130 };
      let held = followLive(liveFix(old, tapsFor(200))!, { ...old, atMs: 15_130 + 10 * PERIOD }).fix;
      // The other method is also off, by another amount.
      const lock = { bpm: 60000 / period * 1.004, atMs: 21_290 };
      held = rebaseLive(held, old.bpm, lock)!;
      for (let i = 0; i < 6; i++) {
        const next = followLive(held, { ...lock, atMs: lock.atMs + i * 60000 / lock.bpm });
        held = next.fix;
        expect(Math.abs(next.lock.bpm - 120)).toBeLessThan(1);
        expect(errorAt(liveGrid(next.lock), truth(Math.round((next.lock.atMs - 20_000) / PERIOD)))).toBeLessThan(40);
      }
    }
  });
  it("ends with the song: another tempo has nothing to do with the taps", () => {
    const fix = liveFix({ bpm: 120, atMs: 15_130 }, tapsFor(200))!;
    expect(rebaseLive(fix, 120, { bpm: 95, atMs: 21_000 })).toBeNull();
    expect(rebaseLive(fix, 120, { bpm: 170, atMs: 21_000 })).toBeNull();
  });
  it("has no fix for a tempo the lock cannot explain", () => {
    expect(liveFix({ bpm: 60000 / 430, atMs: 0 }, tapsFor(0))).toBeNull();
  });
});

it("trusts a saved delay only when the beat grid could not have been mistaken for it", () => {
  expect(delayConfirmed({ measuredDelayMs: 200, measuredMethod: "mic" })).toBe(true);
  expect(delayConfirmed({ measuredDelayMs: 0, measuredMethod: "tap-clicks" })).toBe(true);
  expect(delayConfirmed({ measuredDelayMs: 200, measuredMethod: "tap-beat" })).toBe(false);
  expect(delayConfirmed({ measuredDelayMs: null, measuredMethod: null })).toBe(false);
  expect(delayConfirmed(null)).toBe(false);
});

it("moves a printed BPM only to the corrected beat level", () => {
  expect(retimedBpm(120, 100)).toBe(100);
  expect(retimedBpm(64, 128)).toBe(128);
  expect(retimedBpm(128, 128.2)).toBe(128);
  expect(retimedBpm(174, 87)).toBe(87);
  expect(retimedBpm(64, null)).toBe(64);
});

it("saves half tempo after an earlier tap moves the first beat before zero", () => {
  const analysis = { bpm: 120, beatGrid: { firstBeatMs: 50, beatDeltasMs: [500, 500, 500, 500] } };
  const shown = parseBeatGrid({ bpmAnalysis: { ...analysis, beatCorrection: { referenceMs: 930, periodMs: 500 } } })!;
  expect(shown.firstBeatMs).toBe(-70);
  const beatCorrection = octaveCorrection(shown, 60, parseBeatGrid({ bpmAnalysis: analysis }));
  expect(beatCorrection.referenceMs).toBe(930);
  const reloaded = parseBeatGrid({ bpmAnalysis: { ...analysis, beatCorrection } })!;
  expect(reloaded.bpm).toBe(60);
  expect(reloaded.beatsMs).toEqual([-70, 930, 1930]);
});

it("reloads uneven measured beats after earlier taps and a half-tempo choice", () => {
  const track = { provenance: { bpmAnalysis: { bpm: 125, confidence: .9,
    beatGrid: { firstBeatMs: 50, beatDeltasMs: [420,420,480,480,480,480,480,480] } } } } as Track;
  const raw = parseBeatGrid(track.provenance)!;
  const shifted = trackWithBeatCorrection(track, { referenceMs: 770, periodMs: 420 });
  const shown = parseBeatGrid(shifted.track.provenance)!;
  expect(shown.firstBeatMs).toBe(-70);
  const saved = octaveCorrection(shown, 62.5, raw);
  const reload = trackWithBeatCorrection(track, saved);
  expect(reload.tapped).toBe(false);
  const grid = parseBeatGrid(reload.track.provenance)!;
  expect(grid.bpm).toBe(62.5);
  expect(grid.beatsMs).toEqual([-70, 770, 1730, 2690, 3650]);
});
