/**
 * Beat correction by tapping along with a song: the taps give one beat time in the audio and the tapped period (the output
 * delay is already known by then, so a late speaker is not mistaken for a misplaced grid). Applying it to a grid is in
 * beat-source.ts; here is the fit of the taps, what a session should do with it, and the live (radio) variant. Pure maths.
 */
import { fitBeatCorrection, gridBeatTimeMs, gridPeriodAt, tempoFactor, type BeatCorrection, type BeatGrid } from "./beat-source";
import { MAX_TAP_SPREAD_MS, MIN_KEPT_TAPS, OUTLIER_PERIOD_FRACTION, TAP_ANTICIPATION_MS, TAP_UNEVEN_MESSAGE } from "./tap-delay";
import type { OutputDelayRecord } from "./output-delay";

/** A grid this close to the taps already fits. */
export const BEAT_FITS_MS = 40;
export const BEAT_FITS_MESSAGE = "The beat already fits";
export const BEAT_SET_MESSAGE = "Beat set to your taps";
export const TEMPO_REPLACED_MESSAGE = "Your taps replace the calculated tempo for this song.";

/** Is the delay of this output measured by something that could not have confused it with a misplaced grid? */
export const delayConfirmed = (r: Pick<OutputDelayRecord, "measuredDelayMs" | "measuredMethod"> | null | undefined) =>
  r?.measuredDelayMs != null && r.measuredMethod !== "tap-beat";

const median = (values: number[]) => {
  const s = [...values].sort((a, b) => a - b), n = s.length;
  return n % 2 ? s[(n - 1) / 2]! : (s[n / 2 - 1]! + s[n / 2]!) / 2;
};
const mean = (values: number[]) => values.reduce((a, b) => a + b, 0) / values.length;
const wrap = (x: number, period: number) => x - Math.round(x / period) * period;

export type TapFit = { ok: true; correction: BeatCorrection; spreadMs: number } | { ok: false; message: string };

/** Taps are song positions (ms) when tapped; `delayMs` is how much later than that position the sound is heard. */
export function fitTaps(taps: number[], delayMs: number): TapFit {
  const uneven: TapFit = { ok: false, message: TAP_UNEVEN_MESSAGE };
  if (taps.length < MIN_KEPT_TAPS) return { ok: false, message: `Tap at least ${MIN_KEPT_TAPS} times to set the beat.` };
  const typical = median(taps.slice(1).map((t, i) => t - taps[i]!));
  if (!(typical >= 230 && typical <= 1500)) return uneven;
  // Start from the steady beat near the typical gap that the taps sit closest to (a slip cannot shift the counting),
  // then fit a straight line through the taps that are on it. A second pass counts the beats from that line.
  let period = typical, phase = 0, best = Infinity;
  for (let p = typical * 0.85; p <= typical * 1.15; p += 1) {
    const turn = taps.map(t => 2 * Math.PI * (t % p) / p);
    const at = Math.atan2(mean(turn.map(Math.sin)), mean(turn.map(Math.cos))) / (2 * Math.PI) * p;
    const misfit = taps.reduce((sum, t) => sum + Math.min(100, Math.abs(wrap(t - at, p))), 0);
    if (misfit < best) { best = misfit; period = p; phase = at; }
  }
  let beats = taps.map(t => Math.round((t - phase) / period));
  let kept: number[] = [];
  for (let pass = 0; pass < 2; pass++) {
    phase = median(taps.map((t, i) => t - beats[i]! * period));
    const off = taps.map((t, i) => Math.abs(t - phase - beats[i]! * period));
    const limit = Math.min(OUTLIER_PERIOD_FRACTION * period, Math.max(60, 3.5 * 1.4826 * median(off)));
    kept = taps.map((_, i) => i).filter(i => off[i]! <= limit);
    if (kept.length < Math.max(MIN_KEPT_TAPS, taps.length * 0.75)) return uneven;
    const mk = mean(kept.map(i => beats[i]!)), mt = mean(kept.map(i => taps[i]!));
    const spreadK = kept.reduce((a, i) => a + (beats[i]! - mk) ** 2, 0);
    if (!spreadK) return uneven;
    period = kept.reduce((a, i) => a + (beats[i]! - mk) * (taps[i]! - mt), 0) / spreadK;
    phase = mt - mk * period;
    beats = taps.map(t => Math.round((t - phase) / period));
  }
  const residuals = kept.map(i => taps[i]! - phase - beats[i]! * period);
  const spread = Math.sqrt(mean(residuals.map(r => r * r)));
  if (!(spread <= MAX_TAP_SPREAD_MS && period >= 230 && period <= 1500)) return uneven;
  const middle = Math.round(mean(kept.map(i => beats[i]!)));
  let reference = median(kept.map(i => taps[i]! - beats[i]! * period)) + middle * period + TAP_ANTICIPATION_MS - delayMs;
  while (reference < 0) reference += period;
  return { ok: true, correction: { referenceMs: Math.round(reference), periodMs: Math.round(period * 100) / 100 }, spreadMs: Math.round(spread) };
}

const REFUSED = new Set(["PERMISSION_DENIED", "TOKEN_SCOPE_DENIED", "REMOTE_FORBIDDEN", "NOT_ALLOWED_FOR_THIS_DEVICE"]);
/** This device may not save corrections (it is not a failure to save): they stay in this browser. */
export const savingRefused = (error: unknown) => {
  const { code, status } = (error ?? {}) as { code?: unknown; status?: unknown };
  return status === 403 || typeof code === "string" && REFUSED.has(code);
};

const TEMPO_WORDS = new Map([[2, "Now twice as fast"], [1 / 2, "Now half as fast"], [3, "Now three times as fast"], [1 / 3, "Now a third as fast"]]);

