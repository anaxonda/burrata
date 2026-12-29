import type { LiveBpmEstimate, LiveKeyEstimate } from "./types";

export type LiveBpmOwner = { generation: number; seekSerial: number; trackId: string };

/** Reject estimates from an earlier track, seek, or native playback generation. */
export function isCurrentLiveBpmEstimate(value: LiveBpmEstimate | null | undefined, owner: LiveBpmOwner): value is LiveBpmEstimate {
  return Boolean(value && Number.isSafeInteger(value.generation) && value.generation === owner.generation &&
    Number.isSafeInteger(value.seekSerial) && value.seekSerial === owner.seekSerial && value.trackId === owner.trackId &&
    Number.isFinite(value.bpm) && value.bpm > 0 && value.bpm <= 400 &&
    Number.isFinite(value.confidence) && value.confidence >= 0 && value.confidence <= 1 &&
    Number.isFinite(value.windowSeconds) && value.windowSeconds > 0);
}

const LIVE_KEYS = new Set(["A", "Am", "Bb", "Bbm", "B", "Bm", "C", "Cm", "Db", "Dbm", "D", "Dm", "Eb", "Ebm", "E", "Em", "F", "Fm", "Gb", "Gbm", "G", "Gm", "Ab", "Abm"]);

/** Reject a provisional key from an earlier track, seek, or playback generation. */
export function isCurrentLiveKeyEstimate(value: LiveKeyEstimate | null | undefined, owner: LiveBpmOwner): value is LiveKeyEstimate {
  return Boolean(value && Number.isSafeInteger(value.generation) && value.generation === owner.generation &&
    Number.isSafeInteger(value.seekSerial) && value.seekSerial === owner.seekSerial && value.trackId === owner.trackId &&
    LIVE_KEYS.has(value.key) && Number.isFinite(value.profileFit) && value.profileFit >= .2 && value.profileFit <= 1 &&
    Number.isFinite(value.profileMargin) && value.profileMargin >= .01 && value.profileMargin <= 2 &&
    Number.isFinite(value.windowSeconds) && value.windowSeconds >= 8 && value.windowSeconds <= 12.01);
}

const LOW_TEMPO_CONFIDENCE = 0.5;

/** The octave alternative (half/double) supplied by the detector, if any. Never invented. */
export function bpmOctaveAlternative(value: { bpm: number; relatedTempoAlternativeBpm?: number | null }): number | null {
  const alternative = value.relatedTempoAlternativeBpm;
  return typeof alternative === "number" && Number.isFinite(alternative) && alternative > 0 && alternative <= 400 &&
    Math.abs(Math.max(value.bpm, alternative) / Math.min(value.bpm, alternative) - 2) < .08 ? alternative : null;
}

/** The tempo number as shown: whole, or with one decimal where detail matters (never the raw float). */
export function bpmNumber(bpm: number, precise = false): string {
  return precise && !Number.isInteger(bpm) ? bpm.toFixed(1) : String(Math.round(bpm));
}

/** One tempo only, whole BPM in lists; "≈" prefix only when the octave choice is genuinely uncertain. */
export function liveBpmLabel(value: { bpm: number; confidence?: number | null; relatedTempoAlternativeBpm?: number | null }, options: { precise?: boolean } = {}): string {
  const shown = bpmNumber(value.bpm, options.precise);
  const uncertain = bpmOctaveAlternative(value) !== null && typeof value.confidence === "number" && value.confidence < LOW_TEMPO_CONFIDENCE;
  return `${uncertain ? "≈" : ""}${shown} BPM`;
}

/** Tooltip text naming the half/double alternative, shown only in tooltip/Track info. */
export function bpmAlternativeHint(value: { bpm: number; relatedTempoAlternativeBpm?: number | null }): string | null {
  const alternative = bpmOctaveAlternative(value);
  return alternative === null ? null : `Could also be felt as ${Math.round(alternative)} BPM (${alternative < value.bpm ? "half" : "double"} time)`;
}

export type TempoPair = { bpm: number; other: number };
type TempoSource = { bpm?: number; relatedTempoAlternativeBpm?: number | null };

/** Use the detector's octave choice, but derive both rounded numbers from the beat clock.
 * Keep the choice through small drift and missing alternatives until the lock changes. */
export function tempoPair(bpm: number, source?: TempoSource | null, previous?: TempoPair | null): TempoPair | null {
  const supplied = bpmOctaveAlternative({ bpm, relatedTempoAlternativeBpm: source?.relatedTempoAlternativeBpm })
    ?? bpmOctaveAlternative({ bpm, relatedTempoAlternativeBpm: source?.bpm });
  const factor = supplied ? (supplied < bpm ? .5 : 2)
    : previous && Math.abs(bpm / previous.bpm - 1) < .04 ? previous.other / previous.bpm
    : bpm > 120 ? .5 : bpm < 80 ? 2 : null;
  return factor ? { bpm, other: bpm * factor } : null;
}

export function pairLabel(pair: TempoPair, compact = false): string {
  return `${bpmNumber(pair.bpm)} / ${bpmNumber(pair.other)}${compact ? "" : " BPM"}`;
}
