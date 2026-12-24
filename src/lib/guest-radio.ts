import { normalizeArtistLookup } from "./album-navigation";
import type { Candidate, Track } from "./types";

interface Song { title: string; artist: string; durationSeconds?: number | null }

/** "Song (feat. Guest)" is "Song", whichever source names the guest in the title. */
const plainTitle = (title: string) => normalizeArtistLookup(title.replace(/\s*[([](?:feat|ft)\.?\s[^)\]]*[)\]]/gi, ""));
/** One source credits "Daft Punk", another "Daft Punk, Pharrell Williams, Nile Rodgers". */
export const leadArtistName = (artist: string) => artist.split(",")[0].trim();
const leadArtist = (artist: string) => normalizeArtistLookup(leadArtistName(artist));

/** The online search result that is the same recording as `song`: same title, lead artist and length. */
export function sameRecording<T extends Song>(song: Song, found: readonly (T | null | undefined)[]): T | undefined {
  const title = plainTitle(song.title), artist = leadArtist(song.artist);
  if (!title || !artist) return undefined;
  return found.find((row): row is T => !!row && plainTitle(row.title) === title && leadArtist(row.artist) === artist
    && (!song.durationSeconds || !row.durationSeconds || Math.abs(row.durationSeconds - song.durationSeconds) <= 5));
}

/** The exact video behind a YouTube or YouTube Music track, as the start of a song radio. */
export function youtubeSeed(track: Track | null | undefined): Candidate | undefined {
  const id = track?.provider === "youtube" ? track.providerId ?? "" : "";
  if (!track || !/^[\w-]{11}$/.test(id)) return undefined;
  return {
    id: `youtube:${id}`, provider: "youtube", url: `https://www.youtube.com/watch?v=${id}`, title: track.title, uploader: track.artist,
    durationSeconds: track.durationSeconds ?? null, artworkUrl: track.artworkUrl ?? null, formats: [], permission: "", confidence: "high", score: 1,
    reasons: [], official: false,
  };
}
