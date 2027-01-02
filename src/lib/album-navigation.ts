import { chapterOrigin } from "./chapter-origin";
import type { Track } from "./types";
import type { ArtistRef, ArtistReleaseRef } from "./artist-types";
import { serverLibraryEntityId } from "./subsonic";

export const ALBUM_LOOKUP_PENDING = Symbol("album lookup pending");

export type TrackAlbumTarget =
  | { kind: "server" }
  | { kind: "spotify"; albumId: string }
  | { kind: "catalog"; release: ArtistReleaseRef; artist?: ArtistRef }
  | { kind: "search"; album: string; artist: string };

export function normalizeArtistLookup(value: string): string {
  return value.normalize("NFKC").trim().replace(/\s+/g, " ").toLocaleLowerCase();
}

export function albumHint(value: unknown): string {
  if (typeof value !== "string") return "";
  const hint = value.normalize("NFKC").trim().replace(/\s+/g, " ");
  return /^(?:unknown|untitled|n\/?a|none|not available)$/i.test(hint) ? "" : hint;
}

function record(value: unknown): Record<string, unknown> {
  return value && typeof value === "object" && !Array.isArray(value) ? value as Record<string, unknown> : {};
}

/** An exact authenticated search row may restore an older snapshot's album locator.
 * This returns navigation context only; it does not replace track tags or audio identity. */
export function freshSpotifyAlbumContext(original: Track, current: Track): {albumId:string;albumUri:string} | null {
  const id = original.providerId;
  if (original.provider !== "spotify" || current.provider !== "spotify" || !/^[A-Za-z0-9]{22}$/.test(id)
    || original.id !== `spotify:${id}` || current.id !== original.id || current.providerId !== id
    || original.sourceUrl !== `https://open.spotify.com/track/${id}` || current.sourceUrl !== original.sourceUrl
    || original.title !== current.title || original.artist !== current.artist || original.album !== current.album) return null;
  const manual = record(record(original.provenance).manualFields);
  if (["artist","title","album","durationSeconds"].some(key=>manual[key]===true)) return null;
  if (original.durationSeconds != null && (current.durationSeconds == null
    || !Number.isFinite(original.durationSeconds) || !Number.isFinite(current.durationSeconds)
    || original.durationSeconds<=0 || current.durationSeconds<=0
    || Math.abs(original.durationSeconds-current.durationSeconds)>1)) return null;
  const p=record(current.provenance), context=record(p.recordingContext);
  const catalog=record(p.catalog);
  if (catalog.provider!=="spotify" || catalog.verified!==true || catalog.providerId!==id) return null;
  if (typeof context.albumId!=="string" || !/^[A-Za-z0-9]{22}$/.test(context.albumId)
    || context.albumUri!==`spotify:album:${context.albumId}`
    || (p.albumId!==undefined && p.albumId!==context.albumId)) return null;
  return {albumId:context.albumId,albumUri:context.albumUri};
}

/** An album search hint uses provider credit boundaries, never punctuation guesses. */
export function albumLookupArtist(track: Track): string {
  const explicit = track.albumArtist?.trim();
  if (explicit && !/^(?:unknown|untitled|n\/?a|none|not available)$/i.test(explicit)) return explicit;
  const provenance = record(track.provenance);
  const credits = provenance.artistCredits;
  if (Array.isArray(credits) && credits.length && credits.every(value => {
    const credit = record(value);
    return typeof credit.name === "string" && credit.name.trim() && (credit.role == null || typeof credit.role === "string");
  })) {
    const credit = credits.map(record).find(value => value.role == null || !String(value.role).trim()
      || /^(?:artist(?: credit)?|main(?: artist)?|primary(?: artist)?|performer|featured(?: artist)?|vocals?)$/i.test(String(value.role).trim()));
    if (credit) return String(credit.name).trim();
  }
  const catalog = record(provenance.catalog), providerCredits = catalog.artists;
  if (track.provider === "spotify" && catalog.provider === "spotify" && catalog.verified === true
    && Array.isArray(providerCredits) && providerCredits.length > 0 && providerCredits.every(value => {
      const credit = record(value);
      return credit.provider === "spotify" && typeof credit.id === "string" && /^[A-Za-z0-9]{22}$/.test(credit.id)
        && typeof credit.name === "string" && credit.name.trim();
    })) return String(record(providerCredits[0]).name).trim();
  return track.artist.trim();
}

