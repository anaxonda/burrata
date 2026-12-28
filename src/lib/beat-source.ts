/**
 * One beat source for every beat view: "grid" (analysed track, engine playback clock) or "live" (streams and radio, live
 * tempo estimate with beat phase). Pure maths: no DOM, no timers, so every rule is unit-tested.
 *
 * Latency convention: `latencyMs` is how much LATER the visuals should land (output latency of the device plus the user's
 * offset). A beat at grid time T is heard at T + latency, so the grid is evaluated at (position - latency).
 */
import type { LivePhaseClock } from "./tempo-lock";
import type { LiveBpmEstimate } from "./types";
import { pulseEveryBeats, type BeatStrength } from "./np-appearance";

export interface BeatGrid {
  bpm: number;
  confidence: number;
  firstBeatMs: number;
  beatsPerBar: number;
  /** Absolute time of the first downbeat (null: unknown, bar 1 starts at the first beat). */
  downbeatOffsetMs: number | null;
  downbeatConfidence: number;
  beatCount: number;
  sections: { startMs: number; bpm: number }[];
  /** Absolute beat times (ms, ascending) when the analysis stored per-beat positions; follows tempo drift. Absent for older analyses. */
  beatsMs?: number[];
  bounded?: boolean;
}

export interface LiveBeat {
  bpm: number;
  confidence: number;
  /** Time in the caller’s clock domain of the most recent beat, already corrected by lastBeatAgoMs. */
  lastBeatAtMs: number;
  beatsPerBar: number;
}

export type BeatModel = { source: "grid"; grid: BeatGrid; cum: number[] } | { source: "live"; live: LiveBeat };

export interface BeatSource {
  source: "grid" | "live";
  bpm: number;
  /** 0..1 inside the current beat (0 = on the beat). */
  phase: number;
  beatsPerBar: number;
  confidence: number;
  /** Integer beat number (grid: 0 at the first beat; live: arbitrary). */
  beat: number;
  /** 0-based beat inside the bar; live sources count from an arbitrary beat. */
  beatInBar: number;
  /** 1-based bar number; null when the bar structure is unknown (live) or before the first downbeat. */
  bar: number | null;
  downbeat: boolean;
  periodMs: number;
  msSinceBeat: number;
}

const finite = (v: unknown): v is number => typeof v === "number" && Number.isFinite(v);
const validBpm = (v: unknown): v is number => finite(v) && v >= 40 && v <= 260;

/** A beat correction made by tapping: one beat time in the audio and the tapped period. Absolute, so it stays right
 *  when the grid it is applied to is replaced by another analysis. */
export interface BeatCorrection { referenceMs: number; periodMs: number }

export function parseBeatGrid(provenance: unknown): BeatGrid | null {
  const analysis = (provenance as { bpmAnalysis?: Record<string, unknown> } | null | undefined)?.bpmAnalysis;
  const raw = analysis?.beatGrid as Record<string, unknown> | undefined;
  if (!analysis || !raw || analysis.status === "unavailable") return null;
  if (!validBpm(analysis.bpm) || !finite(raw.firstBeatMs) || raw.firstBeatMs < 0) return null;
  const perBar = finite(raw.beatsPerBar) && raw.beatsPerBar >= 2 && raw.beatsPerBar <= 12 ? Math.round(raw.beatsPerBar) : 4;
  const sections = (Array.isArray(raw.sections) ? raw.sections : [])
    .filter((s): s is { startMs: number; bpm: number } => Boolean(s) && finite((s as any).startMs) && validBpm((s as any).bpm))
    .map(s => ({ startMs: s.startMs, bpm: s.bpm }))
    .sort((a, b) => a.startMs - b.startMs);
  if (!sections.length) sections.push({ startMs: raw.firstBeatMs, bpm: analysis.bpm });
  let beatsMs: number[] | undefined;
  if (Array.isArray(raw.beatDeltasMs) && raw.beatDeltasMs.length >= 2 && raw.beatDeltasMs.every(d => finite(d) && d > 0)) {
    beatsMs = [raw.firstBeatMs];
    for (const d of raw.beatDeltasMs as number[]) beatsMs.push(beatsMs[beatsMs.length - 1]! + d);
  }
  const parsed: BeatGrid = {
    ...(beatsMs ? { beatsMs } : {}),
    ...(raw.method === "beat-this-small0" ? { bounded: true } : {}),
    bpm: analysis.bpm,
    confidence: finite(analysis.confidence) ? Math.max(0, Math.min(1, analysis.confidence)) : 0.6,
    firstBeatMs: raw.firstBeatMs,
    beatsPerBar: perBar,
    downbeatOffsetMs: finite(raw.downbeatOffsetMs) ? raw.downbeatOffsetMs : null,
    downbeatConfidence: finite(raw.downbeatConfidence) ? Math.max(0, Math.min(1, raw.downbeatConfidence)) : 0,
    beatCount: finite(raw.beatCount) ? raw.beatCount : 0,
    sections,
  };
  const c = analysis.beatCorrection as BeatCorrection | undefined;
  return c && finite(c.referenceMs) && finite(c.periodMs) && c.periodMs > 0 ? fitBeatCorrection(parsed, c)?.grid ?? parsed : parsed;
}

