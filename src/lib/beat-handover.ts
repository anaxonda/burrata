import { beatSource, type BeatModel, type BeatSource } from "./beat-source";
import type { LivePhaseClock } from "./tempo-lock";

type Clock = { positionSec: number; nowMs: number };

/** A phase difference up to this part of a beat is eased away over EASE_BEATS; anything larger, or another tempo, is one switch. */
export const EASE_PHASE = 0.3, EASE_BEATS = 4, SAME_PERIOD = 0.08;
const STEADY = 0.3, SEEK_MS = 1000, READERS_APART_MS = 250;
const mod = (n: number, m: number) => ((n % m) + m) % m;
/** Also the same grid read again: progress updates parse it anew. */
const same = (a: BeatModel, b: BeatModel) => a === b || a.source === "live" && b.source === "live" || a.source === "grid" && b.source === "grid"
  && a.grid.firstBeatMs === b.grid.firstBeatMs && a.grid.bpm === b.grid.bpm && a.grid.beatCount === b.grid.beatCount;
const wrap = (x: number) => x - Math.round(x);

/** Who the beat belongs to: the song and this playing of it (queue place, connection, seek). */
export const beatOwner = (trackId: string, playbackIdentity?: string | null) => JSON.stringify([trackId, playbackIdentity ?? null]);

/**
 * One beat reading while the source behind it changes (live estimate, first seconds' grid, whole-song grid). The old source keeps
 * the beat until the new one takes over, so the pulse, ring and record never stop or jump:
 * same tempo and nearly the same phase = the difference is eased away; otherwise the new source starts on its own next beat.
 * A new song, a seek and a source that says "no beat here" take effect at once.
 */
export class BeatHandover {
  private model: BeatModel | null = null;
  private next: { model: BeatModel; beat: number } | null = null;
  private owner = "";
  private lastMs = NaN;
  /** The phase clock of the source in use: the views replace theirs when the live estimate ends. */
  private tracker?: LivePhaseClock;
  /** Beats added to the new source's bar position, so a ring without known bars carries on where it was. */
  private bars = 0;
  /** Remaining phase difference in beats, and the beat position where it was `ease`. */
  private ease = 0; private easeFrom = 0;

  at(model: BeatModel, owner: string, clock: Clock, latencyMs: number, tracker?: LivePhaseClock): BeatSource {
    const songMs = clock.positionSec * 1000, elapsed = songMs - this.lastMs;
    const continuous = this.model !== null && owner === this.owner && elapsed >= -READERS_APART_MS && elapsed <= SEEK_MS;
    this.lastMs = songMs; this.owner = owner;
    if (!continuous) {
      this.model = model; this.tracker = tracker; this.next = null; this.bars = this.ease = 0;
      return beatSource(model, clock, latencyMs, tracker);
    }
    // Live estimates arrive every few seconds on one lock, and its phase clock already smooths them.
    if (same(model, this.model!)) {
      this.model = model; this.tracker = tracker; this.next = null;
      return this.shown(beatSource(model, clock, latencyMs, tracker));
    }
    const fresh = beatSource(model, clock, latencyMs, tracker);
    const old = this.shown(beatSource(this.model!, clock, latencyMs, this.tracker));
    if (old.confidence < STEADY || fresh.confidence < STEADY) return this.take(model, fresh, tracker, 0, 0);
    const offset = old.beat + old.phase - fresh.beat - fresh.phase, phase = wrap(offset);
    if (Math.abs(fresh.periodMs / old.periodMs - 1) <= SAME_PERIOD && Math.abs(phase) <= EASE_PHASE) {
      return this.take(model, fresh, tracker, Math.round(old.beatInBar + old.phase - fresh.beatInBar - fresh.phase), phase);
    }
    // Another tempo or about half a beat apart: wait for the new source's next beat, then count on from the old one.
    if (!this.next || !same(this.next.model, model)) this.next = { model, beat: fresh.beat };
    if (fresh.beat <= this.next.beat) return old;
    return this.take(model, fresh, tracker, Math.round(old.beatInBar + old.phase + 0.25) - fresh.beatInBar, 0);
  }

  private take(model: BeatModel, fresh: BeatSource, tracker: LivePhaseClock | undefined, bars: number, ease: number) {
    this.model = model; this.tracker = tracker; this.next = null;
    this.bars = bars; this.ease = ease; this.easeFrom = fresh.beat + fresh.phase;
    return this.shown(fresh);
  }

  private shown(src: BeatSource): BeatSource {
    if (!this.ease && !this.bars) return src;
    const position = src.beat + src.phase, left = Math.max(0, 1 - Math.max(0, position - this.easeFrom) / EASE_BEATS);
    const eased = position + this.ease * left, beat = Math.floor(eased), phase = eased - beat;
    // A known bar is a fact about the song; only an arbitrary count is carried over.
    const shift = beat - src.beat + (src.bar === null && !src.downbeat ? this.bars : 0);
    const beatInBar = mod(src.beatInBar + shift, src.beatsPerBar);
    return { ...src, beat, phase, beatInBar, msSinceBeat: phase * src.periodMs,
      bar: src.bar === null ? null : src.bar + Math.floor((src.beatInBar + shift) / src.beatsPerBar),
      downbeat: src.bar !== null && beatInBar === 0 };
  }
}
