import { describe, expect, it } from "vitest";
import { beatSource, parseBeatGrid, resolveBeatModel } from "./beat-source";
import { trackWithStreamGrid } from "./stream-grid";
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
