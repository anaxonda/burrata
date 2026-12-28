import { describe, expect, it } from "vitest";
import { beatEnvelope, beatSource, effectiveStrength, gridBeatPosition, gridBeatTimeMs, levelBetween, liveBeatFrom, parseBeatGrid, parseBeatLevels, phraseSwell, PositionClock, pulseWeight, resolveBeatModel, shouldPulse } from "./beat-source";
import { parseBeatLatency, parseGridPlacement, parseBeatVariant, pulseLimits, BEAT_LATENCY_LIMIT_MS } from "./np-appearance";

const prov = (over: Record<string, unknown> = {}, bpm = 120) => ({ bpmAnalysis: { bpm, confidence: 0.9, beatGrid: { firstBeatMs: 500, beatsPerBar: 4, downbeatOffsetMs: 500, downbeatConfidence: 0.7, beatCount: 100, sections: [{ startMs: 500, bpm }], ...over } } });
const grid = (over = {}, bpm = 120) => resolveBeatModel({ provenance: prov(over, bpm) })!;
const at = (m: ReturnType<typeof grid>, sec: number, latency = 0) => beatSource(m, { positionSec: sec, nowMs: 0 }, latency);

describe("parseBeatGrid", () => {
  it("reads the analysed grid and rejects bad data", () => {
    expect(parseBeatGrid(prov())?.beatsPerBar).toBe(4);
    expect(parseBeatGrid({})).toBeNull();
    expect(parseBeatGrid({ bpmAnalysis: { status: "unavailable", bpm: 120, beatGrid: { firstBeatMs: 0 } } })).toBeNull();
    expect(parseBeatGrid(prov({ firstBeatMs: -5 }))).toBeNull();
    expect(parseBeatGrid(prov({ beatsPerBar: 99 }))?.beatsPerBar).toBe(4);
    expect(parseBeatGrid(prov({ sections: [] }))?.sections).toEqual([{ startMs: 500, bpm: 120 }]);
  });
});

describe("grid phase", () => {
  it("is 0 on a beat and half-way between beats (120 BPM = 500 ms)", () => {
    const m = grid();
    expect(at(m, 0.5).phase).toBeCloseTo(0, 5);
    expect(at(m, 0.75).phase).toBeCloseTo(0.5, 5);
    expect(at(m, 0.75).msSinceBeat).toBeCloseTo(250, 3);
    expect(at(m, 1.0).beat).toBe(1);
  });
  it("counts beats in the bar from the downbeat and bars from 1", () => {
    const m = grid();
    const s = at(m, 0.5 + 4 * 0.5 + 0.1); // beat 4 = downbeat of bar 2
    expect(s.beatInBar).toBe(0); expect(s.downbeat).toBe(true); expect(s.bar).toBe(2);
    expect(at(m, 0.5 + 0.5 * 6 + 0.01).beatInBar).toBe(2);
  });
  it("honours a downbeat that is not the first beat", () => {
    const m = grid({ downbeatOffsetMs: 1500 }); // beat 2 is the downbeat
    expect(at(m, 1.55).beatInBar).toBe(0); expect(at(m, 1.55).bar).toBe(1);
    expect(at(m, 0.55).bar).toBeNull(); // before the first downbeat
  });
  it("follows tempo sections piecewise and round-trips beat times", () => {
    const g = parseBeatGrid(prov({ sections: [{ startMs: 500, bpm: 120 }, { startMs: 4500, bpm: 60 }] }))!;
    expect(gridBeatPosition(g, 4500)).toBeCloseTo(8, 6);
    expect(gridBeatPosition(g, 6500)).toBeCloseTo(10, 6);
    for (const n of [0, 3, 8, 9, 12]) expect(gridBeatPosition(g, gridBeatTimeMs(g, n))).toBeCloseTo(n, 6);
    const m = resolveBeatModel({ provenance: prov({ sections: [{ startMs: 500, bpm: 120 }, { startMs: 4500, bpm: 60 }] }) })!;
    expect(at(m, 5.5).bpm).toBe(60);
  });
  it("shifts by the latency offset: later visuals read an earlier position", () => {
    const m = grid();
    expect(at(m, 1.0, 100).msSinceBeat).toBeCloseTo(400, 3);
    expect(at(m, 1.0, -100).msSinceBeat).toBeCloseTo(100, 3);
  });
  it("extrapolates before the first beat without NaN", () => {
    const s = at(grid(), 0.1);
    expect(Number.isFinite(s.phase)).toBe(true); expect(s.phase).toBeGreaterThanOrEqual(0); expect(s.phase).toBeLessThan(1);
  });
});

