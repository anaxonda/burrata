// "From: <playlist> · <service>" under the playing song.
//
// Library playlists come from the playing entry's own `queueSource`, which is saved with the
// queue. Provider playlists that are only browsed have no saved name per song, so those are
// remembered here for as long as the app runs.
import type { Track } from "./types";

export type PlaylistOriginTarget =
  | { kind: "library"; id: string }
  | { kind: "remote"; provider: "spotify" | "youtube"; url: string }
  | { kind: "video"; track: Track };
export interface PlaylistOrigin { name: string; service: string | null; target: PlaylistOriginTarget }
export interface RemoteOrigin { provider: "spotify" | "youtube"; url: string; name: string }
export type RemoteOrigins = ReadonlyMap<string, RemoteOrigin>;

const SERVICES: Record<string, string> = {
  youtube: "YouTube", spotify: "Spotify", deezer: "Deezer", tidal: "Tidal", soundcloud: "SoundCloud",
  bandcamp: "Bandcamp", applemusic: "Apple Music", lastfm: "Last.fm", shazam: "Shazam",
  beatport: "Beatport", traxsource: "Traxsource",
};
export function serviceLabel(provider: string | null | undefined): string | null {
  return SERVICES[(provider ?? "").toLowerCase().replace(/[^a-z]/g, "")] ?? null;
}

/** One row of a provider playlist, not just the song: the same song from elsewhere has no entry id. */
function remoteEntryKey(track: Track): string | null {
  const provenance = track.provenance && typeof track.provenance === "object" ? track.provenance as Record<string, unknown> : {};
  const entry = provenance.remoteEntryId;
  return typeof entry === "string" && entry ? JSON.stringify([track.provider, entry, track.id]) : null;
}

/** Records the playlist these rows were played or queued from; null forgets them. */
export function rememberRemoteOrigins(known: RemoteOrigins, tracks: readonly Track[], origin: RemoteOrigin | null): RemoteOrigins {
  let next: Map<string, RemoteOrigin> | null = null;
  for (const track of tracks) {
    const key = remoteEntryKey(track);
    if (!key || (!origin && !(next ?? known).has(key))) continue;
    next ??= new Map(known);
    if (origin) next.set(key, origin);
    else next.delete(key);
  }
  return next ?? known;
}

/**
 * `playlists` holds only what this device may see, so a guest playing from a playlist that is
 * not shared with them gets no line at all.
 */
export function playlistOrigin({ playlistId, track, playlists, remote }: {
  playlistId: string | null;
  track: Track;
  playlists: readonly { id: string; name: string; provider?: string | null }[];
  remote: RemoteOrigins;
}): PlaylistOrigin | null {
  if (playlistId) {
    const playlist = playlists.find(item => item.id === playlistId);
    return playlist?.name.trim() ? { name: playlist.name.trim(), service: serviceLabel(playlist.provider), target: { kind: "library", id: playlist.id } } : null;
  }
  const key = remoteEntryKey(track);
  const origin = key ? remote.get(key) : undefined;
  return origin ? { name: origin.name, service: serviceLabel(origin.provider), target: { kind: "remote", provider: origin.provider, url: origin.url } } : null;
}
