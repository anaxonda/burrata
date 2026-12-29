/**
 * The browser remembers a public candidate ID or private pasted text. Only IDs may leave it.
 */
import { pastedLyrics } from "./pasted-lyrics";
const PASTE = "paste:";
const KEY = "burrata.guest.lyrics";
const LIMIT = 200;

export interface NamedSong { trackName?: string | null; artistName?: string | null; durationSeconds?: number | null; radio?: boolean }

function songKey(song: NamedSong | null | undefined): string {
  const title = song?.trackName?.trim().toLowerCase(), artist = song?.artistName?.trim().toLowerCase();
  return title && artist ? `${title}\n${artist}\n${song?.radio ? 0 : Math.round(song?.durationSeconds ?? 0)}` : "";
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
  const choice = key && read(storage).find(([saved]) => saved === key)?.[1];
  return choice && !choice.startsWith(PASTE) ? choice : null;
}

export function guestPaste(storage: Storage, song: NamedSong | undefined) {
  const choice = read(storage).find(([saved]) => saved === songKey(song))?.[1];
  return choice?.startsWith(PASTE) ? pastedLyrics(choice.slice(PASTE.length)) : null;
}

export function setGuestPaste(storage: Storage, song: NamedSong | undefined, text?: string) {
  const key = songKey(song);
  if (!key || (text !== undefined && !pastedLyrics(text))) throw new Error("Invalid lyrics");
  saveChoice(storage, key, text === undefined ? undefined : PASTE + text);
}

function saveChoice(storage: Storage, key: string, choice?: string) {
  const rows = read(storage).filter(([saved]) => saved !== key);
  if (choice !== undefined) rows.unshift([key, choice]);
  storage.setItem(KEY, JSON.stringify(rows.slice(0, LIMIT)));
}

export function rememberGuestLyrics(storage: Storage, song: NamedSong | null | undefined, id: string): void {
  const key = songKey(song);
  if (!key) return;
  try { saveChoice(storage, key, id); }
  catch { /* Storage unavailable: the choice lasts until the song changes. */ }
}