describe("live phase", () => {
  const est = { generation: 1, seekSerial: 0, trackId: "t", bpm: 120, confidence: 0.8, windowSeconds: 12, lastBeatAgoMs: 100, beatPhaseConfidence: 0.6 };
  it("predicts the next beat from the last beat time and period", () => {
    const live = liveBeatFrom(est, 10_000)!; // last beat at 9900
    const m = resolveBeatModel({ live })!;
    const s = (now: number, lat = 0) => beatSource(m, { positionSec: 0, nowMs: now }, lat);
    expect(m.source).toBe("live");
    expect(s(9900).phase).toBeCloseTo(0, 6);
    expect(s(10_150).phase).toBeCloseTo(0.5, 6);
    expect(s(10_400).beat).toBe(1);
    expect(s(10_150, 50).msSinceBeat).toBeCloseTo(200, 3);
    expect(s(10_000).confidence).toBe(0.8) // phase concentration 0.6 is past the full-confidence point, so the tempo confidence (0.8) rules;
    expect(s(10_000).bar).toBeNull();
  });
  it("needs a beat phase and a sane tempo", () => {
    expect(liveBeatFrom({ ...est, lastBeatAgoMs: null }, 0)).toBeNull();
    // Tempo-only (streaming: BPM but no beat phase): the effects views still get a free-running model, capped at Subtle confidence.
    const tempo = liveBeatFrom({ ...est, lastBeatAgoMs: null, beatPhaseConfidence: null, confidence: 0.9, bpm: 83 }, 5_000, 4, true)!;
    expect(tempo.bpm).toBe(83); expect(tempo.confidence).toBeLessThanOrEqual(0.45); expect(effectiveStrength("strong", tempo.confidence)).toBe("subtle");
    const src = beatSource(resolveBeatModel({ live: tempo })!, { positionSec: 0, nowMs: 5_000 + 1000 }, 0);
    expect(src.source).toBe("live"); expect(src.bpm).toBe(83); expect(src.msSinceBeat).toBeGreaterThanOrEqual(0); expect(src.msSinceBeat).toBeLessThan(src.periodMs);
    expect(liveBeatFrom({ ...est, bpm: 10, lastBeatAgoMs: null }, 0, 4, true)).toBeNull();
    // Real music folds to a modest phase concentration: 0.25 must still drive the effects (rescaled), noise-level (<=0.1) falls back to tempo-only.
    const music = liveBeatFrom({ ...est, confidence: 0.9, beatPhaseConfidence: 0.25 }, 0, 4, true)!;
    expect(music.confidence).toBeGreaterThanOrEqual(0.3); expect(music.lastBeatAtMs).toBe(-100);
    const noise = liveBeatFrom({ ...est, confidence: 0.9, beatPhaseConfidence: 0.05 }, 7, 4, true)!;
    expect(noise.lastBeatAtMs).toBe(7); expect(noise.confidence).toBeLessThanOrEqual(0.45);
    expect(liveBeatFrom({ ...est, beatPhaseConfidence: 0.05 }, 0)).not.toBeNull(); // grid view path unchanged: needs a real phase value
    expect(liveBeatFrom({ ...est, bpm: 10 }, 0)).toBeNull();
  });
  it("prefers the grid when the track is analysed", () => {
    expect(resolveBeatModel({ provenance: prov(), live: liveBeatFrom(est, 0) })!.source).toBe("grid");
    expect(resolveBeatModel({})).toBeNull();
  });
});

