import type { RadioStation } from "../RadioView.svelte";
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


export type GuestRadioFavorite = { id: string; name?: string };

/** Radio Browser's canonical public ID. A saved row cannot substitute a stream address. */
export const isPublicRadioStation = (id: string) =>
  /^rb:[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}$/.test(id);

export const isSharedRadioStation = (id: string) => /^shared:[a-zA-Z0-9:_-]{1,113}$/.test(id);

export function allowedGuestRadioStation(id: string, canSearch: boolean, sharedIds: ReadonlySet<string>): boolean {
  return isPublicRadioStation(id) ? canSearch : isSharedRadioStation(id) && sharedIds.has(id);
}

/** Shared station names always come from the current grant. Public names are display text only. */
export function guestRadioFavorite(id: string, name?: unknown): GuestRadioFavorite | null {
  if (isSharedRadioStation(id)) return { id };
  if (!isPublicRadioStation(id)) return null;
  const label = typeof name === "string" ? name.trim().slice(0, 200) : "";
  return label && !/[/\\\p{Cc}]/u.test(label) ? { id, name: label } : { id };
}

export function visibleGuestRadioFavorites(
  favorites: readonly GuestRadioFavorite[],
  known: readonly RadioStation[],
  canSearch: boolean,
  sharedIds: ReadonlySet<string>,
): RadioStation[] {
  const byId = new Map(known.map(station => [station.id, station]));
  return favorites.flatMap(({ id, name }) => {
    if (!allowedGuestRadioStation(id, canSearch, sharedIds)) return [];
    const fresh = byId.get(id);
    if (fresh) return [fresh];
    return isPublicRadioStation(id) ? [{ id, name: name || "Internet radio station", streamUrl: "", sourceUrl: "" }] : [];
  });
}
