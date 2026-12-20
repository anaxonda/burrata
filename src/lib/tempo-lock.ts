import type { LiveBpmEstimate } from "./types";

/**
 * Hysteresis plus a phase-locked loop over the live tempo estimates (one every few seconds, each from the last ~12 s of audio).
 * Once a tempo is confidently found it is LOCKED and keeps driving the beat views through quiet passages, breaks and low-confidence windows
 * (confidence fades a little, the beats never vanish). While estimates agree (within SAME_TEMPO) the lock FOLLOWS them like a PLL: the tempo
 * moves toward each estimate by at most MAX_STEP per update (slow drift, accelerando) and the phase by a fraction of its error, so there are
 * no jumps. Once locked it HOLDS for the rest of the track (no drop on silence/low confidence); it releases only on a track change, a seek
 * (the phase is invalid afterwards) or a clearly different tempo sustained for RELOCK_MS. Low-confidence estimates that agree with the held tempo
 * (same tempo, or a 2x / 0.5x relation) only nudge the phase gently; disagreeing low-confidence ones never move it.
 */
export const GOOD_CONFIDENCE = 0.3, SAME_TEMPO = 0.03, RELOCK_MS = 8000, FADE_AFTER_MS = 1500, FADE_OVER_MS = 3000, FLOOR = 0.4;
const BPM_SMOOTH = 0.35, MAX_STEP = 0.005, PHASE_SMOOTH = 0.25, WEAK_PHASE_SMOOTH = 0.08, WEAK_MIN_CONFIDENCE = 0.1;

export interface LockedTempo { bpm: number; /** performance.now() time of one beat (recent). */ anchorMs: number; confidence: number; phaseKnown: boolean }

const wrap = (x: number, period: number) => x - Math.round(x / period) * period;

export class TempoLock {
  private bpm = 0; private anchor = 0; private conf = 0; private phaseKnown = false;
  private locked = false; private lastGood = 0; private owner = "";
  private cand: { bpm: number; since: number } | null = null;

  reset() { this.locked = false; this.cand = null; this.owner = ""; }

  /** Feed one poll result (null = no estimate) at wall time `nowMs`; returns what the views should follow (null = nothing locked). */
  feed(est: LiveBpmEstimate | null, nowMs: number): LockedTempo | null {
    if (est) { // an estimate for another track or from before a seek invalidates the lock (its phase is no longer valid)
      const owner = `${est.trackId}|${est.seekSerial}`;
      if (this.owner && owner !== this.owner) this.reset();
      this.owner = owner;
    }
    const sane = Boolean(est) && Number.isFinite(est!.bpm) && est!.bpm >= 40 && est!.bpm <= 260;
    const phaseOk = (e: LiveBpmEstimate) => Number.isFinite(e.lastBeatAgoMs) && (e.lastBeatAgoMs as number) >= 0
      && !(Number.isFinite(e.beatPhaseConfidence) && (e.beatPhaseConfidence as number) <= 0.1);
    const good = sane && est!.confidence >= GOOD_CONFIDENCE;
    const hasPhase = good && phaseOk(est!);
    const lockTo = () => {
      this.locked = true; this.bpm = est!.bpm; this.conf = est!.confidence; this.phaseKnown = hasPhase;
      this.anchor = hasPhase ? nowMs - (est!.lastBeatAgoMs as number) : nowMs; this.lastGood = nowMs; this.cand = null;
    };
    if (!this.locked) { if (good) lockTo(); return this.output(nowMs); }
    if (good) {
      if (Math.abs(est!.bpm / this.bpm - 1) <= SAME_TEMPO) {
        this.cand = null; this.lastGood = nowMs; this.conf = est!.confidence;
        const want = BPM_SMOOTH * (est!.bpm - this.bpm), cap = this.bpm * MAX_STEP;
        this.bpm += Math.max(-cap, Math.min(cap, want));
        const period = 60000 / this.bpm;
        if (hasPhase) {
          const seen = nowMs - (est!.lastBeatAgoMs as number);
          this.anchor += PHASE_SMOOTH * wrap(seen - this.anchor, period); this.phaseKnown = true;
        }
      } else if (!this.cand || Math.abs(est!.bpm / this.cand.bpm - 1) > SAME_TEMPO) {
        this.cand = { bpm: est!.bpm, since: nowMs };
      } else if (nowMs - this.cand.since >= RELOCK_MS) {
        lockTo();
      }
    } else if (sane && est!.confidence >= WEAK_MIN_CONFIDENCE && phaseOk(est!)) {
      // Weak estimate: only a gentle phase nudge, and only when it agrees with the held tempo (same, or an octave away).
      const r = est!.bpm / this.bpm;
      const agrees = Math.abs(r - 1) <= SAME_TEMPO || Math.abs(r * 2 - 1) <= SAME_TEMPO;
      if (agrees) {
        const seen = nowMs - (est!.lastBeatAgoMs as number);
        this.anchor += WEAK_PHASE_SMOOTH * wrap(seen - this.anchor, 60000 / this.bpm); this.phaseKnown = true;
      }
    }
    return this.output(nowMs);
  }

  private output(nowMs: number): LockedTempo | null {
    if (!this.locked) return null;
    const period = 60000 / this.bpm;
    this.anchor += Math.floor((nowMs - this.anchor) / period) * period; // keep the anchor on the most recent beat
    const stale = nowMs - this.lastGood;
    const fade = stale <= FADE_AFTER_MS ? 1 : Math.max(0, 1 - (stale - FADE_AFTER_MS) / FADE_OVER_MS);
    return { bpm: this.bpm, anchorMs: this.anchor, confidence: Math.max(FLOOR, this.conf * fade), phaseKnown: this.phaseKnown };
  }
}

/** The locked tempo as the estimate shape the beat views already consume (its beat is at `atMs`, zero ms ago). */
export function lockedAsEstimate(locked: LockedTempo, base: LiveBpmEstimate): { estimate: LiveBpmEstimate; atMs: number } {
  return { estimate: { ...base, bpm: locked.bpm, confidence: locked.phaseKnown ? locked.confidence : Math.min(locked.confidence, 0.45), lastBeatAgoMs: 0, beatPhaseConfidence: 0.4 }, atMs: locked.anchorMs };
}
