import type { ArtistRef } from "./artist-types";
import type { Track } from "./types";
import { normalizeArtistLookup } from "./album-navigation";
import { composerIdentity } from "./classical-works";

export type SpotifyTrackArtistRef = {
  provider: "spotify";
  id: string;
  name: string;
  artworkUrl?: string | null;
  followers?: number;
  topRelease?: string;
};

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

// Keep in sync with burrata-core credit_roles::is_performer_credit_role.
export function performerRole(role: unknown): boolean {
  if (role == null) return true;
  return typeof role === "string" && [
    "artist", "artist credit", "primary", "primary artist", "main", "main artist", "performer",
    "featured", "featured artist", "guest", "guest artist", "additional performer",
  ].includes(role.replace(/[_\s-]+/g, " ").trim().toLowerCase());
}

/** Extract an ordered, complete set for this track and the clicked credit. */
export function completeSpotifyTrackCredits(track: Track, artistName = track.artist): SpotifyTrackArtistRef[] {
  if (track.provider !== "spotify" || !isSpotifyTrackId(track.providerId)) return [];
  const provenance = track.provenance as {
    catalog?: TrackCatalogProvenance;
    spotifyNavigationCredits?: TrackCatalogProvenance;
    remotePlaylist?: boolean;
    manualFields?: { artist?: boolean; artistCredits?: boolean };
    artistCredits?: unknown;
  } | undefined;
  if (provenance?.manualFields?.artist || provenance?.manualFields?.artistCredits) return [];
  for (const catalog of [provenance?.catalog, provenance?.spotifyNavigationCredits]) {
    if (catalog?.provider !== "spotify" || catalog.providerId !== track.providerId || !catalog.artists?.length
      || catalog.artistCount !== catalog.artists.length) continue;
    const credits = catalog.artists.filter((artist): artist is SpotifyTrackArtistRef =>
      artist.provider === "spotify" && isSpotifyTrackId(artist.id) && Boolean(artist.name?.trim()),
    );
    if (credits.length === catalog.artistCount
      && credits.map(artist => artist.name.trim()).join(", ").toLowerCase() === artistName.trim().toLowerCase()) {
      return [...new Map(credits.map(artist => [artist.id, artist])).values()];
    }
  }
  // Remote playlists store BrowserArtistCredit rows, bound by the listing ID
  // rather than by a second copy of the track ID inside each credit.
  const rows = provenance?.artistCredits;
  if (provenance?.remotePlaylist !== true
    || provenance.catalog?.artists || provenance.spotifyNavigationCredits
    || track.id !== `spotify:${track.providerId}` || !Array.isArray(rows) || !rows.length || rows.length > 100) return [];
  const credits: SpotifyTrackArtistRef[] = [];
  for (const row of rows) {
    if (row?.provenance !== "remoteProviderStructuredCredits" || !performerRole(row.role) || (row.provider != null && row.provider !== "spotify")
      || typeof row.providerId !== "string" || !isSpotifyTrackId(row.providerId)
      || (row.id != null && row.id !== row.providerId)
      || typeof row.name !== "string" || !row.name.trim()) return [];
    credits.push({ provider: "spotify", id: row.providerId, name: row.name.trim() });
  }
  const displayed = credits.map(credit => credit.name).join(", ").toLowerCase();
  if (displayed !== track.artist.trim().toLowerCase() || displayed !== artistName.trim().toLowerCase()
    || new Set(credits.map(credit => credit.id)).size !== credits.length) return [];
  return credits;
}

export function isSpotifyTrackId(id: string): boolean {
  return /^[A-Za-z0-9]{22}$/.test(id);
}

/** Fetch exact track credits when the saved row has no complete set. */
export async function resolveSpotifyTrackCredits(
  track: Track,
  getTrack: (track: Track) => Promise<Track>,
): Promise<SpotifyTrackArtistRef[]> {
  const saved = completeSpotifyTrackCredits(track);
  if (saved.length || track.provider !== "spotify" || !isSpotifyTrackId(track.providerId)) return saved;
  const remote = await getTrack(track);
  if (remote.providerId !== track.providerId) return [];
  return completeSpotifyTrackCredits(remote, track.artist);
}

