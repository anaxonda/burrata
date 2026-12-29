/**
 * The browser remembers a public candidate ID or private pasted text. Only IDs may leave it.
 */
import { pastedLyrics } from "./pasted-lyrics";
// Older tabs send any value in KEY to the host as a candidate ID.
// Store each paste separately so candidate history eviction cannot remove it.
const PRIVATE_PREFIX = "burrata.guest.pastedLyrics.";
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
  return choice && !choice.startsWith("paste:") ? choice : null;
}

export function guestPaste(storage: Storage, song: NamedSong | undefined) {
  const key = songKey(song);
  if (!key) return null;
  try {
    const text = storage.getItem(PRIVATE_PREFIX + key);
    return text ? pastedLyrics(text) : null;
  } catch { return null; }
}

// Serialize the read and write across tabs wherever Web Locks are available.
export function writeGuestLyrics(write: () => void) {
  return navigator.locks ? navigator.locks.request(PRIVATE_PREFIX, write) : write();
}

function checkPaste(storage: Storage, key: string, expected?: string) {
  if (storage.getItem(PRIVATE_PREFIX + key) !== (expected ?? null))
    throw new Error("Lyrics changed. Reload the song and try again.");
}

export function setGuestPaste(storage: Storage, song: NamedSong | undefined, text?: string, expected?: string) {
  const key = songKey(song);
  if (!key || (text !== undefined && !pastedLyrics(text))) throw new Error("Invalid lyrics");
  checkPaste(storage, key, expected);
  if (text !== undefined) storage.setItem(PRIVATE_PREFIX + key, text);
  // Also clear choices left by older clients when returning to automatic lookup.
  const rows = read(storage);
  if (rows.some(([saved]) => saved === key))
    storage.setItem(KEY, JSON.stringify(rows.filter(([saved]) => saved !== key)));
  if (text === undefined && expected !== undefined) {
    checkPaste(storage, key, expected);
    storage.removeItem(PRIVATE_PREFIX + key);
  }
}

export function rememberGuestLyrics(storage: Storage, song: NamedSong | null | undefined, id: string, expected?: string): void {
  const key = songKey(song);
  if (!key || id.startsWith("paste:")) return;
  checkPaste(storage, key, expected);
  try {
    const rows = read(storage).filter(([saved]) => saved !== key);
    storage.setItem(KEY, JSON.stringify([[key, id], ...rows].slice(0, LIMIT)));
    if (expected !== undefined) {
      checkPaste(storage, key, expected);
      storage.removeItem(PRIVATE_PREFIX + key);
    }
  } catch (error) {
    if (expected !== undefined) throw error;
    // Storage unavailable: the choice lasts until the song changes.
  }
}