/** The song's level with its attacks emphasised, on the clock of its beats: LEVELS_PER_SECOND characters a second from `startMs`,
 *  "#" is silence and "[" the maximum. Only songs analysed since it exists have it. */
export interface BeatLevels { startMs: number; values: string }
export const LEVELS_PER_SECOND = 45;
const FIRST_LEVEL = 35, LEVEL_STEPS = 56;

export function parseBeatLevels(provenance: unknown): BeatLevels | null {
  const raw = (provenance as { bpmAnalysis?: { beatGrid?: { levels?: Partial<BeatLevels> } } } | null | undefined)?.bpmAnalysis?.beatGrid?.levels;
  return raw && finite(raw.startMs) && typeof raw.values === "string" && raw.values ? { startMs: raw.startMs, values: raw.values } : null;
}

/** The level (0..1) of a bar that covers this time; null outside the song. Mostly its strongest hit, so none is lost between two bars;
 *  the average keeps long bars of a busy song apart. */
export function levelBetween(levels: BeatLevels, fromSec: number, toSec: number): number | null {
  const at = (sec: number) => Math.floor((sec - levels.startMs / 1000) * LEVELS_PER_SECOND);
  const from = Math.max(0, at(fromSec)), to = Math.min(levels.values.length - 1, at(toSec));
  let best = 0, sum = 0;
  for (let i = from; i <= to; i++) { const v = levels.values.charCodeAt(i) - FIRST_LEVEL; best = Math.max(best, v); sum += v; }
  return to < from ? null : Math.min(1, (0.6 * best + 0.4 * sum / (to - from + 1)) / LEVEL_STEPS);
}

/** Cumulative beat count at the start of every section (beat 0 = first beat). */
function cumulative(grid: BeatGrid): number[] {
  const s = grid.sections;
  const cum = [0];
  cum[0] = (s[0]!.startMs - grid.firstBeatMs) * s[0]!.bpm / 60000;
  for (let i = 1; i < s.length; i++) cum[i] = cum[i - 1]! + (s[i]!.startMs - s[i - 1]!.startMs) * s[i - 1]!.bpm / 60000;
  return cum;
}

function sectionAt(grid: BeatGrid, tMs: number): number {
  let i = 0;
  while (i + 1 < grid.sections.length && grid.sections[i + 1]!.startMs <= tMs) i++;
  return i;
}

/** Continuous beat position at time tMs (integer = on a beat). Extrapolates before the first section. */
export function gridBeatPosition(grid: BeatGrid, tMs: number, cum: number[] = cumulative(grid)): number {
  const b = grid.beatsMs;
  if (b) {
    const last = b.length - 1;
    if (tMs <= b[0]!) return (tMs - b[0]!) / (b[1]! - b[0]!);
    if (tMs >= b[last]!) return last + (tMs - b[last]!) / (b[last]! - b[last - 1]!);
    let lo = 0, hi = last;
    while (hi - lo > 1) { const mid = (lo + hi) >> 1; if (b[mid]! <= tMs) lo = mid; else hi = mid; }
    return lo + (tMs - b[lo]!) / (b[lo + 1]! - b[lo]!);
  }
  const i = sectionAt(grid, tMs);
  return cum[i]! + (tMs - grid.sections[i]!.startMs) * grid.sections[i]!.bpm / 60000;
}

/** Time of beat number n (inverse of gridBeatPosition). */
export function gridBeatTimeMs(grid: BeatGrid, n: number, cum: number[] = cumulative(grid)): number {
  const b = grid.beatsMs;
  if (b) {
    const last = b.length - 1;
    if (n <= 0) return b[0]! + n * (b[1]! - b[0]!);
    if (n >= last) return b[last]! + (n - last) * (b[last]! - b[last - 1]!);
    const i = Math.floor(n);
    return b[i]! + (n - i) * (b[i + 1]! - b[i]!);
  }
  let i = 0;
  while (i + 1 < grid.sections.length && cum[i + 1]! <= n) i++;
  return grid.sections[i]!.startMs + (n - cum[i]!) * 60000 / grid.sections[i]!.bpm;
}

