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

export interface LockedTempo { bpm: number; /** Song-clock time of one beat (recent). */ anchorMs: number; confidence: number; phaseKnown: boolean }

const wrap = (x: number, period: number) => x - Math.round(x / period) * period;

export class TempoLock {
  private bpm = 0; private anchor = 0; private conf = 0; private phaseKnown = false;
  private observed = 0;
  private locked = false; private lastGood = 0; private owner = "";
  private cand: { bpm: number; since: number } | null = null;

  reset() { this.locked = false; this.cand = null; this.owner = ""; }

  /** Feed one poll result (null = no estimate) at song time `nowMs`; returns what the views should follow (null = nothing locked). */
  feed(est: LiveBpmEstimate | null, nowMs: number): LockedTempo | null {
    if (typeof est?.windowEndSeconds === "number" && Number.isFinite(est.windowEndSeconds)) {
      nowMs = est.windowEndSeconds * 1000;
    }
    if (est) { // an estimate for another track or from before a seek invalidates the lock (its phase is no longer valid)
      const owner = `${est.trackId}|${est.generation}|${est.seekSerial}|${est.radioBeatEpoch ?? 0}`;
      if (this.owner && owner !== this.owner) this.reset();
      this.owner = owner;
    }
    const sane = Boolean(est) && Number.isFinite(est!.bpm) && est!.bpm >= 40 && est!.bpm <= 260;
    // High tempo autocorrelation alone is common in sustained pads.
    // Hold the existing phase through ambiguous windows, never start on one.
    const phaseOk = (e: LiveBpmEstimate) => Number.isFinite(e.lastBeatAgoMs) && (e.lastBeatAgoMs as number) >= 0
      && !(Number.isFinite(e.beatPhaseConfidence) && (e.beatPhaseConfidence as number) < 0.08);
    const good = sane && est!.confidence >= GOOD_CONFIDENCE && phaseOk(est!);
    const hasPhase = good;
    const lockTo = () => {
      this.locked = true; this.observed = this.bpm = est!.bpm; this.conf = est!.confidence; this.phaseKnown = hasPhase;
      this.anchor = hasPhase ? nowMs - (est!.lastBeatAgoMs as number) : nowMs; this.lastGood = nowMs; this.cand = null;
    };
    if (!this.locked) { if (good) lockTo(); return this.output(nowMs); }
    if (good) {
      if (Math.abs(est!.bpm / this.bpm - 1) <= SAME_TEMPO) {
        this.cand = null; this.lastGood = nowMs; this.conf = est!.confidence;
        // Preserve phase at this observation. Changing the period around an
        // old anchor would apply the new rate retroactively to several seconds.
        const cycles = (nowMs - this.anchor) * this.bpm / 60000;
        // A strong observation represents the preceding eight seconds.
        // Project its trend one poll forward to the next interval's centre.
        const strong = hasPhase && (est!.beatPhaseConfidence ?? 0) >= 0.45;
        const trend = est!.bpm - this.observed;
        this.observed = est!.bpm;
        const want = strong ? est!.bpm - this.bpm + trend : BPM_SMOOTH * (est!.bpm - this.bpm);
        const cap = this.bpm * MAX_STEP;
        this.bpm += Math.max(-cap, Math.min(cap, want));
        const period = 60000 / this.bpm;
        this.anchor = nowMs - (cycles - Math.floor(cycles)) * period;
        if (hasPhase) {
          const seen = nowMs - (est!.lastBeatAgoMs as number);
          const delta = wrap(seen - this.anchor, period);
          if (!this.phaseKnown || Math.abs(delta) < 0.38 * period) {
            this.anchor += this.phaseKnown && !strong ? PHASE_SMOOTH * delta : delta;
            this.phaseKnown = true;
          }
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

/** Unwrapped beat count. Advance on song time at the previous rate, then
 * spend at most 20% of each step correcting the shortest phase error.
 * Polls may change tempo and anchor together, even at a beat boundary. */
export class LivePhaseClock {
  private last = NaN;
  private position = 0;
  private rate = 0;
  at(songMs: number, anchorMs: number, bpm: number): number {
    const target = (songMs - anchorMs) * bpm / 60000;
    const elapsed = songMs - this.last;
    if (!Number.isFinite(elapsed) || elapsed < 0 || elapsed > 1000) {
      this.position = target;
    } else {
      const step = elapsed * this.rate;
      this.position += step;
      const error = wrap(target - this.position, 1);
      this.position += Math.sign(error) * Math.min(Math.abs(error), step * 0.2);
    }
    this.last = songMs;
    this.rate = bpm / 60000;
    return this.position;
  }
  /** The count another reader is advancing, at `songMs`, without advancing it; null when nobody has done so within a second. */
  peek(songMs: number): number | null {
    const elapsed = songMs - this.last;
    return Math.abs(elapsed) <= 1000 ? this.position + elapsed * this.rate : null;
  }
}

type Observation = { at: number; bpm: number; anchor: number };
function agrees(a: Observation, b: Observation, tolerance: number) {
  const period = 60000 / a.bpm;
  return Math.abs(b.bpm / a.bpm - 1) <= SAME_TEMPO &&
    Math.abs(wrap(b.anchor - a.anchor, period)) <= tolerance * period;
}

/** Gate the rolling grid before it reaches the phase-locked loop. Legacy
 * servers omit trailingGrid and retain the original estimator policy. */
export class LiveGridLock {
  private readonly loop = new TempoLock();
  private accepted = false;

  /** False during a hold. Never persist the extrapolation as a measurement. */
  get measured() { return this.accepted; }

  private lastModel = -Infinity;
  private recent: (Observation | null)[] = [];
  private last: Observation | null = null;
  private confirmations = 0;
  private missed = 0;
  private conflicts = 0;
  private owner = "";
  /** When a beat now in doubt was last confirmed: it keeps running until another one is, or for the usual 15 seconds. */
  private carried = -Infinity;

  reset() {
    this.carried = -Infinity;
    this.accepted = false;
    this.loop.reset();
    this.lastModel = -Infinity;
    this.recent = [];
    this.last = null;
    this.confirmations = this.missed = this.conflicts = 0;
    this.owner = "";
  }

  feed(est: LiveBpmEstimate | null, now: number): LockedTempo | null {
    this.accepted = false;
    if (est) {
      const legacy = est.trailingGrid === undefined;
      const owner = [est.trackId, est.generation, est.seekSerial, est.radioBeatEpoch ?? 0, legacy].join("|");
      if (owner !== this.owner) this.reset();
      this.owner = owner;
      if (legacy) {
        this.accepted = true;
        return this.loop.feed(est, now);
      }
      if (est.windowEndSeconds != null && Number.isFinite(est.windowEndSeconds)) now = est.windowEndSeconds * 1000;
    }
    const since = this.last?.at ?? this.carried;
    if (Number.isFinite(since) && (now < since || now - since >= 15000)) {
      const owner = this.owner;
      this.reset();
      this.owner = owner;
    }
    const obs = est?.trailingGrid && est.windowSeconds >= 8 && est.confidence >= (this.last ? 0.60 : 0.63) &&
      est.bpm >= 40 && est.bpm <= 260 && est.lastBeatAgoMs != null && est.lastBeatAgoMs >= 0
      ? { at: now, anchor: now - est.lastBeatAgoMs, bpm: est.bpm } : null;
    // A gated model window already confirms multiple beats. Use the same
    // phase clock across handovers and never hold a lost model indefinitely.
    if (obs && est?.modelGrid) {
      this.lastModel = now;
      this.last = obs;
      this.confirmations = 3;
      this.missed = this.conflicts = 0;
      this.carried = -Infinity;
      this.accepted = true;
      this.loop.reset();
      return this.loop.feed(est, now);
    }
    // The model went quiet: its beat runs on like any other in doubt, until the light method confirms one.
    if (Number.isFinite(this.lastModel) && now - this.lastModel > 8000) {
      this.carried = this.lastModel;
      this.lastModel = -Infinity;
      this.last = null;
      this.confirmations = this.missed = this.conflicts = 0;
    }
    const pair = obs && this.recent.some(a => a && now > a.at && now - a.at <= 7000 && agrees(a, obs, 0.12));
    this.recent.push(obs);
    if (this.recent.length > 2) this.recent.shift();
    // Allow more phase drift once running. Compare to the last accepted
    // observation so one outlier cannot validate the next offbeat.
    if (obs && (this.last ? agrees(this.last, obs, 0.30) : pair)) {
      this.accepted = true;
      if (Number.isFinite(this.carried)) {
        this.loop.reset();
        this.carried = -Infinity;
      }
      this.last = obs;
      this.lastModel = -Infinity;
      this.confirmations++;
      this.missed = this.conflicts = 0;
      return this.loop.feed(est, now);
    }
    if (this.last) {
      this.missed++;
      if (obs) this.conflicts++;
      if (!Number.isFinite(this.lastModel) && (this.conflicts >= 2 || (this.confirmations < 3 && this.missed >= 2))) {
        if (this.confirmations < 2) {
          this.reset();
          return null;
        }
        this.carried = this.last.at;
        this.last = null;
        this.confirmations = this.missed = this.conflicts = 0;
      }
    }
    return this.loop.feed(null, now);
  }
}
