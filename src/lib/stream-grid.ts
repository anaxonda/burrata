import { fitBeatCorrection, MIN_GRID_CONFIDENCE, parseBeatGrid, parseBeatLevels, type BeatCorrection } from "./beat-source";
import type { Track } from "./types";

/** Beat grid of a whole-track stream analysis (same compact shape as a library track's `bpmAnalysis.beatGrid`). */
export interface StreamGridAnalysis {
  bpm?: { bpm: number; confidence: number } | null;
  beatGrid?: { version?: number; method?: string; firstBeatMs: number; beatsPerBar?: number; downbeatOffsetMs?: number | null; downbeatConfidence?: number; beatCount?: number; sections?: { startMs: number; bpm: number }[]; beatDeltasMs?: number[]; levels?: { startMs: number; values: string } } | null;
}

export type BeatGridOrigin = "library" | "stream" | null;

/**
 * Grid precedence for the beat views: a library grid on the track, else the grid of the cached whole-track analysis of this stream's audio
 * content (the caller only passes an analysis already verified against the playing provider, source and audio variant), else null so the
 * views fall back to live tempo. Returns the track the beat views should read (a copy with the stream grid in `provenance.bpmAnalysis`).
 */
export function trackWithStreamGrid(track: Track, analysis: StreamGridAnalysis | null | undefined, served = false): { track: Track; origin: BeatGridOrigin } {
  const model = analysis?.beatGrid?.method === "beat-this-small0" && [2, 3, 4].includes(analysis.beatGrid.version ?? 0);
  if (!served && !model && parseBeatGrid(track.provenance)) return { track, origin: "library" };
  const grid = analysis?.beatGrid;
  if (!grid) return { track, origin: null };
  if (model && (!grid.beatDeltasMs || grid.beatDeltasMs.length < 2)) {
    return { track: { ...track, provenance: {} }, origin: "stream" };
  }
  const gaps = model ? grid.beatDeltasMs!.filter(d => d >= 231 && d <= 1500).sort((a,b) => a-b) : [];
  const bpm = model ? 60000 / (gaps[Math.floor(gaps.length/2)] ?? 500) : grid.sections?.[0]?.bpm ?? analysis?.bpm?.bpm;
  const prov = (track.provenance && typeof track.provenance === "object" ? track.provenance : {}) as Record<string, unknown>;
  const candidate: Track = { ...track, provenance: { ...prov, bpmAnalysis: { source: "stream analysis", status: "complete", bpm, confidence: model ? 1 : analysis?.bpm?.confidence ?? 0.6, beatGrid: grid } } as Track["provenance"] };
  return parseBeatGrid(candidate.provenance) ? { track: candidate, origin: "stream" } : { track, origin: null };
}

export type ChosenGrid = ReturnType<typeof trackWithStreamGrid>;
/** 0: none, 1: the light method or a library grid, 2: the model's answer (beats, or none in this song). */
const gridRank = ({ track, origin }: ChosenGrid) => {
  if (!origin) return 0;
  const analysis = (track.provenance as { bpmAnalysis?: { beatGrid?: { method?: string } } } | null | undefined)?.bpmAnalysis;
  return origin === "stream" && (!analysis || analysis.beatGrid?.method === "beat-this-small0") ? 2 : 1;
};
/** A seek or a reopened decoder reads the same song's grid again. Until it is back the one already shown stays, so the beat
 *  neither stops nor falls back to a rougher source. `key` names the song and its audio. */
export function keepShownGrid(held: { key: string; chosen: ChosenGrid } | null, key: string, chosen: ChosenGrid): ChosenGrid {
  return held && held.key === key && gridRank(held.chosen) > gridRank(chosen) ? held.chosen : chosen;
}

/** Analysed beats that the taps can be applied to. */
const correctable = (track: Track, correction: BeatCorrection) => {
  const grid = parseBeatGrid(track.provenance);
  return Boolean(grid && grid.confidence >= MIN_GRID_CONFIDENCE && fitBeatCorrection(grid, correction));
};

/** The selected grid with the person's beat correction: every view that parses this track's grid sees it applied. Where there is
 *  no usable grid (yet), or its tempo contradicts the taps, the taps themselves are the grid: a steady beat (`tapped`). */
export function trackWithBeatCorrection(track: Track, correction: BeatCorrection | null | undefined): { track: Track; tapped: boolean } {
  if (!correction) return { track, tapped: false };
  const prov = track.provenance as Record<string, unknown> | null | undefined;
  const withAnalysis = (bpmAnalysis: Record<string, unknown>) => ({ ...track, provenance: { ...prov, bpmAnalysis } as Track["provenance"] });
  if (correctable(track, correction)) return { track: withAnalysis({ ...prov!.bpmAnalysis as Record<string, unknown>, beatCorrection: correction }), tapped: false };
  const { referenceMs, periodMs } = correction, bpm = Math.min(260, Math.max(40, 60000 / periodMs));
  // What was heard stays drawn under the tapped lines.
  const levels = parseBeatLevels(track.provenance);
  // Counted from the taps, so rounding the tempo cannot move them.
  return { track: withAnalysis({ source: "taps", status: "complete", bpm, confidence: 1, beatGrid: {
    firstBeatMs: referenceMs, beatsPerBar: 4, downbeatOffsetMs: null, downbeatConfidence: 0, sections: [{ startMs: referenceMs, bpm }], ...(levels ? { levels } : {}) } }), tapped: true };
}

export function streamGridForPlayback(...sources: (StreamGridAnalysis | null | undefined)[]) {
  return sources.find(source => source?.beatGrid?.method === "beat-this-small0") ?? sources.find(source => source?.beatGrid);
}

type Peaks = import("./waveform-data").WaveformSnapshot["bins"];

/** Keep high-resolution observed peaks and fill gaps from the decoded prefix.
 * Never put this display composite into the observed-playback cache. */
export function preferAhead(observed: Peaks, ahead: Peaks): Peaks {
  if (!Array.isArray(ahead) || !ahead.length || ahead.length > 4096) return observed;
  let merged: Peaks | undefined;
  for (let i = 0; i < observed.length; i++) {
    if (observed[i]) continue;
    const peak = ahead[Math.floor((i + 0.5) * ahead.length / observed.length)];
    if (!peak || !Number.isFinite(peak.min) || !Number.isFinite(peak.max) || peak.min < -1 || peak.max > 1 || peak.max < peak.min) continue;
    merged ??= observed.slice();
    merged[i] = peak;
  }
  return merged ?? observed;
}