/** Beat index of the first downbeat (0 when unknown). */
export function gridDownbeatBeat(grid: BeatGrid, cum: number[] = cumulative(grid)): number {
  return grid.downbeatOffsetMs == null ? 0 : Math.round(gridBeatPosition(grid, grid.downbeatOffsetMs, cum));
}

/** Tempo factors a correction may apply, with how closely the tapped period has to fit (the triples only when clearly). */
const TEMPO_FACTORS = [[1, 0.04], [2, 0.04], [1 / 2, 0.04], [3, 0.02], [1 / 3, 0.02]] as const;

/** The factor that brings a grid period to the tapped one, null when none fits. */
export function tempoFactor(gridPeriodMs: number, tappedPeriodMs: number): number | null {
  let best: number | null = null, bestError = Infinity;
  for (const [factor, tolerance] of TEMPO_FACTORS) {
    const error = Math.abs(gridPeriodMs / factor / tappedPeriodMs - 1);
    if (error <= tolerance && error < bestError) { best = factor; bestError = error; }
  }
  return best;
}

/** The grid's beat period around time tMs (median of the neighbouring intervals). */
export function gridPeriodAt(grid: BeatGrid, tMs: number): number {
  const cum = cumulative(grid), at = Math.floor(gridBeatPosition(grid, tMs, cum));
  const gaps = Array.from({ length: 8 }, (_, i) => gridBeatTimeMs(grid, at + i - 3, cum) - gridBeatTimeMs(grid, at + i - 4, cum)).sort((a, b) => a - b);
  return (gaps[3]! + gaps[4]!) / 2;
}

/**
 * Fit a grid to a correction: change the tempo by the factor that matches the tapped period, then move the grid so that its
 * nearest beat falls on the reference. Every interval keeps its own length, so tempo drift survives. Null when no factor fits.
 * `shiftMs` is how far that nearest beat moved.
 */
export function fitBeatCorrection(grid: BeatGrid, c: BeatCorrection): { grid: BeatGrid; factor: number; shiftMs: number } | null {
  const factor = tempoFactor(gridPeriodAt(grid, c.referenceMs), c.periodMs);
  if (factor == null) return null;
  let next = grid;
  if (factor !== 1) {
    const cum = cumulative(grid);
    // Slower: keep every 2nd or 3rd beat, counted from the one nearest the reference.
    const every = factor < 1 ? Math.round(1 / factor) : 1;
    const first = mod(Math.round(gridBeatPosition(grid, c.referenceMs, cum)), every);
    let beatsMs: number[] | undefined;
    if (grid.beatsMs) {
      const last = grid.beatsMs.length - 1;
      beatsMs = [];
      for (let j = Math.ceil(-first * factor - 1e-9); first + j / factor <= last + 1e-9; j++) beatsMs.push(gridBeatTimeMs(grid, first + j / factor, cum));
      if (beatsMs.length < 2) return null;
    }
    next = {
      ...grid,
      ...(beatsMs ? { beatsMs } : {}),
      bpm: grid.bpm * factor,
      beatCount: beatsMs ? beatsMs.length : Math.round(grid.beatCount * factor),
      firstBeatMs: beatsMs ? beatsMs[0]! : gridBeatTimeMs(grid, first, cum),
      sections: grid.sections.map(s => ({ startMs: s.startMs, bpm: s.bpm * factor })),
    };
  }
  const cum = cumulative(next);
  const shiftMs = c.referenceMs - gridBeatTimeMs(next, Math.round(gridBeatPosition(next, c.referenceMs, cum)), cum);
  return {
    factor,
    shiftMs,
    grid: {
      ...next,
      ...(next.beatsMs ? { beatsMs: next.beatsMs.map(t => t + shiftMs) } : {}),
      firstBeatMs: next.firstBeatMs + shiftMs,
      downbeatOffsetMs: next.downbeatOffsetMs == null ? null : next.downbeatOffsetMs + shiftMs,
      sections: next.sections.map(s => ({ startMs: s.startMs + shiftMs, bpm: s.bpm })),
    },
  };
}

/** Below this a stored grid drives no beat view. */
export const MIN_GRID_CONFIDENCE = 0.6;

