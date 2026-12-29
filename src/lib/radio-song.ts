import { withDeadline } from "./deadline";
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
/** How long one lookup may hold its slot, and how long a chosen song waits in all; it then goes on unmatched. */
export const RADIO_SONG_LOOKUP_TIMEOUT_MS = 30_000;
/** Matches kept at most; the least recently used one goes first. */
export const RADIO_SONG_CACHE_LIMIT = 500;

/**
 * Swaps unresolved radio songs for their catalog recordings, keeping the order. The chosen song
 * (`first`) is asked for before the rest, repeats of one song share one request, and matches are
 * cached (the latest `RADIO_SONG_CACHE_LIMIT`). A song with no match stays as it is. Without `rest` only the
 * chosen song is asked for, ahead of every lookup still waiting; the others are swapped when their match is
 * already known. `signal` takes a chosen song nobody else asked for back out of the queue.
 */
export function createRadioSongResolver(resolve: (track: Track) => Promise<{ status: string; track?: Track } | null>) {
  const resolved = new Map<string, Track>();
  /** `go` is there while the lookup waits for a slot: true starts it, false drops it. */
  type Lookup = { users: number; go?: (start: boolean) => void; match: Promise<Track | null> };
  const pending = new Map<string, Lookup>();
  const waiting: Lookup[] = [];
  let active = 0;
  function remember(key: string, match: Track) {
    resolved.delete(key);
    resolved.set(key, match);
    if (resolved.size > RADIO_SONG_CACHE_LIMIT) resolved.delete(resolved.keys().next().value!);
  }
  function known(key: string): Track | undefined {
    const match = resolved.get(key);
    if (match) remember(key, match);
    return match;
  }
  // Edits and recognition can change the recording evidence without changing the row ID.
  function recordingKey(track: Track) {
    return JSON.stringify([track.id, track.provider, track.providerId, track.artist, track.title, track.version,
      track.album, track.durationSeconds, track.isrc, track.provenance]);
  }
  async function lookup(track: Track, key: string, own: Lookup): Promise<Track | null> {
    if (active < RADIO_SONG_RESOLVE_LIMIT) active++;
    else {
      const start = await new Promise<boolean>(go => { own.go = go; waiting.push(own); });
      own.go = undefined;
      if (!start) return null;
    }
    try {
      const result = await withDeadline(resolve(track), RADIO_SONG_LOOKUP_TIMEOUT_MS, "").catch(() => null);
      if (result?.status !== "resolved" || !result.track) return null;
      remember(key, result.track);
      return result.track;
    } finally {
      const next = waiting.shift();
      if (next) next.go!(true);
      else active--;
    }
  }
  /** Takes a lookup that has not started out of the queue. */
  function unqueue(request: Lookup): boolean {
    const at = waiting.indexOf(request);
    if (at >= 0) waiting.splice(at, 1);
    return at >= 0;
  }
  function one(track: Track, chosen = false, signal?: AbortSignal): Promise<Track> {
    if (track.provider !== "radio_song" || (track.provenance as { catalog?: { verified?: boolean } } | null)?.catalog?.verified === true) return Promise.resolve(track);
    const key = recordingKey(track);
    const cached = known(key);
    if (cached) return Promise.resolve(cached);
    let request = pending.get(key);
    if (!request) {
      const own = request = { users: 0 } as Lookup;
      pending.set(key, own);
      own.match = lookup(track, key, own).finally(() => { if (pending.get(key) === own) pending.delete(key); });
    }
    const asked = request;
    asked.users++;
    if (!chosen) return asked.match.then(match => match ?? track);
    if (unqueue(asked)) waiting.unshift(asked);
    signal?.addEventListener("abort", () => {
      if (--asked.users || !unqueue(asked)) return;
      pending.delete(key);
      asked.go!(false);
    }, { once: true });
    return withDeadline(asked.match, RADIO_SONG_LOOKUP_TIMEOUT_MS, "").catch(() => null).then(match => match ?? track);
  }
  return async (tracks: Track[], first = 0, rest = true, signal?: AbortSignal): Promise<Track[]> => {
    if (!tracks.some(track => track.provider === "radio_song")) return tracks;
    const chosen = tracks[first] ? one(tracks[first], !rest, signal) : null;
    if (!rest) {
      const match = await chosen;
      return tracks.map((track, index) => {
        if (index === first && match) return match;
        return track.provider === "radio_song" ? known(recordingKey(track)) ?? track : track;
      });
    }
    return Promise.all(tracks.map((track, index) => index === first && chosen ? chosen : one(track)));
  };
}
