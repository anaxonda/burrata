import { languages } from "./languages";
import type { Script } from "./lyrics-words";

/** From the lyrics translation settings of the host. */
export type TranslationLanguages = { /** Songs are translated into it. */ main: string; /** Fixed for songs in the main language; none: the last one used. */ second?: string | null; last?: string | null };

/** Settings may hold a name (an AI model takes any), and a region does not make another language. */
const plain = (language: string) => {
  const value = language.trim().toLowerCase();
  return languages.find(item => item.name.toLowerCase() === value)?.code ?? value.split(/[-_]/)[0]!;
};
export const sameLanguage = (one: string, other: string): boolean => plain(one) === plain(other);

/**
 * What a song is translated into: all of it, and words and phrases of it; the only place that decides it.
 * `song`: the language most of it is in, null when not certain. `chosen`: for this song by hand.
 * Null: the song is in the main language and no other was ever chosen, so ask.
 */
export function translationTarget(song: string | null, { main, second, last }: TranslationLanguages, chosen?: string | null): string | null {
  if (chosen) return chosen;
  if (!song || !sameLanguage(song, main)) return main;
  return [second, last].find(language => language && !sameLanguage(language, main)) || null;
}

/** What was chosen for one song: what it is translated into, and what language its words are in. Kept on this device. */
export type SongLanguageChoice = { target?: string; source?: Partial<Record<Script, string>> };
export const songLanguagesKey = "burrata.lyrics-song-languages.v1";
const LIMIT = 200;
const songKey = (song: { title: string; artist: string }) => {
  const title = song.title.trim().toLowerCase(), artist = song.artist.trim().toLowerCase();
  return title && artist ? `${title}\n${artist}` : "";
};
function stored(): [string, SongLanguageChoice][] {
  try {
    const value: unknown = JSON.parse(localStorage.getItem(songLanguagesKey) ?? "[]");
    return Array.isArray(value) ? value.filter((row): row is [string, SongLanguageChoice] => Array.isArray(row) && typeof row[0] === "string" && typeof row[1] === "object" && row[1] !== null) : [];
  } catch { return []; }
}
export const songLanguageChoice = (song: { title: string; artist: string }): SongLanguageChoice => {
  const key = songKey(song);
  return (key && stored().find(([saved]) => saved === key)?.[1]) || {};
};
export function rememberSongLanguages(song: { title: string; artist: string }, choice: SongLanguageChoice): void {
  const key = songKey(song);
  if (!key) return;
  try { localStorage.setItem(songLanguagesKey, JSON.stringify([[key, choice], ...stored().filter(([saved]) => saved !== key)].slice(0, LIMIT))); } catch { /* until the song changes */ }
}
