import type { Track } from "./types";
import { call, capabilities, playable } from "./api";
import type { PartyTrack } from "./party";
import { transport } from "./transport";
import { webDevice } from "./web-device.svelte";
import { subsonicArtworkDataUrl, subsonicTrackArtworkKey } from "./subsonic";
import type { ArtworkLookup } from "./visible-artwork";

const mbid = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

export function musicBrainzCover(sourceUrl: unknown): string | null {
  if (typeof sourceUrl !== "string") return null;
  try {
    const url = new URL(sourceUrl);
    const [, kind, id, ...rest] = url.pathname.split("/");
    if (url.protocol !== "https:" || url.hostname !== "musicbrainz.org" || url.username || url.password || url.port || url.search || url.hash || rest.length || !["release", "release-group"].includes(kind) || !mbid.test(id)) return null;
    return `https://coverartarchive.org/${kind}/${id}/front-250`;
  } catch { return null; }
}

export function trackArtworkSources(track: Track): (string | null | undefined)[] {
  // A guest has one cover route, by track id; it checks the track is shared.
  if (webDevice.active?.guest && transport().capabilities().web) return [track.artworkUrl, transport().assetUrl(`track-artwork:${track.id}`)];
  const provenance = track.provenance as Record<string, unknown> | null | undefined;
  const group = (track.provider === "musicbrainz" || provenance?.catalogProvider === "musicbrainz")
    && typeof provenance?.releaseGroupId === "string" && mbid.test(provenance.releaseGroupId)
    ? `https://coverartarchive.org/release-group/${provenance.releaseGroupId}/front-250` : null;
  // A browser has no file access: a local track's embedded cover comes from the daemon by track id.
  const embedded = !track.artworkUrl && track.assetId && transport().capabilities().web ? transport().assetUrl(`track-artwork:${track.id}`) : null;
  return [track.artworkUrl, group, musicBrainzCover(provenance?.requestedReleaseSourceUrl), ...(embedded ? [embedded] : [])];
}

/** A party song's cover: its own address, else the server's copy by track id (it checks the song is shared). A song without a
 *  source is one the host has not shared: nothing is asked for it. */
export function partyArtworkSources(track: PartyTrack | Track): string[] {
  const own = track.artworkUrl ? [playable(track.artworkUrl)] : [];
  return capabilities().web && track.provider ? [...own, transport().assetUrl(`track-artwork:${track.id}`)] : own;
}

/** How a track row loads artwork it does not carry as a URL (server libraries, Last.fm top tracks). */
export function trackArtworkLookup(track: Track): ArtworkLookup | undefined {
  if (webDevice.active?.guest && transport().capabilities().web) return undefined;
  if (track.provider === "subsonic" || track.provider === "jellyfin") {
    return {
      key: subsonicTrackArtworkKey(track),
      load: () => call<string | null>(`get_${track.provider}_track_artwork`, { trackId: track.id }),
      validate: subsonicArtworkDataUrl,
    };
  }

  const provenance = track.provenance as { source?: string } | undefined;
  if (track.provider !== "lastfm" || provenance?.source !== "Last.fm top tracks") return undefined;
  return {
    key: `lastfm-track:${track.id}:${track.artist}:${track.title}`,
    load: () => call<string | null>("get_lastfm_top_track_artwork", { track }),
  };
}

/** The queue's covers: a song without its own gets the one the player would find by artist and title. */
export function queueArtworkLookup(track: Track): ArtworkLookup | undefined {
  const own = trackArtworkLookup(track);
  const artist = track.artist?.trim(), title = track.title?.trim();
  if (own || !artist || !title) return own;
  return {
    key: `recording:${artist}\n${title}`,
    load: () => call<string | null>("lookup_recording_artwork", { artist, title }),
  };
}