/** Return distinct exact-name candidates for tracks without a usable Spotify ID. */
export function exactSpotifyArtistCandidates(
  results: readonly { id?: string | null; sourceId?: string; kind?: string; title: string; artworkUrl?: string | null; data?: unknown }[] | undefined,
  artistName: string,
): SpotifyTrackArtistRef[] {
  const exact = new Map<string, SpotifyTrackArtistRef>();
  for (const row of results ?? []) {
    const id = row.id?.match(/^spotify:(?:artist:)?([a-zA-Z0-9]{22})$/)?.[1];
    if (!id || row.sourceId !== "spotify" || row.kind !== "artist"
      || normalizeArtistLookup(row.title) !== normalizeArtistLookup(artistName)) continue;
    const data = row.data as { followers?: number; topRelease?: string } | undefined;
    exact.set(id, {
      provider: "spotify", id, name: row.title, artworkUrl: row.artworkUrl,
      followers: typeof data?.followers === "number" ? data.followers : undefined,
      topRelease: typeof data?.topRelease === "string" ? data.topRelease : undefined,
    });
  }
  return [...exact.values()];
}

export function savedAlbumArtistRef(
  name: string,
  tracks: readonly Track[],
  availableSources: readonly SearchSourceState[],
): ArtistRef | null {
  const matching = tracks.filter(track => normalizeArtistLookup(track.artist) === normalizeArtistLookup(name));
  const refs = new Map<string, ArtistRef>();
  for (const track of matching) {
    const credited = track.provider === "spotify"
      ? completeSpotifyTrackCredits(track).filter(credit => normalizeArtistLookup(credit.name) === normalizeArtistLookup(name))
      : [singleCatalogCreditedArtist(track, availableSources)];
    for (const ref of credited) {
      if (ref) refs.set(`${ref.provider}:${ref.id}`, ref);
    }
  }
  return refs.size === 1 ? refs.values().next().value! : null;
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

/** Without accents on Latin and Greek letters and without Arabic and Hebrew vowel signs. Marks that make another letter ("が", "й", "ला") stay. */
export function foldCreditName(value: string): string {
  return normalizeArtistLookup(value).normalize("NFD")
    .replace(/([\p{Script=Latin}\p{Script=Greek}])\p{M}+/gu, "$1")
    .replace(/[\u064B-\u0652\u0670\u0591-\u05BD\u05BF\u05C1\u05C2\u05C4\u05C5\u05C7]/g, "")
    .normalize("NFC");
}

/**
 * Resolve one credited performer on a track to that performer's own artist
 * reference using the artist list the track itself carries (Spotify credits,
 * provenance.artistCredits or provenance.catalog.artists). Returns null when
 * the name is not uniquely identified, so callers can navigate by name
 * instead of falling back to the track's primary artist.
 */
export function trackCreditArtistRef(track: Track, name: string): ArtistRef | null {
  // Another accent only counts when no credit has the name as it is written.
  const exact = creditRefs(track, name, normalizeArtistLookup);
  const refs = exact.size ? exact : creditRefs(track, name, foldCreditName);
  return refs.size === 1 ? refs.values().next().value! : null;
}

function creditRefs(track: Track, name: string, fold: (value: string) => string): Map<string, ArtistRef> {
  const wanted = fold(name);
  if (!wanted) return new Map();
  const refs = new Map<string, ArtistRef>();
  for (const credit of completeSpotifyTrackCredits(track)) {
    if (fold(credit.name) === wanted) refs.set(`spotify:${credit.id}`, { provider: "spotify", id: credit.id });
  }
  const provenance = track.provenance as { artistCredits?: unknown; catalog?: TrackCatalogProvenance } | undefined;
  const raw = [provenance?.artistCredits, provenance?.catalog?.artists].find(value => Array.isArray(value) && value.length > 0) as unknown[] | undefined;
  for (const row of raw?.slice(0, 32) ?? []) {
    const credit = (row && typeof row === "object" ? row : {}) as { name?: unknown; artist?: unknown };
    const artist = (credit.artist && typeof credit.artist === "object" ? credit.artist : row) as { provider?: unknown; id?: unknown; name?: unknown };
    const creditName = typeof credit.name === "string" ? credit.name : typeof artist.name === "string" ? artist.name : "";
    if (typeof artist.provider !== "string" || typeof artist.id !== "string" || !artist.id || fold(creditName) !== wanted) continue;
    if (artist.provider === "spotify" && !isSpotifyTrackId(artist.id)) continue;
    if (!["musicbrainz", "discogs", "monochrome", "spotify", "youtube-music", "bandcamp"].includes(artist.provider)) continue;
    refs.set(`${artist.provider}:${artist.id}`, { provider: artist.provider as ArtistRef["provider"], id: artist.id });
  }
  return refs;
}

/** A name-only copy of a track for opening a performer without a known ref. */
export function performerNameTrack(track: Track, name: string): Track {
  // A single performer is not the original radio song. Never resolve it for playback.
  const provider = track.provider === "radio_song" ? "unknown" : track.provider;
  return { ...track, provider, artist: name, providerId: "", provenance: undefined };
}
