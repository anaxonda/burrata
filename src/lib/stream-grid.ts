import { parseBeatGrid } from "./beat-source";
import type { Track } from "./types";

/** Beat grid of a whole-track stream analysis (same compact shape as a library track's `bpmAnalysis.beatGrid`). */
export interface StreamGridAnalysis {
  bpm?: { bpm: number; confidence: number } | null;
  beatGrid?: { version?: number; firstBeatMs: number; beatsPerBar?: number; downbeatOffsetMs?: number | null; downbeatConfidence?: number; beatCount?: number; sections?: { startMs: number; bpm: number }[]; beatDeltasMs?: number[] } | null;
}

export type BeatGridOrigin = "library" | "stream" | null;

/**
 * Grid precedence for the beat views: a library grid on the track, else the grid of the cached whole-track analysis of this stream's audio
 * content (the caller only passes an analysis already verified against the playing provider, source and audio variant), else null so the
 * views fall back to live tempo. Returns the track the beat views should read (a copy with the stream grid in `provenance.bpmAnalysis`).
 */
export function trackWithStreamGrid(track: Track, analysis: StreamGridAnalysis | null | undefined): { track: Track; origin: BeatGridOrigin } {
  if (parseBeatGrid(track.provenance)) return { track, origin: "library" };
  const grid = analysis?.beatGrid;
  if (!grid) return { track, origin: null };
  const bpm = grid.sections?.[0]?.bpm ?? analysis?.bpm?.bpm;
  const prov = (track.provenance && typeof track.provenance === "object" ? track.provenance : {}) as Record<string, unknown>;
  const candidate: Track = { ...track, provenance: { ...prov, bpmAnalysis: { source: "stream analysis", status: "complete", bpm, confidence: analysis?.bpm?.confidence ?? 0.6, beatGrid: grid } } as Track["provenance"] };
  return parseBeatGrid(candidate.provenance) ? { track: candidate, origin: "stream" } : { track, origin: null };
}
