/**
 * A guest's own choice of lyrics, kept in this browser. The host stores nothing: the pick is sent
 * along again whenever the song's lyrics load.
 */
const KEY = "burrata.guest.lyrics";
const LIMIT = 200;

export interface NamedSong { trackName?: string | null; artistName?: string | null; durationSeconds?: number | null }

function songKey(song: NamedSong | null | undefined): string {
  const title = song?.trackName?.trim().toLowerCase(), artist = song?.artistName?.trim().toLowerCase();
  return title && artist ? `${title}\n${artist}\n${Math.round(song?.durationSeconds ?? 0)}` : "";
}

function read(storage: Storage): [string, string][] {
  try {
    const value: unknown = JSON.parse(storage.getItem(KEY) ?? "[]");
    return Array.isArray(value) ? value.filter((row): row is [string, string] =>
      Array.isArray(row) && row.length === 2 && row.every(part => typeof part === "string")) : [];
  } catch { return []; }
}

export function guestLyricsChoice(storage: Storage, song: NamedSong | null | undefined): string | null {
  const key = songKey(song);
  return key ? read(storage).find(([saved]) => saved === key)?.[1] ?? null : null;
}

export function rememberGuestLyrics(storage: Storage, song: NamedSong | null | undefined, id: string): void {
  const key = songKey(song);
  if (!key) return;
  try { storage.setItem(KEY, JSON.stringify([[key, id], ...read(storage).filter(([saved]) => saved !== key)].slice(0, LIMIT))); }
  catch { /* Storage unavailable: the choice lasts until the song changes. */ }
}