describe("strength and rules", () => {
  it("fades effects at low confidence", () => {
    expect(effectiveStrength("strong", 0.9)).toBe("strong");
    expect(effectiveStrength("strong", 0.45)).toBe("subtle");
    expect(effectiveStrength("strong", 0.2)).toBe("off");
    expect(effectiveStrength("off", 1)).toBe("off");
    expect(effectiveStrength("subtle", NaN)).toBe("off");
  });
  it("pulses every other beat on Subtle above 180 BPM, every beat otherwise", () => {
    expect(shouldPulse({ beat: 0, bar: 1, beatInBar: 1, bpm: 200 }, "subtle")).toBe(false);
    expect(shouldPulse({ beat: 0, bar: 1, beatInBar: 2, bpm: 200 }, "subtle")).toBe(true);
    expect(shouldPulse({ beat: 0, bar: 1, beatInBar: 1, bpm: 200 }, "strong")).toBe(true);
    expect(shouldPulse({ beat: 0, bar: 1, beatInBar: 1, bpm: 170 }, "subtle")).toBe(true);
    expect(shouldPulse({ beat: 0, bar: 1, beatInBar: 0, bpm: 120 }, "off")).toBe(false);
    // Unknown bars: the beat number of the grid, whatever position the ring shows.
    expect(shouldPulse({ beat: 4, bar: null, beatInBar: 1, bpm: 200 }, "subtle")).toBe(true);
    expect(shouldPulse({ beat: 5, bar: null, beatInBar: 2, bpm: 200 }, "subtle")).toBe(false);
  });
  it("keeps the pulse small and soft, the downbeat only slightly stronger", () => {
    expect(pulseLimits("strong", false).scale).toBeLessThanOrEqual(0.03);
    expect(pulseLimits("strong", true)).toEqual({ scale: 0, opacity: 0 });
    expect(beatEnvelope(-5, 500)).toBe(0);
    expect(beatEnvelope(30, 500)).toBeCloseTo(1, 6);
    expect(beatEnvelope(30 + 240, 500)).toBeCloseTo(0, 6);
    expect(beatEnvelope(10, 500)).toBeLessThan(0.4); // eased attack, no hard edge
    expect(pulseWeight(true)).toBeGreaterThan(pulseWeight(false));
    expect(pulseWeight(true) / pulseWeight(false)).toBeLessThan(1.5);
    // decay never exceeds 240 ms and shrinks at fast tempos
    expect(beatEnvelope(30 + 120, 150)).toBe(0);
  });
  it("swells over the first bar of every 8th bar (Strong) or 16th (Subtle)", () => {
    const s = (bar: number, beatInBar = 2, phase = 0) => phraseSwell({ bar, beatInBar, phase, beatsPerBar: 4 }, "strong");
    expect(s(1)).toBeCloseTo(1, 6); expect(s(2)).toBe(0); expect(s(9)).toBeGreaterThan(0.9); expect(s(1, 0)).toBeCloseTo(0, 6);
    expect(phraseSwell({ bar: 9, beatInBar: 2, phase: 0, beatsPerBar: 4 }, "subtle")).toBe(0);
    expect(phraseSwell({ bar: 17, beatInBar: 2, phase: 0, beatsPerBar: 4 }, "subtle")).toBeCloseTo(1, 6);
    expect(phraseSwell({ bar: null, beatInBar: 2, phase: 0, beatsPerBar: 4 }, "strong")).toBe(0);
  });
});

describe("PositionClock", () => {
  it("extrapolates while playing, snaps on seeks, blends small drift, freezes on pause", () => {
    const c = new PositionClock();
    c.update(10, 1000, true);
    expect(c.at(1500)).toBeCloseTo(10.5, 6);
    c.update(10.52, 1500, true); // 20 ms ahead: blended
    expect(c.at(1500)).toBeCloseTo(10.504, 3);
    c.update(60, 2000, true); // seek
    expect(c.at(2000)).toBe(60);
    c.update(61, 3000, false);
    expect(c.at(9000)).toBe(61);
  });
});

