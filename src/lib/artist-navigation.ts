import type { ArtistRef } from "./artist-types";
import type { Track } from "./types";
import { normalizeArtistLookup } from "./album-navigation";
import { composerIdentity } from "./classical-works";

export type SpotifyTrackArtistRef = { provider: "spotify"; id: string; name: string };

export type SearchSourceState = {
  id: string;
  enabled?: boolean;
  name?: string;
  detail?: string;
};

type TrackCatalogProvenance = {
  provider?: string;
  providerId?: string;
  artists?: Array<{ provider: string; id: string; name?: string }>;
  artistCount?: number;
};

/** Whether a credited artist ref can open in Burrata's artist view. */
export function canBrowseArtistCredit(
  provider: string | null | undefined,
  availableSources: readonly SearchSourceState[],
): boolean {
  return (provider === "musicbrainz" || provider === "discogs" || provider === "youtube-music" || provider === "bandcamp")
    && availableSources.find(source => source.id === provider)?.enabled !== false;
}

/** Non-Spotify single credited artist matching `track.artist` in provenance.catalog.artists. */
export function singleCatalogCreditedArtist(
  track: Track,
  availableSources: readonly SearchSourceState[],
): ArtistRef | null {
  if (track.provider === "spotify") return null;
  const provenance = track.provenance as { catalog?: TrackCatalogProvenance } | undefined;
  const credited = provenance?.catalog?.artists?.filter(artist =>
    artist.id && canBrowseArtistCredit(artist.provider, availableSources) && artist.name?.trim().toLowerCase() === track.artist.trim().toLowerCase(),
  );
  if (credited?.length !== 1) return null;
  const credit = credited[0]!;
  return { provider: credit.provider as ArtistRef["provider"], id: credit.id };
}

/** Extract unique Spotify credits only when `provenance.catalog` carries the full matching track credit set. */
export function completeSpotifyTrackCredits(track: Track): SpotifyTrackArtistRef[] {
  const provenance = track.provenance as { catalog?: TrackCatalogProvenance } | undefined;
  const catalog = provenance?.catalog;
  const spotifyCredits = catalog?.artists?.filter((artist): artist is SpotifyTrackArtistRef =>
    artist.provider === "spotify" && /^[A-Za-z0-9]{22}$/.test(artist.id) && Boolean(artist.name?.trim()),
  ) ?? [];
  const complete = track.provider === "spotify"
    && catalog !== undefined
    && catalog.provider === "spotify"
    && catalog.providerId === track.providerId
    && catalog.artistCount === catalog.artists?.length
    && spotifyCredits.length === catalog.artistCount
    && spotifyCredits.map(artist => artist.name.trim()).join(", ").toLocaleLowerCase() === track.artist.trim().toLocaleLowerCase();
  if (!complete) return [];
  return [...new Map(spotifyCredits.map(artist => [artist.id, artist])).values()];
}

/** Return the single exact Spotify artist search row when normalized name matches uniquely. */
export function findExactSpotifyArtistSearchRow<
  T extends { id?: string | null; sourceId?: string; kind?: string; title: string },
>(results: readonly T[] | undefined, artistName: string): T | null {
  const exact = new Map(
    (results ?? [])
      .filter(row => row.sourceId === "spotify" && row.kind === "artist"
        && /^spotify:(?:artist:)?[a-zA-Z0-9]{22}$/.test(row.id ?? "")
        && normalizeArtistLookup(row.title) === normalizeArtistLookup(artistName))
      .map(row => [(row.id ?? "").replace(/^spotify:(?:artist:)?/, ""), row]),
  );
  return exact.size === 1 ? exact.values().next().value! : null;
}

/** Match composer name spellings when opening a composer's MusicBrainz or Spotify artist view. */
export function composerArtistNameMatches(
  composer: string,
  candidate: string | null | undefined,
  identityKey: string | undefined,
): boolean {
  if (!candidate) return false;
  return normalizeArtistLookup(candidate) === normalizeArtistLookup(composer)
    || (identityKey !== undefined && composerIdentity(candidate)?.key === identityKey);
}