/** Confidence ceiling for a tempo-only live estimate (BPM known, beat phase not): effects run at most Subtle. */
export const TEMPO_ONLY_CONFIDENCE = 0.45;
/** Phase concentration of real music's onset envelope is modest (a click track ~0.7+, typical songs 0.15-0.4, noise < 0.1), so it is rescaled
 *  before it gates the effects; at or below the floor the phase is treated as absent. */
export const PHASE_CONF_FLOOR = 0.1, PHASE_CONF_FULL = 0.4;
export const scalePhaseConfidence = (raw: number) => Math.max(0, Math.min(1, (raw - PHASE_CONF_FLOOR) / (PHASE_CONF_FULL - PHASE_CONF_FLOOR)));

/** `tempoOnly`: when the estimate has a BPM but no usable beat phase (absent, or concentration at noise level), free-run at that tempo from the
 *  moment it arrived, at reduced confidence, instead of showing nothing. The beat grid view keeps requiring a real phase. */
export function liveBeatFrom(estimate: LiveBpmEstimate | null | undefined, receivedAtMs: number, beatsPerBar = 4, tempoOnly = false): LiveBeat | null {
  const noPhase = !!estimate && (!finite(estimate.lastBeatAgoMs) || estimate.lastBeatAgoMs < 0 || (finite(estimate.beatPhaseConfidence) && estimate.beatPhaseConfidence <= PHASE_CONF_FLOOR));
  if (tempoOnly && estimate && validBpm(estimate.bpm) && noPhase) {
    return { bpm: estimate.bpm, confidence: Math.min(finite(estimate.confidence) ? estimate.confidence : 0, TEMPO_ONLY_CONFIDENCE), lastBeatAtMs: receivedAtMs, beatsPerBar };
  }
  if (!estimate || !validBpm(estimate.bpm) || !finite(estimate.lastBeatAgoMs) || estimate.lastBeatAgoMs < 0) return null;
  const phaseConfidence = finite(estimate.beatPhaseConfidence) ? scalePhaseConfidence(estimate.beatPhaseConfidence) : 0.5;
  const confidence = Math.min(finite(estimate.confidence) ? estimate.confidence : 0, phaseConfidence);
  return { bpm: estimate.bpm, confidence, lastBeatAtMs: receivedAtMs - estimate.lastBeatAgoMs, beatsPerBar };
}

/** Grid for analysed tracks, otherwise the live estimate; null when neither can drive a beat view. */
export function resolveBeatModel(input: { provenance?: unknown; live?: LiveBeat | null }): BeatModel | null {
  const grid = parseBeatGrid(input.provenance);
  // Require a little more evidence for animation than for storing a grid.
  // A rejected grid still owns the track. Never fall back to live here.
  if (grid && grid.confidence < MIN_GRID_CONFIDENCE) return null;
  if (grid) return { source: "grid", grid, cum: cumulative(grid) };
  return input.live ? { source: "live", live: input.live } : null;
}

const mod = (n: number, m: number) => ((n % m) + m) % m;

/** Grid and tracked live pulses use song time. Untracked callers can supply a wall-clock anchor and nowMs. */
export function beatSource(model: BeatModel, clock: { positionSec: number; nowMs: number }, latencyMs: number, tracker?: LivePhaseClock): BeatSource {
  if (model.source === "grid") {
    const g = model.grid;
    const t = clock.positionSec * 1000 - latencyMs;
    const b = gridBeatPosition(g, t, model.cum);
    const beat = Math.floor(b + 1e-9);
    const phase = Math.max(0, Math.min(0.999999, b - beat));
    const local = g.beatsMs ? 60000 / (g.beatsMs[Math.max(0, Math.min(g.beatsMs.length - 2, Math.floor(b)))! + 1]! - g.beatsMs[Math.max(0, Math.min(g.beatsMs.length - 2, Math.floor(b)))]!) : g.sections[sectionAt(g, t)]!.bpm;
    // A tempo grid can be reliable even when the bar alignment is not.
    const silent = g.bounded && g.beatsMs && (beat < 0 || beat >= g.beatsMs.length ||
      (beat === g.beatsMs.length - 1 || local < 40) && t - g.beatsMs[beat]! > 60000 / g.bpm);
    const knownBar = g.downbeatOffsetMs != null && g.downbeatConfidence >= 0.5;
    const fromDown = beat - gridDownbeatBeat(g, model.cum);
    const beatInBar = mod(fromDown, g.beatsPerBar);
    const period = 60000 / local;
    return { source: "grid", bpm: local, phase, beatsPerBar: g.beatsPerBar, confidence: silent ? 0 : g.confidence, beat, beatInBar,
      bar: knownBar && fromDown >= 0 ? Math.floor(fromDown / g.beatsPerBar) + 1 : null, downbeat: knownBar && fromDown >= 0 && beatInBar === 0, periodMs: period, msSinceBeat: phase * period };
  }
  const l = model.live;
  const period = 60000 / l.bpm;
  const position = tracker
    ? tracker.at(clock.positionSec * 1000 - latencyMs, l.lastBeatAtMs, l.bpm)
    : (clock.nowMs - latencyMs - l.lastBeatAtMs) / period;
  const n = Math.floor(position);
  const phase = position - n;
  const beatInBar = mod(n, l.beatsPerBar);
  return { source: "live", bpm: l.bpm, phase, beatsPerBar: l.beatsPerBar, confidence: l.confidence, beat: n, beatInBar, bar: null,
    downbeat: false, periodMs: period, msSinceBeat: phase * period };
}