export function exactYouTubeMusicTrack(track: Track): boolean {
  return track.provider === "youtube" && record(track.provenance).catalogProvider === "youtube-music"
    && /^[\w-]{11}$/.test(track.providerId) && track.id === `youtube:${track.providerId}`
    && track.sourceUrl === `https://www.youtube.com/watch?v=${track.providerId}`;
}

function youtubeMusicCredits(value: unknown) {
  if (!Array.isArray(value)) return [];
  return value.flatMap(item => {
    const credit = record(item), artist = record(credit.artist);
    if (artist.provider !== "youtube-music" || typeof artist.id !== "string" || !/^UC[\w-]{22}$/.test(artist.id)
      || typeof credit.name !== "string" || !credit.name.trim()) return [];
    return [{
      name: credit.name, artist: { provider: "youtube-music" as const, id: artist.id },
      role: typeof credit.role === "string" ? credit.role : "Artist",
      sourceUrl: `https://music.youtube.com/channel/${artist.id}`,
    }];
  });
}

export function youtubeMusicArtist(track: Track): ArtistRef | null {
  if (!exactYouTubeMusicTrack(track)) return null;
  const credits = youtubeMusicCredits(record(track.provenance).artistCredits);
  const matching = credits.filter(credit => credit.name === track.artist);
  return (credits.length === 1 ? credits[0]?.artist : matching.length === 1 ? matching[0]?.artist : null) ?? null;
}

/** The first credited artist when a YouTube Music track names several. */
export function youtubeMusicLeadArtist(track: Track): { name: string; artist: ArtistRef } | null {
  const lead = exactYouTubeMusicTrack(track) ? youtubeMusicCredits(record(track.provenance).artistCredits)[0] : undefined;
  return lead ? { name: lead.name, artist: lead.artist } : null;
}

/** The album a YouTube Music search row names itself, with the performers the row credits. */
function youtubeMusicRowAlbum(track: Track): { release: ArtistReleaseRef; artist: ArtistRef } | null {
  const provenance = record(track.provenance), id = provenance.albumBrowseId, title = track.album?.trim();
  // A downloaded song opens its album in the library first.
  if (track.assetId || track.localAvailability && track.localAvailability !== "none") return null;
  if (track.provider !== "youtube" || track.id !== `youtube:${track.providerId}` || !title
    || record(provenance.manualFields).album === true
    || typeof id !== "string" || !/^MPREb_[\w-]{1,96}$/.test(id)) return null;
  const credits = youtubeMusicCredits((Array.isArray(provenance.artistCredits) ? provenance.artistCredits : [])
    .map(record).filter(credit => credit.provenance === "youtubeMusicStructuredCredits")
    .map(credit => ({ name: credit.name, artist: { provider: "youtube-music", id: credit.providerId } })));
  const artist = credits[0]?.artist;
  return artist ? { artist, release: {
    release: { provider: "youtube-music", id }, sourceUrl: `https://music.youtube.com/browse/${id}`,
    title, tracks: [], credits, releaseDate: track.releaseDate, artworkUrls: track.artworkUrl ? [track.artworkUrl] : [],
  } } : null;
}

