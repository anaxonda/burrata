import { normalizeArtistLookup } from "./album-navigation";

interface Song { title: string; artist: string; durationSeconds?: number | null }

/** "Song (feat. Guest)" is "Song", whichever source names the guest in the title. */
const plainTitle = (title: string) => normalizeArtistLookup(title.replace(/\s*[([](?:feat|ft)\.?\s[^)\]]*[)\]]/gi, ""));
/** One source credits "Daft Punk", another "Daft Punk, Pharrell Williams, Nile Rodgers". */
const leadArtist = (artist: string) => normalizeArtistLookup(artist.split(",")[0]);

/** The online search result that is the same recording as `song`: same title, lead artist and length. */
export function sameRecording<T extends Song>(song: Song, found: readonly (T | null | undefined)[]): T | undefined {
  const title = plainTitle(song.title), artist = leadArtist(song.artist);
  if (!title || !artist) return undefined;
  return found.find((row): row is T => !!row && plainTitle(row.title) === title && leadArtist(row.artist) === artist
    && (!song.durationSeconds || !row.durationSeconds || Math.abs(row.durationSeconds - song.durationSeconds) <= 5));
}
