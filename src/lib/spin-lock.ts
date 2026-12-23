/**
 * Record spin locked to the beat POSITION (not only its speed): the disc angle follows the same bar position as the beat ring,
 * so the same edge of the cover passes the ring light on every beat. Pure maths (no DOM, no timers).
 *
 * The disc keeps turning as a compositor animation; this only says which playback rate to use for the next quarter second.
 * The disc never jumps and never turns backwards, and it never speeds up or slows down on the beat: between corrections it is even.
 */
import type { BeatSource } from "./beat-source";
import type { SpinSpeed } from "./np-appearance";

export type SpinLock = "bar" | "bars2" | "beat";
/** The lock that applies to the chosen speed: only the follow-tempo choices, and only at ×1 (otherwise the speed alone is followed). */
export const spinLockFor = (mode: SpinSpeed, multiplier: number): SpinLock | null => multiplier === 1 && (mode === "bar" || mode === "bars2" || mode === "beat") ? mode : null;

export interface SpinTarget {
  /** Where the disc should be now, degrees clockwise from upright, in [0, period). */
  deg: number;
  /** 360, or 180 when either half will do (two-bar turn and the bar number is unknown): the nearer one is kept. */
  period: number;
  /** Even turning speed at the current tempo, degrees per second. */
  omega: number;
}

const mod = (n: number, m: number) => ((n % m) + m) % m;
/** Shortest signed difference in (-period/2, period/2]. */
export const wrapAngle = (deg: number, period: number) => deg - Math.ceil(deg / period - 0.5) * period;

export function spinTarget(lock: SpinLock, src: Pick<BeatSource, "bpm" | "phase" | "beatInBar" | "beatsPerBar" | "bar">): SpinTarget {
  const beats = lock === "beat" ? 1 : lock === "bar" ? src.beatsPerBar : 2 * src.beatsPerBar;
  const omega = 360 * (src.bpm / 60) / beats;
  if (lock === "beat") return { deg: src.phase * 360, period: 360, omega };
  const inBar = src.beatInBar + src.phase;
  if (lock === "bar") return { deg: inBar / beats * 360, period: 360, omega };
  if (src.bar == null) return { deg: inBar / beats * 360, period: 180, omega };
  return { deg: (mod(src.bar - 1, 2) * src.beatsPerBar + inBar) / beats * 360, period: 360, omega };
}

/**
 * Steps per turn of the stepped (cheap to composite) rotation: about 30 steps a second at any speed, and a multiple of 12 so beat
 * positions in 4/4 and 3/4 are on the step grid.
 */
export const stepsPerTurn = (turnSeconds: number) => Math.min(360, Math.max(48, 12 * Math.round(30 * turnSeconds / 12) || 48));

/** Corrections per second are low: each update covers this long. */
export const SPIN_UPDATE_MS = 250;
export const DEAD_ZONE_DEG = 1, SMALL_ERROR_DEG = 12, SMALL_RATE = 0.04;
const SMALL_OVER_S = 1.5, LARGE_OVER_S = 0.6, SLEW = 0.35, MIN_SPEED = 0.15, MAX_EXTRA = 240;

export interface SpinState {
  /** Speed set by the last update, degrees per second. */
  speed: number;
  /** Last error, so a half-turn error keeps its direction instead of flip-flopping. */
  error: number;
}

/**
 * The speed for the next update. `angle` is the disc's angle now (unbounded degrees), `lead` shifts the aim (half a step, so the
 * stepped rotation is centred on the true position).
 */
export function correctSpin(state: SpinState, angle: number, target: SpinTarget, lead = 0): SpinState {
  const { omega, period } = target;
  let error = wrapAngle(target.deg + lead - angle, period);
  if (Math.abs(error) > period * 0.4 && Math.abs(state.error) > period * 0.4 && Math.sign(error) !== Math.sign(state.error)) error += Math.sign(state.error) * period;
  const size = Math.abs(error);
  let want = omega;
  if (size > SMALL_ERROR_DEG) want = Math.max(omega * MIN_SPEED, omega + Math.min(MAX_EXTRA, error / LARGE_OVER_S));
  else if (size > DEAD_ZONE_DEG) want = omega * (1 + Math.max(-SMALL_RATE, Math.min(SMALL_RATE, error / (omega * SMALL_OVER_S))));
  // Ease into and out of a catch-up: the speed changes by a limited amount per update.
  const from = state.speed > 0 ? state.speed : omega;
  const speed = Math.max(from - omega * SLEW, Math.min(from + omega * SLEW, want));
  return { speed, error };
}
