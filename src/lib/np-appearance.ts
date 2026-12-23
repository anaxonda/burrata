/** Now Playing appearance choices (stored per device): the backdrop behind the cover and the cover style. */
export type ArtworkBackground = "ambient" | "black";
export type ArtworkStyle = "square" | "record";
export const artworkBackgroundKey = "burrata.np-background.v1";
export const artworkStyleKey = "burrata.np-artwork-style.v1";

export function parseArtworkBackground(value: string | null | undefined): ArtworkBackground { return value === "black" ? "black" : "ambient"; }
export function parseArtworkStyle(value: string | null | undefined): ArtworkStyle { return value === "record" ? "record" : "square"; }
export function loadNpAppearance(storage: Pick<Storage, "getItem">): { background: ArtworkBackground; style: ArtworkStyle } {
  const read = (key: string) => { try { return storage.getItem(key); } catch { return null; } };
  return { background: parseArtworkBackground(read(artworkBackgroundKey)), style: parseArtworkStyle(read(artworkStyleKey)) };
}
/** The disc turns only while audio plays and the page is visible; otherwise the animation is paused (it keeps its angle). */
export function recordPlayState(playing: boolean, pageHidden: boolean): "running" | "paused" { return playing && !pageHidden ? "running" : "paused"; }

/** "still": the record keeps its look but does not turn (no animation at all). */
export type SpinSpeed = "still" | "record" | "bars2" | "bar" | "beat";
export const spinSpeedKey = "burrata.np-spin-speed.v1";
export const parseSpinSpeed = (value: string | null | undefined): SpinSpeed => value === "still" || value === "bars2" || value === "bar" || value === "beat" ? value : "record";
/** Tempo the disc follows. One place to change when a live beat source ({source, bpm, phase, confidence}) replaces track BPM. */
export interface TempoSource { bpm?: number | null; confidence?: number | null }
export function trackTempo(track: { bpm?: number | null } | null | undefined, live?: TempoSource | null): TempoSource | null {
  if (live?.bpm) return live;
  return track?.bpm ? { bpm: track.bpm } : null;
}
export const RECORD_RPM = 100 / 3;
/** Revolutions per minute: 33 1/3 unless a follow-tempo mode has a usable BPM (60-220 after no folding; low confidence falls back). */
export function spinRpm(mode: SpinSpeed, tempo: TempoSource | null | undefined): number {
  if (mode === "still") return 0;
  const bpm = tempo?.bpm;
  if (mode === "record" || !bpm || !Number.isFinite(bpm) || bpm < 40 || bpm > 260) return RECORD_RPM;
  if (tempo?.confidence != null && tempo.confidence < 0.4) return RECORD_RPM;
  return mode === "bars2" ? bpm / 8 : mode === "bar" ? bpm / 4 : bpm;
}
export const spinSeconds = (rpm: number) => 60 / rpm;

/** Manual fine-tuning of the record's speed: a multiplier on whichever mode is selected, in fixed steps (clamped 0.25-4). */
export const SPIN_MULTIPLIERS = [0.5, 0.67, 0.8, 1, 1.25, 1.5, 2] as const;
export const spinMultiplierKey = "burrata.np-spin-multiplier.v1";
export const clampSpinMultiplier = (m: number) => Number.isFinite(m) ? Math.min(4, Math.max(0.25, m)) : 1;
/** Any stored value snaps to the nearest step. */
export function parseSpinMultiplier(value: string | number | null | undefined): number {
  const n = clampSpinMultiplier(typeof value === "number" ? value : value == null || value === "" ? NaN : Number(value));
  return SPIN_MULTIPLIERS.reduce((best, step) => Math.abs(step - n) < Math.abs(best - n) ? step : best, 1 as number);
}
/** One step up (+1) or down (-1); stays at the ends. */
export function stepSpinMultiplier(current: number, direction: 1 | -1): number {
  const at = SPIN_MULTIPLIERS.indexOf(parseSpinMultiplier(current) as (typeof SPIN_MULTIPLIERS)[number]);
  return SPIN_MULTIPLIERS[Math.min(SPIN_MULTIPLIERS.length - 1, Math.max(0, at + direction))]!;
}
/** Seconds per turn: the mode's speed times the multiplier (turning is reduced to a stop elsewhere under reduced motion). */
export const spinSecondsWith = (rpm: number, multiplier: number) => rpm > 0 ? 60 / (rpm * clampSpinMultiplier(multiplier)) : Infinity;
export const spinMultiplierLabel = (m: number) => `×${m}`;

