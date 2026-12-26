import { describe, expect, it } from "vitest";
import { BeatHandover } from "./beat-handover";
import type { BeatModel, BeatSource } from "./beat-source";

const live = (bpm: number, lastBeatAtMs: number): BeatModel => ({ source: "live", live: { bpm, confidence: 1, lastBeatAtMs, beatsPerBar: 4 } });
const grid = (bpm: number, first: number, to = 60000): BeatModel => {
  const beatsMs = Array.from({ length: Math.floor((to - first) * bpm / 60000) + 1 }, (_, i) => first + i * 60000 / bpm);
  return { source: "grid", cum: [0], grid: { bpm, confidence: 1, firstBeatMs: first, beatsPerBar: 4, downbeatOffsetMs: null, downbeatConfidence: 0,
    beatCount: beatsMs.length, sections: [{ startMs: first, bpm }], beatsMs, bounded: true } };
};
/** Play `from`..`to` ms at 60 fps, choosing the source per moment. */
function play(from: number, to: number, model: (ms: number) => BeatModel, handover = new BeatHandover(), owner = "song") {
  const frames: { ms: number; src: BeatSource }[] = [];
  for (let ms = from; ms < to; ms += 1000 / 60) frames.push({ ms, src: handover.at(model(ms), owner, { positionSec: ms / 1000, nowMs: ms }, 0) });
  const pulses = frames.filter((f, i) => i > 0 && f.src.msSinceBeat < frames[i - 1]!.src.msSinceBeat).map(f => f.ms);
  const bar = frames.map(f => f.src.beatInBar + f.src.phase);
  const jump = Math.max(...bar.slice(1).map((v, i) => { const d = Math.abs(v - bar[i]!) % 4; return Math.min(d, 4 - d); }));
  return { frames, pulses, gaps: pulses.slice(1).map((t, i) => t - pulses[i]!), jump };
}

describe("moving from the quick beat to the whole-song grid", () => {
  it("eases a small phase difference over a few beats, with no missing, extra or jumping beat", () => {
    const quick = live(120, 0), whole = grid(120, 100);
    const { pulses, gaps, jump } = play(5000, 15000, ms => ms < 9730 ? quick : whole);
    expect(Math.min(...gaps)).toBeGreaterThan(450); expect(Math.max(...gaps)).toBeLessThan(560);
    expect(jump).toBeLessThan(0.06);
    expect(Math.abs((pulses[pulses.length - 1]! + 150) % 500 - 250)).toBeLessThan(20);
  });
  it("changes over once, on a beat of the new source, when they are half a beat apart", () => {
    const quick = live(120, 0), whole = grid(120, 250);
    const { pulses, gaps, frames } = play(5000, 15000, ms => ms < 9100 ? quick : whole);
    expect(gaps.filter(g => Math.abs(g - 500) > 20)).toHaveLength(1);
    expect(Math.min(...gaps)).toBeGreaterThan(230); expect(Math.max(...gaps)).toBeLessThan(770);
    const after = pulses.filter(t => t > 9300);
    expect(after.every(t => { const d = (t - 250) % 500; return Math.min(d, 500 - d) < 20; })).toBe(true);
    expect(frames.every(f => f.src.confidence >= 0.3)).toBe(true);
  });
  it.each([[100, 200], [200, 100]])("changes over once from %i to %i a minute", (from, to) => {
    const { frames, gaps } = play(5000, 15000, ms => ms < 9100 ? live(from, 0) : grid(to, 40));
    const tempos = frames.map(f => Math.round(f.src.bpm)).filter((b, i, all) => b !== all[i - 1]);
    expect(tempos).toEqual([from, to]);
    const at = frames.find(f => Math.round(f.src.bpm) === to)!;
    expect(at.src.phase).toBeLessThan(0.1);
    expect(Math.max(...gaps)).toBeLessThan(60000 / Math.min(from, to) + 60000 / to + 20);
  });
  it("starts at once after a seek, in another song, or where the new source has no beat", () => {
    const handover = new BeatHandover(), whole = grid(120, 250, 30000);
    handover.at(live(120, 0), "a", { positionSec: 5, nowMs: 0 }, 0);
    expect(handover.at(whole, "b", { positionSec: 5.01, nowMs: 0 }, 0).source).toBe("grid");
    handover.at(live(120, 0), "b", { positionSec: 20, nowMs: 0 }, 0);
    expect(handover.at(whole, "b", { positionSec: 10, nowMs: 0 }, 0).source).toBe("grid");
    handover.at(live(120, 0), "b", { positionSec: 50, nowMs: 0 }, 0);
    expect(handover.at(whole, "b", { positionSec: 50.01, nowMs: 0 }, 0).confidence).toBe(0);
  });
  it("keeps a known bar as it is", () => {
    const whole = grid(120, 0);
    if (whole.source === "grid") Object.assign(whole.grid, { downbeatOffsetMs: 0, downbeatConfidence: 1 });
    const { frames } = play(5000, 11900, ms => ms < 9010 ? live(120, 500) : whole);
    const last = frames[frames.length - 1]!;
    expect([last.src.bar, last.src.beatInBar]).toEqual([Math.floor(last.ms / 2000) + 1, Math.floor(last.ms / 500) % 4]);
  });
});
