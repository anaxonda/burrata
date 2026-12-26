import { artistIsOnlyChannel, recordedChannel } from "./channel-artist";
import type { Track } from "./types";

export type EnrichmentMatch = {
  strength?: "strong" | "medium";
  source?: string;
  artist?: string;
  title?: string;
  album?: string | null;
  composer?: string | null;
  year?: string | null;
};
export type EnrichmentItem = {
  trackId: string;
  updatedAt?: string;
  state: "suggested" | "applied" | "dismissed" | "undone" | "nomatch";
  match?: EnrichmentMatch | null;
  changes?: { field: string; value: unknown }[] | null;
  track?: { id: string; title: string; artist: string; album?: string | null; artworkUrl?: string | null } | null;
};
const SOURCE_NAMES: Record<string, string> = { musicbrainz: "MusicBrainz", "youtube-music": "YouTube Music", spotify: "Spotify" };
export function enrichmentSourceName(source?: string): string {
  return (source && SOURCE_NAMES[source]) || source || "a catalog";
}
const FIELD_NAMES: Record<string, string> = { artist: "artist", album: "album", composer: "composer", releaseDate: "year", artworkUrl: "artwork" };
export function enrichmentFieldList(changes: EnrichmentItem["changes"]): string {
  const names = (changes ?? []).map(change => FIELD_NAMES[change.field] ?? change.field);
  return names.length ? names.join(", ") : "metadata";
}
/** "Daniil Trifonov · Album" style summary of a suggested match. */
export function enrichmentLooksLike(match?: EnrichmentMatch | null): string {
  if (!match) return "";
  return [match.artist, match.album].filter(Boolean).join(" · ");
}

/** The answer of `resolve_youtube_display_artist`, which reads the public catalogs and saves nothing in a library. */
export type DisplayLookup = { resolved: boolean; artist?: string; title?: string; album?: string | null; basis?: string };
export function catalogLookupArguments(track: Track): { videoId: string; title: string; channel?: string; durationSeconds?: number } {
  const artist = track.artist.trim(), title = track.title.trim();
  // The lookup reads "Artist - Title", so a known artist goes in front unless the caption already names it.
  const known = artist && !artistIsOnlyChannel(track) && !title.toLowerCase().includes(artist.toLowerCase());
  const channel = recordedChannel(track) || artist;
  return {
    videoId: track.providerId, title: (known ? `${artist} - ${title}` : title).slice(0, 500),
    ...(channel ? { channel: channel.slice(0, 300) } : {}),
    ...(track.durationSeconds ? { durationSeconds: track.durationSeconds } : {}),
  };
}
