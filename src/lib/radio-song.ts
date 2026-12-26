import type { Track } from "./types";

type RadioPlayback = { failed?: boolean };

/** True when the last attempt to play this saved radio song found no source. */
export function radioSongPlayFailed(track: Pick<Track, "provenance">): boolean {
  return (track.provenance as { radioPlayback?: RadioPlayback } | null)?.radioPlayback?.failed === true;
}

/** A radio song is marked "Needs a source" only when it genuinely cannot play: not matched to a confirmed
 *  catalog recording and the last play attempt failed. Unconfirmed-but-playable songs show nothing. */
export function radioSongNeedsSource(track: Pick<Track, "provider" | "provenance">): boolean {
  if (track.provider !== "radio_song") return false;
  if ((track.provenance as { catalog?: { verified?: boolean } } | null)?.catalog?.verified === true) return false;
  return radioSongPlayFailed(track);
}

/** Catalog lookups in flight at once; the providers behind them are rate limited anyway. */
export const RADIO_SONG_RESOLVE_LIMIT = 4;
/** Matches kept at most; the least recently used one goes first. */
export const RADIO_SONG_CACHE_LIMIT = 500;

/**
 * Swaps unresolved radio songs for their catalog recordings, keeping the order. The chosen song
 * (`first`) is asked for before the rest, repeats of one song share one request, and matches are
 * cached (the latest `RADIO_SONG_CACHE_LIMIT`). A song with no match stays as it is. Without `rest` only the
 * chosen song is asked for; the others are swapped when their match is already known.
 */
export function createRadioSongResolver(resolve: (track: Track) => Promise<{ status: string; track?: Track } | null>) {
  const resolved = new Map<string, Track>();
  const pending = new Map<string, Promise<Track | null>>();
  const waiting: (() => void)[] = [];
  let active = 0;
  function remember(id: string, match: Track) {
    resolved.delete(id);
    resolved.set(id, match);
    if (resolved.size > RADIO_SONG_CACHE_LIMIT) resolved.delete(resolved.keys().next().value!);
  }
  function known(id: string): Track | undefined {
    const match = resolved.get(id);
    if (match) remember(id, match);
    return match;
  }
  async function lookup(track: Track): Promise<Track | null> {
    if (active < RADIO_SONG_RESOLVE_LIMIT) active++;
    else await new Promise<void>(next => waiting.push(next));
    try {
      const result = await resolve(track).catch(() => null);
      if (result?.status !== "resolved" || !result.track) return null;
      remember(track.id, result.track);
      return result.track;
    } finally {
      const next = waiting.shift();
      if (next) next();
      else active--;
    }
  }
  function one(track: Track): Promise<Track> {
    if (track.provider !== "radio_song" || (track.provenance as { catalog?: { verified?: boolean } } | null)?.catalog?.verified === true) return Promise.resolve(track);
    const cached = known(track.id);
    if (cached) return Promise.resolve(cached);
    let request = pending.get(track.id);
    if (!request) {
      request = lookup(track).finally(() => pending.delete(track.id));
      pending.set(track.id, request);
    }
    return request.then(match => match ?? track);
  }
  return async (tracks: Track[], first = 0, rest = true): Promise<Track[]> => {
    if (!tracks.some(track => track.provider === "radio_song")) return tracks;
    const chosen = tracks[first] ? one(tracks[first]) : null;
    if (!rest) {
      const match = await chosen;
      return tracks.map((track, index) => index === first && match ? match : known(track.id) ?? track);
    }
    return Promise.all(tracks.map((track, index) => index === first && chosen ? chosen : one(track)));
  };
}