/** Ambient background movement: Still / Slow drift (default) / Lively. Reduce-motion forces Still. */
export type BackgroundMovement = "still" | "drift" | "lively";
export const backgroundMovementKey = "burrata.np-bg-movement.v1";
export const parseBackgroundMovement = (value: string | null | undefined): BackgroundMovement => value === "still" || value === "lively" ? value : "drift";
/** Seconds for one cycle of the background drift; 0 = still. */
export function driftSeconds(level: BackgroundMovement, reduceMotion: boolean): number {
  if (reduceMotion || level === "still") return 0;
  return level === "lively" ? 35 : 70;
}

/** Beat effects (views built later on the beat API): each switchable, strength Off (default) / Subtle / Strong. Keys only for now. */
export type BeatEffect = "pulse" | "ring" | "grid";
export type BeatStrength = "off" | "subtle" | "strong";
export const beatEffectKey = (effect: BeatEffect) => `burrata.np-beat-${effect}.v1`;
export const parseBeatStrength = (value: string | null | undefined): BeatStrength => value === "subtle" || value === "strong" ? value : "off";
/** Pulse sizes the later views must respect: small, never a flash (scale fraction, extra glow opacity). Reduce-motion forces 0. */
export function pulseLimits(strength: BeatStrength, reduceMotion: boolean): { scale: number; opacity: number } {
  if (reduceMotion || strength === "off") return { scale: 0, opacity: 0 };
  return strength === "strong" ? { scale: 0.028, opacity: 0.15 } : { scale: 0.012, opacity: 0.07 };
}
/** Only true flashes (WCAG 2.3.1: large, bright, over a big area) are capped; small beat pulses follow the beat at any tempo. */
export const MAX_FLASHES_PER_SECOND = 3;
/** Subtle pulses every other beat above this tempo; Strong pulses every beat. */
export const SUBTLE_HALF_TIME_BPM = 180;
export const pulseEveryBeats = (strength: BeatStrength, bpm: number): 1 | 2 => strength === "subtle" && bpm > SUBTLE_HALF_TIME_BPM ? 2 : 1;

export const sideBySideKey = "burrata.np-side-lyrics.v1";
/** Desktop only: artwork left, lyrics right. Below this window width the normal stacked view is used. */
export const SIDE_BY_SIDE_MIN_WIDTH = 1100;
export const parseSideBySide = (value: string | null | undefined): boolean => value === "1";
export const sideBySideActive = (enabled: boolean, phone: boolean, width: number) => enabled && !phone && width >= SIDE_BY_SIDE_MIN_WIDTH;

/**
 * Where the beat grid sits: "bar" = frosted bar in the chrome under the cover (replaces the playback bar), "across" = drawn over the lower
 * third of the artwork (no box), "full" = spans the whole view width (no box) at a vertical position.
 */
export type GridPlacement = "bar" | "across" | "full";
export type GridVertical = "top" | "centre" | "bottom";
export const gridPlacementKey = "burrata.np-grid-placement.v1";
export const gridVerticalKey = "burrata.np-grid-vertical.v1";
export const parseGridPlacement = (value: string | null | undefined): GridPlacement => value === "across" || value === "full" ? value : "bar";
export const parseGridVertical = (value: string | null | undefined): GridVertical => value === "top" || value === "centre" ? value : "bottom";
/** Manual beat-view latency offset in ms (positive = visuals later), for output devices the engine cannot measure (Bluetooth, AirPlay/RAOP sinks run 1.5-2 s late). */
export const BEAT_LATENCY_LIMIT_MS = 2000;
export const beatLatencyKey = "burrata.np-beat-latency-ms.v1";
export function parseBeatLatency(value: string | number | null | undefined): number {
  const n = typeof value === "number" ? value : Number.parseFloat(value ?? "");
  return Number.isFinite(n) ? Math.round(Math.max(-BEAT_LATENCY_LIMIT_MS, Math.min(BEAT_LATENCY_LIMIT_MS, n))) : 0;
}
/** Design variants kept switchable for review (localStorage only, no settings row): ring a|b|c, strip a|b|c. */
export const beatVariantKey = (kind: "ring" | "grid") => `burrata.np-beat-${kind}-variant.v1`;
export const parseBeatVariant = (value: string | null | undefined): "a" | "b" | "c" | null => value === "a" || value === "b" || value === "c" ? value : null;
