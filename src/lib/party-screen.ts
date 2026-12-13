/** Pure helpers for the party screen (PartyKiosk): layout choice, synced lyric line, time text, wake lock. */

export type ScreenLayout = "wide" | "stacked" | "phone";

/** Phone: the short side is under 600 px (cover, title and QR only). Wide: landscape TV or tablet (cover left, info right). Stacked: portrait tablet. */
export function screenLayout(width: number, height: number): ScreenLayout {
  if (Math.min(width, height) < 600) return "phone";
  return height > width ? "stacked" : "wide";
}

export interface SyncedLine { timeSeconds: number; text: string }

/** The index of the line being sung at `position`, or -1 before the first line. Lines must be sorted. */
export function activeSyncedLine(lines: SyncedLine[], position: number): number {
  let active = -1;
  for (let index = 0; index < lines.length; index++) {
    if (lines[index]!.timeSeconds <= position) active = index; else break;
  }
  return active;
}

/** Keep only well-formed timed lines, sorted by time. */
export function cleanSyncedLines(lines: unknown): SyncedLine[] {
  if (!Array.isArray(lines)) return [];
  return lines
    .filter((line): line is SyncedLine => line != null && typeof line.timeSeconds === "number" && Number.isFinite(line.timeSeconds) && line.timeSeconds >= 0 && typeof line.text === "string" && line.text.trim() !== "")
    .map((line) => ({ timeSeconds: line.timeSeconds, text: line.text.trim() }))
    .sort((a, b) => a.timeSeconds - b.timeSeconds);
}

/** "-3:07" for the time left, or "" when the length is unknown. */
export function remainingText(position: number, duration: number | undefined): string {
  if (!duration || !Number.isFinite(duration) || duration <= 0) return "";
  const left = Math.max(0, Math.round(duration - position));
  return `-${Math.floor(left / 60)}:${String(left % 60).padStart(2, "0")}`;
}

export const progressFraction = (position: number, duration: number | undefined): number =>
  duration && duration > 0 ? Math.min(1, Math.max(0, position / duration)) : 0;

/** True when nothing is playing and nothing is queued: the join QR goes big and central. */
export const partyIsEmpty = (nowPlaying: unknown, queue: readonly unknown[] | undefined): boolean => !nowPlaying && !(queue?.length);

/** Only the host's own screen may control playback; a guest session never can. */
export const canControlParty = (guest: boolean | undefined): boolean => guest !== true;

/** The link as people read it: no scheme, no trailing slash. */
export const plainLink = (link: string | null | undefined): string => (link ?? "").replace(/^https?:\/\//, "").replace(/\/$/, "");

/** Keep the screen awake with the Wake Lock API; re-acquired when the page becomes visible again. Returns a release function. */
export function keepScreenAwake(nav: { wakeLock?: { request(type: "screen"): Promise<{ release(): Promise<void> }> } } | undefined = typeof navigator === "undefined" ? undefined : navigator, doc: Pick<Document, "addEventListener" | "removeEventListener" | "visibilityState"> | undefined = typeof document === "undefined" ? undefined : document): () => void {
  // The Android app's WebView has no reliable Wake Lock: its shell exposes a native keep-screen-on flag instead.
  const native = (globalThis as unknown as { BurrataAndroid?: { keepScreenOn?: (on: boolean) => void } }).BurrataAndroid;
  const setNative = (on: boolean) => { try { native?.keepScreenOn?.(on); } catch { /* the bridge is gone: nothing to hold */ } };
  setNative(true);
  if (!nav?.wakeLock || !doc) return () => setNative(false);
  let sentinel: { release(): Promise<void> } | null = null;
  let stopped = false;
  const acquire = async () => {
    try {
      const lock = await nav.wakeLock!.request("screen");
      if (stopped) void lock.release().catch(() => {}); else sentinel = lock;
    } catch { /* Refused (battery saver, not visible): stay as is. */ }
  };
  const visible = () => { if (doc.visibilityState === "visible" && !stopped) void acquire(); };
  doc.addEventListener("visibilitychange", visible);
  void acquire();
  return () => { stopped = true; setNative(false); doc.removeEventListener("visibilitychange", visible); void sentinel?.release().catch(() => {}); sentinel = null; };
}