describe("settings parsing", () => {
  it("clamps the latency offset to +-2 s and ignores junk", () => {
    expect(parseBeatLatency("9999")).toBe(BEAT_LATENCY_LIMIT_MS);
    expect(parseBeatLatency("-99999")).toBe(-BEAT_LATENCY_LIMIT_MS);
    expect(parseBeatLatency("42.4")).toBe(42);
    expect(parseBeatLatency("abc")).toBe(0);
    expect(parseBeatLatency(null)).toBe(0);
  });
  it("parses placement and variants with safe defaults", () => {
    expect(parseGridPlacement("across")).toBe("across");
    expect(parseGridPlacement("full")).toBe("full");
    expect(parseGridPlacement("x")).toBe("bar");
    expect(parseBeatVariant("b")).toBe("b");
    expect(parseBeatVariant("z")).toBeNull();
  });

  it("per-beat storage follows a drifting recording where sections cannot", () => {
    // 120 -> 126 BPM linear over 180 s: true beat times by integrating the tempo.
    const truth: number[] = []; let t = 480;
    while (t < 179_000) { truth.push(t); t += 60000 / (120 + 6 * (t / 1000) / 180); }
    const deltas = truth.slice(1).map((b, i) => Math.round(b) - Math.round(truth[i]!));
    const sectioned = { version: 1, firstBeatMs: 480, beatsPerBar: 4, downbeatOffsetMs: 480, downbeatConfidence: 0.8, beatCount: truth.length, sections: [{ startMs: 480, bpm: 123.09 }] };
    const prov = (extra: object) => ({ bpmAnalysis: { status: "complete", bpm: 123.09, confidence: 0.9, beatGrid: { ...sectioned, ...extra } } });
    const worst = (g: NonNullable<ReturnType<typeof parseBeatGrid>>) => Math.max(...truth.map((tt, k) => Math.abs(gridBeatTimeMs(g, k) - tt)));
    const old = parseBeatGrid(prov({}))!, exact = parseBeatGrid(prov({ beatDeltasMs: deltas }))!;
    expect(worst(old)).toBeGreaterThan(500);
    expect(worst(exact)).toBeLessThan(2);
    // position <-> time round trip, and extrapolation past both ends with the end intervals
    expect(gridBeatPosition(exact, truth[100]! + 10)).toBeCloseTo(100 + 10 / (truth[101]! - truth[100]!), 1);
    expect(gridBeatPosition(exact, gridBeatTimeMs(exact, 250.5))).toBeCloseTo(250.5, 6);
    expect(gridBeatPosition(exact, 0)).toBeLessThan(0);
    expect(gridBeatTimeMs(exact, truth.length + 3)).toBeGreaterThan(truth[truth.length - 1]!);
    const s = beatSource(resolveBeatModel({ provenance: prov({ beatDeltasMs: deltas }) })!, { positionSec: truth[200]! / 1000 + 0.05, nowMs: 0 }, 0);
    expect(s.beat).toBe(200); expect(s.bpm).toBeGreaterThan(123); expect(s.bpm).toBeLessThan(126.5);
  });
});

it("never rewinds across a grid beat when correcting a late position sample", () => {
  const clock = new PositionClock();
  clock.update(0, 0, true);
  clock.update(0.44, 505, true);
  expect(clock.at(505)).toBeGreaterThanOrEqual(0.505);
  expect(clock.at(1005)).toBeLessThan(1.005);
});

it("keeps the pulse but withholds bar accents on ambiguous downbeats", () => {
  for (const m of [grid({downbeatConfidence: 0.01}), grid({downbeatOffsetMs: null})]) {
    const s = at(m, 0.5);
    expect(s.phase).toBe(0);
    expect(s.downbeat).toBe(false);
    expect(s.bar).toBeNull();
    expect(phraseSwell(s, "strong")).toBe(0);
  }
});

it("does not replace an uncertain whole grid with a free-running live pulse", () => {
  const provenance = prov();
  provenance.bpmAnalysis.confidence = 0.54;
  const live = { bpm: 120, confidence: 1, beatsPerBar: 4, lastBeatAtMs: 0 };
  expect(resolveBeatModel({ provenance, live })).toBeNull();
  expect(parseBeatGrid(provenance)).not.toBeNull();
});

describe("beat levels", () => {
  const levels = (over: unknown) => parseBeatLevels(prov({ levels: over }));
  it("reads levels and ignores songs without them or with bad data", () => {
    expect(levels({ startMs: 21, values: "#[" })).toEqual({ startMs: 21, values: "#[" });
    for (const bad of [undefined, null, {}, { startMs: 0, values: "" }, { startMs: "0", values: "#" }, { startMs: 0, values: 3 }]) expect(levels(bad)).toBeNull();
    expect(parseBeatLevels(undefined)).toBeNull();
  });
  it("finds a hit on the clock of the beats, moved with an encoder's offset", () => {
    const values = "#".repeat(45) + "[" + "#".repeat(44);
    expect(levelBetween({ startMs: 0, values }, 1.001, 1.02)).toBe(1);
    expect(levelBetween({ startMs: 0, values }, 0.9, 0.99)).toBe(0);
    expect(levelBetween({ startMs: 100, values }, 1.001, 1.02)).toBe(0);
    expect(levelBetween({ startMs: 100, values }, 1.101, 1.12)).toBe(1);
  });
  it("keeps a hit visible in a wide bar and is empty outside the song", () => {
    const values = "#".repeat(45) + "[" + "#".repeat(44);
    expect(levelBetween({ startMs: 0, values }, 0.95, 1.05)).toBeGreaterThan(0.6);
    expect(levelBetween({ startMs: 0, values }, 2.5, 2.6)).toBeNull();
    expect(levelBetween({ startMs: 0, values }, -1, -0.5)).toBeNull();
  });
});
