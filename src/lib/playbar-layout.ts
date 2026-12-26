// Responsive tiers for the bottom playbar, measured from the playbar's own width.
export type PlaybarTier = "wide" | "medium" | "narrow";
export type PlaybarControl =
  | "shuffle" | "autoplayRadio" | "previous" | "playPause" | "next" | "repeat"
  | "waveform" | "display" | "fullscreen" | "heart" | "queue" | "volume" | "lyrics" | "info";

export const PLAYBAR_WIDE_MIN = 900;
export const PLAYBAR_MEDIUM_MIN = 560;

/** An unmeasured width (0, NaN, undefined) is treated as wide so the desktop layout is the default. */
export function playbarTier(width: number | null | undefined): PlaybarTier {
  if (!width || !Number.isFinite(width) || width >= PLAYBAR_WIDE_MIN) return "wide";
  return width >= PLAYBAR_MEDIUM_MIN ? "medium" : "narrow";
}

const mediumInline: ReadonlySet<PlaybarControl> = new Set(["previous", "playPause", "next", "fullscreen", "heart", "queue"]);
/** The phone Now Playing sheet draws its own controls: transport, favorite, queue, lyrics, details. */
export const phoneNowPlayingInline: ReadonlySet<PlaybarControl> = new Set(["shuffle", "previous", "playPause", "next", "repeat", "heart", "queue", "lyrics", "info"]);
const narrowInline: ReadonlySet<PlaybarControl> = new Set(["playPause", "next"]);

/** Controls drawn directly in the bar for a tier. Everything else lives in the overflow menu. */
export function playbarInline(tier: PlaybarTier, control: PlaybarControl): boolean {
  return tier === "wide" || (tier === "medium" ? mediumInline : narrowInline).has(control);
}
export function playbarInOverflow(tier: PlaybarTier, control: PlaybarControl): boolean {
  return !playbarInline(tier, control);
}

export function miniProgress(position: number, duration: number) {
  if (!Number.isFinite(position) || !Number.isFinite(duration) || duration <= 0) return 0;
  return Math.min(100, Math.max(0, position / duration * 100));
}

/** The mini bar's transform. It moves in whole device pixels, so a report that moves it less than one draws nothing;
 * a CSS transition would be restarted by every report and redraw 60 times a second. The bar is at most as wide as the window. */
export function miniProgressTransform(position: number, duration: number,
  pixels = (globalThis.innerWidth || 0) * (globalThis.devicePixelRatio || 1)) {
  const played = miniProgress(position, duration) / 100;
  const steps = Math.max(1, Math.round(pixels) || 1000);
  return `scaleX(${Math.round(played * steps) / steps})`;
}
