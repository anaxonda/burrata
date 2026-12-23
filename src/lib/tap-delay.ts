/**
 * Output delay by tapping, no microphone: the person taps along with the beat they HEAR; the difference to where the
 * engine's position clock says that beat is, is the delay. Works on every client (plain HTTP, guests, phones).
 *
 * The schedule is a short click track played through the output ("tap-clicks"). Tapping along with a song does not set
 * the delay: it cannot tell a late speaker from a misplaced beat grid, so it corrects the grid (beat-correction.ts).
 * "tap-beat" remains only as the method of delays saved by earlier versions.
 *
 * All times are in milliseconds on one clock (the engine position clock for beats, a wall clock for clicks).
 * A tap is a position/time; `nearestBeat(t)` returns the scheduled beat closest to t.
 */

/** People tap slightly BEFORE the beat they hear (negative mean asynchrony, typically 20-50 ms for a steady pulse). The
 *  tap is therefore early by this much, so it is added back. Constant on purpose: tune it here only. */
export const TAP_ANTICIPATION_MS = 25;
export const TAPS_WANTED = 12;
export const MIN_KEPT_TAPS = 8;
/** Largest standard deviation of the kept taps that still counts as a steady tap (ms). */
export const MAX_TAP_SPREAD_MS = 40;
/** A tap further than this fraction of the beat period from the median is a slip, not a measurement. */
export const OUTLIER_PERIOD_FRACTION = 0.35;
export const TAP_UNEVEN_MESSAGE = "Taps were too uneven — try again";
export const TAP_METHODS = ["mic", "tap-beat", "tap-clicks"] as const;
export type MeasureMethod = (typeof TAP_METHODS)[number];

export type TapResult =
  | { ok: true; delayMs: number; spreadMs: number; kept: number; total: number }
  | { ok: false; message: string; kept: number; total: number };

const median = (values: number[]) => {
  const s = [...values].sort((a, b) => a - b), n = s.length;
  return n === 0 ? 0 : n % 2 ? s[(n - 1) / 2]! : (s[n / 2 - 1]! + s[n / 2]!) / 2;
};

/**
 * `priorMs` is the delay already known for this output (measured, else reported by the system, else 0). A tap is matched to
 * the beat nearest to (tap - prior), so the answer is the deviation from the prior inside +-period/2 and a delay longer
 * than half a beat is only found when the prior is close.
 */
export function estimateTapDelay(taps: number[], nearestBeat: (t: number) => number, periodMs: number, priorMs = 0): TapResult {
  const total = taps.length;
  if (total < MIN_KEPT_TAPS || !(periodMs > 0)) return { ok: false, message: TAP_UNEVEN_MESSAGE, kept: 0, total };
  const raw = taps.map((t) => t - nearestBeat(t - priorMs) + TAP_ANTICIPATION_MS);
  const m = median(raw);
  const mad = median(raw.map((v) => Math.abs(v - m)));
  const limit = Math.min(OUTLIER_PERIOD_FRACTION * periodMs, Math.max(60, 3.5 * 1.4826 * mad));
  const kept = raw.filter((v) => Math.abs(v - m) <= limit);
  if (kept.length < MIN_KEPT_TAPS) return { ok: false, message: TAP_UNEVEN_MESSAGE, kept: kept.length, total };
  const mean = kept.reduce((a, b) => a + b, 0) / kept.length;
  const spread = Math.sqrt(kept.reduce((a, b) => a + (b - mean) ** 2, 0) / kept.length);
  if (spread > MAX_TAP_SPREAD_MS) return { ok: false, message: TAP_UNEVEN_MESSAGE, kept: kept.length, total };
  return { ok: true, delayMs: Math.max(0, Math.min(3000, Math.round(mean))), spreadMs: Math.round(spread), kept: kept.length, total };
}

/** Evenly spaced beats: beat k at startMs + k * periodMs. */
export function periodicBeats(startMs: number, periodMs: number): (t: number) => number {
  return (t) => startMs + Math.round((t - startMs) / periodMs) * periodMs;
}

/**
 * The click track: two steady runs at different speeds. One speed alone repeats, so a 2 s AirPlay delay would look like no
 * delay at all; only the true delay fits both runs (within the 3 s a delay may have). Each run stays steady so that people can tap along.
 */
export const CLICK_RUNS = [{ count: 8, periodMs: 1000 }, { count: 10, periodMs: 780 }] as const;
export const CLICK_OFFSETS_MS: readonly number[] = CLICK_RUNS.flatMap(({ count, periodMs }) => Array<number>(count).fill(periodMs))
  .reduce<number[]>((at, gap) => [...at, at[at.length - 1]! + gap], [0]).slice(0, -1);
export const CLICK_LEAD_MS = 1500;

/** Output delay from taps along with the click track that started at `startMs`. Needs no earlier value for this output. */
export function estimateClickDelay(taps: number[], startMs: number): TapResult {
  const clicks = CLICK_OFFSETS_MS.map((offset) => startMs + offset);
  const nearest = (t: number) => clicks.reduce((best, click) => (Math.abs(click - t) < Math.abs(best - t) ? click : best));
  const total = taps.length, uneven: TapResult = { ok: false, message: TAP_UNEVEN_MESSAGE, kept: 0, total };
  if (total < MIN_KEPT_TAPS) return uneven;
  // Mean misfit per candidate, capped so that a few slips (or a late change of speed) cannot decide it.
  const fits: { delay: number; misfit: number }[] = [];
  for (let delay = 0; delay <= 3000; delay += 10) {
    const misfit = taps.reduce((sum, t) => {
      const heard = t + TAP_ANTICIPATION_MS - delay;
      return sum + Math.min(150, Math.abs(heard - nearest(heard)));
    }, 0) / total;
    fits.push({ delay, misfit });
  }
  const best = fits.reduce((a, b) => (b.misfit < a.misfit ? b : a));
  // Taps along with one run only fit several delays equally well: say so instead of guessing.
  if (fits.some((f) => Math.abs(f.delay - best.delay) > 150 && f.misfit < best.misfit + 15)) return uneven;
  return estimateTapDelay(taps, nearest, CLICK_RUNS[1].periodMs, best.delay);
}

/**
 * Play the click track through the browser/webview audio output. Resolves with the wall-clock time (performance.now) of
 * the first click and a stop function. The clicks are scheduled on the audio clock, so jitter is a few ms.
 */
export function playClickTrack(ctx: AudioContext): { startMs: number; stop: () => void; done: Promise<void> } {
  const startAt = ctx.currentTime + CLICK_LEAD_MS / 1000;
  const startMs = performance.now() + CLICK_LEAD_MS;
  const nodes: OscillatorNode[] = [];
  for (const [i, offset] of CLICK_OFFSETS_MS.entries()) {
    const t = startAt + offset / 1000;
    const osc = ctx.createOscillator(), gain = ctx.createGain();
    osc.frequency.value = i % 4 === 0 ? 1600 : 1100;
    gain.gain.setValueAtTime(0.0001, t);
    gain.gain.exponentialRampToValueAtTime(0.6, t + 0.002);
    gain.gain.exponentialRampToValueAtTime(0.0001, t + 0.05);
    osc.connect(gain); gain.connect(ctx.destination);
    osc.start(t); osc.stop(t + 0.06);
    nodes.push(osc);
  }
  const done = new Promise<void>((resolve) => { nodes[nodes.length - 1]!.onended = () => resolve(); });
  return { startMs, stop: () => { for (const n of nodes) { try { n.stop(); } catch { /* already stopped */ } } }, done };
}