/** Low confidence fades the effects: below 0.3 nothing, below 0.55 at most Subtle. */
export function effectiveStrength(strength: BeatStrength, confidence: number): BeatStrength {
  if (strength === "off" || !(confidence >= 0.3)) return "off";
  if (confidence < 0.55) return "subtle";
  return strength;
}

/** Every-other-beat rule: Subtle above ~180 BPM pulses only on even beats of the bar, Strong follows every beat. */
export function shouldPulse(src: Pick<BeatSource, "beat" | "beatInBar" | "bar" | "bpm">, strength: BeatStrength): boolean {
  if (strength === "off") return false;
  // Without known bars the beat number decides, so the pulse stays on one half of the beats.
  return mod(src.bar == null ? src.beat : src.beatInBar, pulseEveryBeats(strength, src.bpm)) === 0;
}

export const PULSE_ATTACK_MS = 30;

/** Soft envelope after a beat: ~30 ms ease-in, then ease-out over 150-240 ms (shorter at very fast tempos). Never a flash. */
export function beatEnvelope(msSinceBeat: number, periodMs: number): number {
  const attack = PULSE_ATTACK_MS, decay = Math.max(120, Math.min(240, periodMs * 0.8));
  if (msSinceBeat < 0) return 0;
  if (msSinceBeat < attack) { const u = msSinceBeat / attack; return u * u * (3 - 2 * u); }
  const u = Math.min(1, (msSinceBeat - attack) / decay);
  return (1 - u) * (1 - u);
}

/** Downbeat only slightly stronger than the other beats. */
export const pulseWeight = (downbeat: boolean) => (downbeat ? 1 : 0.72);

/** Phrase swell: a slow 0..1 hump over the first bar of every 8th (Strong) or 16th (Subtle) bar. Gentle, never a flash. */
export function phraseSwell(src: Pick<BeatSource, "bar" | "beatInBar" | "phase" | "beatsPerBar">, strength: BeatStrength): number {
  if (strength === "off" || src.bar == null) return 0;
  const every = strength === "strong" ? 8 : 16;
  if ((src.bar - 1) % every !== 0) return 0;
  const x = (src.beatInBar + src.phase) / src.beatsPerBar;
  return Math.sin(Math.PI * x) ** 2;
}

/** Playback clock extrapolated between engine position updates; small drifts are blended in, jumps (seeks) snap. */
export class PositionClock {
  private anchorSec = 0;
  private anchorAt = 0;
  private playing = false;
  private correction = 0;
  private rate = 1;
  private identity?: string;
  update(positionSec: number, nowMs: number, playing: boolean, sample?: import("./visual-time").PositionSample, identity?: string) {
    const predicted = this.at(nowMs);
    const diff = positionSec - predicted;
    // Timestamped samples have already removed delivery jitter. Blending
    // them would carry old phase error across a stall or a short seek.
    const snap = sample?.stamped || identity !== this.identity || !playing || !this.playing || Math.abs(diff) > 0.25;
    this.identity = identity;
    this.rate = sample?.rate ?? 1;
    this.anchorSec = snap ? positionSec : predicted + Math.max(0, diff * 0.2);
    this.correction = snap ? 0 : Math.min(0, diff * 0.2);
    this.anchorAt = nowMs;
    this.playing = playing;
  }
  at(nowMs: number): number {
    const elapsed = Math.min(1000, Math.max(0, nowMs - this.anchorAt)) * this.rate / 1000;
    return this.playing ? this.anchorSec + elapsed + Math.max(this.correction, -elapsed * 0.2) : this.anchorSec;
  }
}
