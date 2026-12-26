/** Pure logic for the beat grid that replaces the playback bar: zoom steps, scrubbing, snap-to-beat, whole-track lines, reveal timer, settings migration. */
import { gridBeatPosition, gridBeatTimeMs, gridDownbeatBeat, type BeatGrid } from "./beat-source";

export type GridZoom = 8 | 12 | 16 | "whole";
export const GRID_ZOOM_STEPS: GridZoom[] = [8, 12, 16, "whole"];
export const DEFAULT_GRID_ZOOM: GridZoom = 12;
export const gridZoomKey = "burrata.np-beat-zoom.v1";
export const gridBarKey = "burrata.np-beat-gridbar.v1";
export const slimSeekKey = "burrata.np-slim-seek.v1";
export const snapBeatKey = "burrata.np-beat-snap.v1";
/** The strip of the first beat-view release: its strength key migrates into the new on/off setting. */
export const legacyStripKey = "burrata.np-beat-grid.v1";

export const parseGridZoom = (value: string | null | undefined): GridZoom => value === "whole" ? "whole" : value === "8" ? 8 : value === "16" ? 16 : DEFAULT_GRID_ZOOM;
export const parseBoolSetting = (value: string | null | undefined, fallback: boolean): boolean => value === "1" ? true : value === "0" ? false : fallback;

/** New setting wins; otherwise a strip that was on (Subtle/Strong) in the old release turns the grid bar on. */
export function migrateGridBar(read: (key: string) => string | null): boolean {
  const current = read(gridBarKey);
  if (current === "1" || current === "0") return current === "1";
  const legacy = read(legacyStripKey);
  return legacy === "subtle" || legacy === "strong";
}

/** Wheel / pinch step through 8 s -> 12 s -> 16 s -> Whole track (dir +1 zooms out, -1 zooms in). */
export function stepZoom(current: GridZoom, dir: 1 | -1): GridZoom {
  const i = GRID_ZOOM_STEPS.indexOf(current);
  return GRID_ZOOM_STEPS[Math.max(0, Math.min(GRID_ZOOM_STEPS.length - 1, i + dir))]!;
}
/** Double tap: Whole track <-> the last window zoom. */
export const toggleWhole = (current: GridZoom, last: GridZoom): GridZoom => current === "whole" ? (last === "whole" ? DEFAULT_GRID_ZOOM : last) : "whole";
export const windowSeconds = (zoom: GridZoom, duration: number): number => zoom === "whole" ? Math.max(1, duration) : zoom;

/** Dragging the grid left moves later in the track: the waveform follows the finger. */
export function scrubTime(startSec: number, dxPx: number, widthPx: number, windowSec: number, duration: number): number {
  if (!(widthPx > 0)) return startSec;
  return Math.max(0, Math.min(duration, startSec - dxPx / widthPx * windowSec));
}
export const wholeTrackTime = (xPx: number, widthPx: number, duration: number): number => widthPx > 0 ? Math.max(0, Math.min(duration, xPx / widthPx * duration)) : 0;

/** Time under a pointer in the scrolling window: the now-line (centre of the surface) is `centreSec`, the surface spans `windowSec`. */
export function windowTrackTime(xPx: number, widthPx: number, centreSec: number, windowSec: number, duration: number): number {
  if (!(widthPx > 0)) return centreSec;
  return Math.max(0, Math.min(duration, centreSec + (xPx - widthPx / 2) / widthPx * windowSec));
}

/** Nearest beat of the analysed grid (seconds); falls back to the input when there is no grid or the beat would be outside the track. */
export function snapToBeat(tSec: number, grid: BeatGrid | null | undefined, duration = Infinity): number {
  if (!grid) return tSec;
  const n = Math.round(gridBeatPosition(grid, tSec * 1000));
  if (grid.bounded && grid.beatsMs && Math.abs((grid.beatsMs[n] ?? Infinity) - tSec * 1000) > 750) return tSec;
  const snapped = gridBeatTimeMs(grid, n) / 1000;
  return snapped >= 0 && snapped <= duration ? snapped : tSec;
}

/** Lines for the whole-track view. Bar lines only when at least `minPx` apart, otherwise phrase marks every 8 or 16 bars; beat lines never. */
export function wholeTrackLines(grid: BeatGrid | null | undefined, duration: number, widthPx: number, minPx = 4): { kind: "bar" | "phrase8" | "phrase16" | "none"; times: number[] } {
  if (!grid || !(duration > 0) || !(widthPx > 0)) return { kind: "none", times: [] };
  const barSec = 60 / grid.bpm * grid.beatsPerBar, pxPerBar = barSec / duration * widthPx;
  const kind = pxPerBar >= minPx ? "bar" : pxPerBar * 8 >= minPx ? "phrase8" : pxPerBar * 16 >= minPx ? "phrase16" : "none";
  if (kind === "none") return { kind, times: [] };
  const every = kind === "bar" ? 1 : kind === "phrase8" ? 8 : 16;
  const down = gridDownbeatBeat(grid), first = Math.ceil(gridBeatPosition(grid, 0) - 1e-6), last = Math.floor(gridBeatPosition(grid, duration * 1000));
  const times: number[] = [];
  for (let n = first; n <= last; n++) {
    if (grid.bounded && (n < 0 || n >= grid.beatCount)) continue;
    const fromDown = n - down;
    if (fromDown % grid.beatsPerBar !== 0) continue;
    if (((fromDown / grid.beatsPerBar) % every + every) % every !== 0) continue;
    times.push(gridBeatTimeMs(grid, n) / 1000);
  }
  return { kind, times };
}

/** Reveal of the normal playback bar while the grid replaces it: starts hidden; poke() shows it and (re)arms the hide timer; never hides while blocked. */
export interface Reveal { poke(): void; hide(): void; stop(): void }
export function createReveal(options: { delayMs?: number; blocked: () => boolean; onChange: (revealed: boolean) => void }): Reveal {
  const delay = options.delayMs ?? 3000;
  let timer: ReturnType<typeof setTimeout> | null = null, revealed = false;
  const set = (v: boolean) => { if (revealed !== v) { revealed = v; options.onChange(v); } };
  const arm = () => { if (timer) clearTimeout(timer); timer = setTimeout(() => { timer = null; if (options.blocked()) arm(); else set(false); }, delay); };
  return {
    poke() { set(true); arm(); },
    hide() { if (timer) clearTimeout(timer); timer = null; set(false); },
    stop() { if (timer) clearTimeout(timer); timer = null; revealed = false; },
  };
}
/** Pointer near the bottom edge (mouse only) reveals the bar. */
export const nearBottomEdge = (clientY: number, viewportHeight: number, thresholdPx = 70): boolean => viewportHeight - clientY <= thresholdPx && clientY <= viewportHeight;

/** Whether the mouse asks for the hidden player bar. The grid's own row (times, zoom) lies inside the bottom strip, so over the
 *  grid only the very edge counts: otherwise the bar would slide over the zoom button before it can be clicked. */
export const asksForPlayer = (clientY: number, viewportHeight: number, overGrid: boolean): boolean => nearBottomEdge(clientY, viewportHeight, overGrid ? 8 : 70);

/** Tap on the zoom pill: 8 -> 12 -> 16 -> Whole -> 8. */
export function cycleZoom(current: GridZoom): GridZoom {
  const i = GRID_ZOOM_STEPS.indexOf(current);
  return GRID_ZOOM_STEPS[(i + 1) % GRID_ZOOM_STEPS.length]!;
}
