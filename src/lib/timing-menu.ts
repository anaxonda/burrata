import type { CurrentTrackLyrics } from "../LyricsPanel.svelte";

export const TIMING_MENU = Symbol("Timing menu");

export interface Adjustment {
  readonly target: string;
  seconds: number;
  setSeconds: (seconds: number) => void;
}

export interface LyricsAdjustment extends Adjustment {
  readonly line: string;
  tap: () => void;
}

export interface TimingMenu {
  open: () => void;
  register: (panel: LyricsPanelTiming) => () => void;
}

export interface LyricsPanelTiming {
  readonly adjustment: LyricsAdjustment | null;
}

export function timingMismatchFor(result?: CurrentTrackLyrics | null) {
  const delta = result?.match?.durationDeltaSeconds;
  return result?.status === "synced" && delta != null && Number.isFinite(delta) && Math.abs(delta) > 2;
}

type LyricLine = NonNullable<CurrentTrackLyrics["lines"]>[number];
export function timedLine(line: LyricLine): line is LyricLine & { timeSeconds: number } {
  return line != null && typeof line.timeSeconds === "number" && Number.isFinite(line.timeSeconds)
    && line.timeSeconds >= 0 && typeof line.text === "string" && Boolean(line.text.trim());
}

export function adjustableLyrics(result?: CurrentTrackLyrics | null) {
  return result?.status === "synced" && !result.selectionNotice && !timingMismatchFor(result)
    && Array.isArray(result.lines) && result.lines.some(timedLine);
}