/** Keep an existing beat in place, including any earlier phase adjustment. */
export function octaveCorrection(grid: BeatGrid, targetBpm: number, raw: BeatGrid | null): BeatCorrection {
  // A phase shift can put beat zero before the recording. Keep the same parity at half tempo.
  const referenceMs = grid.firstBeatMs < 0 ? gridBeatTimeMs(grid, targetBpm < grid.bpm ? 2 : 1) : grid.firstBeatMs;
  // Reload fits the anchor against the original intervals. A shift can move it
  // across a beat boundary and change the local median on an uneven grid.
  if (raw) {
    const measured = gridPeriodAt(raw, referenceMs);
    const periodMs = measured * raw.bpm / targetBpm;
    if (tempoFactor(measured, periodMs) != null) return { referenceMs, periodMs };
  }
  return { referenceMs, periodMs: gridPeriodAt(grid, referenceMs) * (targetBpm < grid.bpm ? 2 : .5) };
}

export type BeatDecision = { kind: "save"; message: string } | { kind: "fits"; message: string };

/** `shown` is the grid the views use now (maybe already corrected), `raw` the analysis itself, which a new correction replaces the old one on.
 *  Without an analysis to go by (`raw` null) steady taps always count. */
export function decideCorrection(shown: BeatGrid | null, raw: BeatGrid | null, taps: BeatCorrection): BeatDecision {
  if (!shown) return { kind: "save", message: BEAT_SET_MESSAGE };
  const now = fitBeatCorrection(shown, taps);
  if (now && now.factor === 1 && Math.abs(now.shiftMs) <= BEAT_FITS_MS) return { kind: "fits", message: BEAT_FITS_MESSAGE };
  if (raw && !fitBeatCorrection(raw, taps)) return { kind: "save", message: TEMPO_REPLACED_MESSAGE };
  const factor = tempoFactor(gridPeriodAt(shown, taps.referenceMs), taps.periodMs);
  return { kind: "save", message: factor === 1 && now ? `Beat moved by ${(Math.abs(now.shiftMs) / 1000).toFixed(2)} s` : TEMPO_WORDS.get(factor ?? 0) ?? BEAT_SET_MESSAGE };
}

// ------------------------------------------------------------ live beats (radio): this listening session only

/** A locked live tempo: its BPM and the song time of one of its beats. */
export interface LiveLock { bpm: number; atMs: number }
/** A correction relative to the live lock, which keeps following the music. `beatMs` is the last corrected beat. */
export interface LiveFix { factor: number; offsetMs: number; beatMs: number }

export const liveGrid = (lock: LiveLock): BeatGrid => ({
  bpm: lock.bpm, confidence: 1, firstBeatMs: lock.atMs, beatsPerBar: 4, downbeatOffsetMs: null, downbeatConfidence: 0, beatCount: 0,
  sections: [{ startMs: lock.atMs, bpm: lock.bpm }],
});

export function liveFix(lock: LiveLock, taps: BeatCorrection): LiveFix | null {
  const fit = fitBeatCorrection(liveGrid(lock), taps);
  if (!fit) return null;
  const unit = 60000 / lock.bpm / Math.max(1, fit.factor);
  return { factor: fit.factor, offsetMs: wrap(taps.referenceMs - lock.atMs, unit), beatMs: taps.referenceMs };
}

/** Taps further than this many beats from a live beat tell its tempo, no longer where it is: small errors in the tapped period add up. */
const NEAR_BEATS = 30;
/** Taps on a song whose only beats are a live tempo so far. Null: they contradict it. */
export function liveFixForSong(lock: LiveLock, taps: BeatCorrection): LiveFix | null {
  const fix = liveFix(lock, taps);
  return fix && Math.abs(lock.atMs - taps.referenceMs) > NEAR_BEATS * taps.periodMs ? { ...fix, offsetMs: 0, beatMs: lock.atMs } : fix;
}

/** The corrected lock. At half tempo it stays on the same beats as before (`fix.beatMs` moves along). */
export function followLive(fix: LiveFix, lock: LiveLock): { lock: LiveLock; fix: LiveFix } {
  const period = 60000 / lock.bpm, corrected = period / fix.factor;
  let atMs = lock.atMs + fix.offsetMs;
  for (let j = 1; j < Math.round(1 / fix.factor); j++) {
    const other = lock.atMs + fix.offsetMs + j * period;
    if (Math.abs(wrap(other - fix.beatMs, corrected)) < Math.abs(wrap(atMs - fix.beatMs, corrected))) atMs = other;
  }
  return { lock: { bpm: lock.bpm * fix.factor, atMs }, fix: { ...fix, beatMs: atMs } };
}

/** The same correction on a lock that comes from another method now, or counts at twice or half the tempo. The corrected beats
 *  stay where the person tapped them. Null: another tempo, so another song. */
export function rebaseLive(fix: LiveFix, before: number, lock: LiveLock): LiveFix | null {
  const level = [1, 2, 1 / 2].find(m => Math.abs(lock.bpm / (before * m) - 1) <= 0.08);
  if (!level) return null;
  const factor = fix.factor / level;
  return { ...fix, factor, offsetMs: wrap(fix.beatMs - lock.atMs, 60000 / lock.bpm / Math.max(1, factor)) };
}

/** Keep the measured detail at a matching beat level. Otherwise show the tapped tempo. */
export function retimedBpm(bpm: number, correctedBpm: number | null): number {
  if (!correctedBpm || !(bpm > 0)) return bpm;
  const factor = tempoFactor(60000 / bpm, 60000 / correctedBpm);
  return factor === null ? correctedBpm : bpm * factor;
}
