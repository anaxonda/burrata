import { describe, expect, it } from "vitest";
import { beatSource, gridBeatTimeMs, parseBeatGrid, resolveBeatModel } from "./beat-source";
import { keepShownGrid, preferAhead, streamGridForPlayback, trackWithStreamGrid } from "./stream-grid";
import type { Track } from "./types";

const track = { id: "t", title: "x", artist: "y", provenance: {} } as unknown as Track;
const grid = { version: 1, firstBeatMs: 480, beatsPerBar: 4, downbeatOffsetMs: 480, downbeatConfidence: 0.8, beatCount: 300, sections: [{ startMs: 480, bpm: 120 }] };
const analysis = { bpm: { bpm: 60, confidence: 0.9 }, beatGrid: grid };

describe("stream-content grid selection", () => {
  it("a stream grid becomes an exact grid model with bars (not live)", () => {
    const { track: t, origin } = trackWithStreamGrid(track, analysis);
    expect(origin).toBe("stream");
    const model = resolveBeatModel({ provenance: t.provenance })!;
    expect(model.source).toBe("grid");
    const s = beatSource(model, { positionSec: 0.48 + 2 * 0.5 + 0.1, nowMs: 0 }, 0);
    expect(s.bpm).toBe(120); expect(s.bar).toBe(1); expect(s.beatInBar).toBe(2);
  });
  it("uses the served clock even with a library grid, and respects model silence", () => {
    const lib = trackWithStreamGrid(track, analysis).track;
    const shifted = { beatGrid: { ...grid, firstBeatMs: 501 } };
    expect(parseBeatGrid(trackWithStreamGrid(lib, shifted, true).track.provenance)?.firstBeatMs).toBe(501);
    const silent = { beatGrid: { ...grid, version: 3, method: "beat-this-small0", beatCount: 0 } };
    expect(parseBeatGrid(trackWithStreamGrid(lib, silent, true).track.provenance)).toBeFalsy();
  });
  it("a library grid wins over the stream grid", () => {
    const lib = { ...track, provenance: { bpmAnalysis: { status: "complete", bpm: 100, confidence: 0.8, beatGrid: { ...grid, sections: [{ startMs: 480, bpm: 100 }] } } } } as unknown as Track;
    const r = trackWithStreamGrid(lib, analysis);
    expect(r.origin).toBe("library"); expect(r.track).toBe(lib); expect(parseBeatGrid(r.track.provenance)!.bpm).toBe(100);
  });
  it("no analysis, or an analysis without a grid, leaves the track for the live fallback", () => {
    expect(trackWithStreamGrid(track, null)).toEqual({ track, origin: null });
    expect(trackWithStreamGrid(track, { bpm: { bpm: 120, confidence: 0.9 } }).origin).toBeNull();
    expect(trackWithStreamGrid(track, { beatGrid: { ...grid, firstBeatMs: -5 } }).origin).toBeNull();
  });
});

it("uses the downloaded prefix only when it adds coverage and keeps later observations", () => {
  const peak = { min: -1, max: 1 };
  const observed = [peak, null, null, null, null, peak];
  expect(preferAhead(observed, [peak, peak, null])).toEqual([peak, peak, peak, peak, null, peak]);
  expect(preferAhead(observed, [null, null])).toBe(observed);
  expect(preferAhead(observed, [{min: 0, max: 2}])).toBe(observed);
});

it("projects a provisional grid ahead even when only BPM was cached", () => {
  const early = { beatGrid: { ...grid, beatCount: 3, beatDeltasMs: [500, 500] } };
  const selected = streamGridForPlayback({ bpm: analysis.bpm }, null, early);
  const parsed = parseBeatGrid(trackWithStreamGrid(track, selected).track.provenance)!;
  expect(gridBeatTimeMs(parsed, 24)).toBe(12480);
  expect(streamGridForPlayback(null, analysis, early)).toBe(analysis);
});

describe("Beat This! cached grids", () => {
  const precise = { method: "beat-this-small0", version: 2, firstBeatMs: 2000, beatCount: 5, beatDeltasMs: [500, 500, 70000, 500] };
  it("replaces a library grid and stays quiet before, between and after groups", () => {
    const old = trackWithStreamGrid(track, analysis).track;
    const t = trackWithStreamGrid(old, { beatGrid: precise }).track;
    const model = resolveBeatModel({ provenance: t.provenance })!;
    const strength = (positionSec: number) => beatSource(model, { positionSec, nowMs: 0 }, 0).confidence;
    expect([1, 2, 2.5, 12, 73, 80].map(strength)).toEqual([0, 1, 1, 0, 1, 0]);
  });
  it("keeps a rejected song silent even with a saved library grid", () => {
    const old = trackWithStreamGrid(track, analysis).track;
    const result = trackWithStreamGrid(old, { beatGrid: { ...precise, beatCount: 0, beatDeltasMs: [] } });
    expect(result.origin).toBe("stream");
    expect(parseBeatGrid(result.track.provenance)).toBeNull();
  });
});

it("keeps the song's grid while a seek reads it again, and never swaps it for a rougher one", () => {
  const model = trackWithStreamGrid(track, { beatGrid: { ...grid, version: 3, method: "beat-this-small0", beatCount: 4, beatDeltasMs: [500, 500, 500] } });
  const light = trackWithStreamGrid(track, analysis), none = trackWithStreamGrid(track, null);
  const held = { key: "song", chosen: model };
  expect(keepShownGrid(held, "song", none)).toBe(model);
  expect(keepShownGrid(held, "song", light)).toBe(model);
  expect(keepShownGrid(held, "other", none)).toBe(none);
  expect(keepShownGrid({ key: "song", chosen: light }, "song", model)).toBe(model);
  const silent = trackWithStreamGrid(track, { beatGrid: { ...grid, version: 3, method: "beat-this-small0", beatCount: 0 } });
  expect(keepShownGrid({ key: "song", chosen: silent }, "song", light)).toBe(silent);
});

it("keeps the model's beats when the separate tempo analysis withheld its BPM", () => {
  const beatGrid = { version: 3, method: "beat-this-small0", firstBeatMs: 200, beatsPerBar: 4, beatDeltasMs: Array(40).fill(600) };
  const { track, origin } = trackWithStreamGrid({ provenance: {} } as Track, { bpm: null, beatGrid });
  expect(origin).toBe("stream");
  expect(parseBeatGrid(track.provenance)?.sections[0].bpm).toBeCloseTo(100);
});