/** Preserve exact catalog release identities instead of starting a new search. */
export function directCatalogAlbumTarget(track: Track): { release: ArtistReleaseRef; artist: ArtistRef } | null {
  const provenance = record(track.provenance);
  const row = youtubeMusicRowAlbum(track);
  if (row) return row;
  if (exactYouTubeMusicTrack(track)) {
    const releaseId = provenance.releaseId;
    if (typeof releaseId !== "string" || !/^(?:MPREb_|OLAK5uy_)[\w-]{1,96}$/.test(releaseId)) return null;
    const albumCredits = youtubeMusicCredits(provenance.albumArtistCredits);
    const credits = albumCredits.length ? albumCredits : youtubeMusicCredits(provenance.artistCredits);
    const artist = credits[0]?.artist;
    if (!artist) return null;
    const sourceUrl = `https://music.youtube.com/browse/${releaseId}`;
    return { artist, release: {
      release: { provider: "youtube-music", id: releaseId }, sourceUrl,
      title: track.album?.trim() || track.title, tracks: [], credits,
      releaseDate: track.releaseDate, artworkUrls: track.artworkUrl ? [track.artworkUrl] : [],
    } };
  }
  const recordingRow = track.provider === "musicbrainz";
  if (track.provider !== "catalog" && !recordingRow) return null;
  const provider = recordingRow ? "musicbrainz" : provenance.catalogProvider;
  if (provider !== "musicbrainz" && provider !== "discogs") return null;
  const validId = (value: unknown): value is string => typeof value === "string" && (provider === "musicbrainz"
    ? /^[0-9a-f]{8}-[0-9a-f]{4}-[1-5][0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i.test(value)
    : /^[1-9][0-9]{0,19}$/.test(value) && BigInt(value) <= 18446744073709551615n);
  if (!validId(provenance.releaseId)) return null;
  const catalog = record(provenance.catalog);
  if (recordingRow && (
    catalog.verified !== true || catalog.provider !== "musicbrainz" ||
    !validId(track.providerId) || catalog.recordingId !== track.providerId ||
    track.id !== `musicbrainz:${track.providerId}` ||
    track.sourceUrl !== `https://musicbrainz.org/recording/${track.providerId}` ||
    ["title", "artist", "album", "version"].some(field => record(provenance.manualFields)[field] === true)
  )) return null;
  const releaseId = provenance.releaseId;
  const sourceUrl = provider === "musicbrainz" ? `https://musicbrainz.org/release/${releaseId}` : `https://www.discogs.com/release/${releaseId}`;
  const sourceCredits = recordingRow ? catalog.artists : provenance.artistCredits;
  const credits = (Array.isArray(sourceCredits) ? sourceCredits : []).flatMap(value => {
    const credit = record(value), artist = recordingRow ? credit : record(credit.artist);
    if (artist.provider !== provider || !validId(artist.id) || typeof credit.name !== "string" || !credit.name.trim()) return [];
    return [{name: credit.name, artist: {provider, id: artist.id} as ArtistRef,
      role: typeof credit.role === "string" ? credit.role : "artist credit",
      creditedAs: typeof credit.creditedAs === "string" ? credit.creditedAs : null,
      joinPhrase: typeof credit.joinPhrase === "string" ? credit.joinPhrase : null, sourceUrl}];
  });
  const artist = credits.find(credit => /artist|performer/i.test(credit.role))?.artist;
  if (!artist) return null;
  return {artist, release: {release: {provider, id: releaseId}, title: track.album?.trim() || track.title, tracks: [], sourceUrl, credits}};
}

/** Determine the navigation destination for opening a track's album. Pure move from App.svelte. */
export function trackAlbumTarget(track: Track): TrackAlbumTarget | null {
  if (chapterOrigin(track)?.album === null) return null;
  // A 78 rpm record is its own two-sided release, named by either side.
  if (track.provider === "archive78") return { kind: "catalog", release: {
    release: { provider: "archive78", id: track.providerId ?? "" }, sourceUrl: track.sourceUrl ?? "",
    title: track.album?.trim() || track.title, tracks: [],
    credits: [{ name: track.artist, artist: null, role: "", creditedAs: null, joinPhrase: null, sourceUrl: "" }],
    label: track.label, catalogNumber: track.catalogNumber, releaseDate: track.releaseDate,
    year: Number(track.releaseDate) || null, artworkUrls: track.artworkUrl ? [track.artworkUrl] : [],
  } };
  const provenance = track.provenance && typeof track.provenance === "object"
    ? track.provenance as Record<string, unknown>
    : {};
  if (track.provider === "subsonic" || track.provider === "jellyfin") {
    return track.album?.trim() && serverLibraryEntityId(track, "album") ? { kind: "server" } : null;
  }
  const searchTarget = (): TrackAlbumTarget | null => {
    const album = albumHint(track.album), artist = albumHint(albumLookupArtist(track));
    const hasRecording = Boolean(albumHint(track.title)
      && (track.provider === "radio_song" || track.isrc || (track.durationSeconds ?? 0) > 0));
    return artist && (album || hasRecording) ? { kind: "search", album, artist } : null;
  };
  if (track.provider === "spotify") {
    const context = provenance.recordingContext && typeof provenance.recordingContext === "object"
      ? provenance.recordingContext as Record<string, unknown>
      : null;
    const contextual = context?.albumId, direct = provenance.albumId;
    if (typeof contextual === "string" && typeof direct === "string" && contextual !== direct) return null;
    const albumId = typeof contextual === "string" ? contextual : typeof direct === "string" ? direct : "";
    if (!albumId) {
      return searchTarget();
    }
    if (!/^[A-Za-z0-9]{22}$/.test(albumId)) return null;
    if (context?.albumUri !== undefined && context.albumUri !== `spotify:album:${albumId}`) return null;
    return { kind: "spotify", albumId };
  }
  if (track.provider !== "catalog") {
    const direct = directCatalogAlbumTarget(track);
    return direct ? { kind: "catalog", ...direct } : searchTarget();
  }
  if (provenance.catalogProvider === "monochrome") {
    const releaseId = provenance.releaseId;
    if (typeof releaseId !== "string" || !/^[A-Za-z0-9_-]{1,80}$/.test(releaseId)) return null;
    const rawCredits = Array.isArray(provenance.artistCredits) ? provenance.artistCredits : [];
    const validCredits = rawCredits.flatMap(value => {
      if (!value || typeof value !== "object") return [];
      const credit = value as Record<string, unknown>;
      const rawArtist = credit.artist && typeof credit.artist === "object" ? credit.artist as Record<string, unknown> : null;
      if (rawArtist?.provider !== "monochrome" || typeof rawArtist.id !== "string" || !/^[A-Za-z0-9_-]{1,80}$/.test(rawArtist.id) || typeof credit.name !== "string" || !credit.name.trim()) return [];
      return [{ name: credit.name, artist: { provider: "monochrome" as const, id: rawArtist.id }, role: typeof credit.role === "string" ? credit.role : "artist credit", creditedAs: null, joinPhrase: null, sourceUrl: `https://tracks.monochrome.st/releases/${releaseId}` }];
    });
    const artist = validCredits.find(credit => normalizeArtistLookup(credit.name) === normalizeArtistLookup(track.artist))?.artist ?? validCredits[0]?.artist;
    if (!artist) return null;
    const sourceUrl = `https://tracks.monochrome.st/releases/${releaseId}`;
    return { kind: "catalog", artist, release: { release: { provider: "monochrome", id: releaseId }, title: track.album?.trim() || track.title, releaseDate: track.releaseDate, artworkUrls: track.artworkUrl ? [track.artworkUrl] : [], tracks: [], sourceUrl, credits: validCredits } };
  }
  const direct = directCatalogAlbumTarget(track);
  return direct ? { kind: "catalog", ...direct } : searchTarget();
}

/** How long "Finding album…" may stay up before it becomes a retryable error (a holder so tests can shorten it). */
export const albumLookupTimeout = { ms: 15_000 };
