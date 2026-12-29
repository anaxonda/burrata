import type { Candidate, Track } from "./types";
import type { ArtistReleaseRef } from "./artist-types";
import { musicBrainzCover, trackArtworkSources } from "./catalog-artwork";
import { artistCreditNames } from "./track-display";

export const PLAYING_ARTWORK = Symbol("playing artwork");
export type PlayingArtwork = (id: string) => { url: string | null; onError: (url: string) => void } | undefined;

type Call = <T = unknown>(command: string, args?: Record<string, unknown>) => Promise<T>;

const key = (value: string | null | undefined) =>
  (value ?? "").normalize("NFKC").toLowerCase().replace(/\s*[([].*?[)\]]\s*/g, " ").replace(/[^\p{L}\p{N}]+/gu, " ").trim();

const SOUNDTRACK_PREFIX = /^(?:(?:original|official)\s+)?(?:(?:motion\s+picture|movie|film|tv|game)\s+)?(?:soundtrack|ost|score)\s*[-:\u2013\u2014]\s*|^music\s+from\s+(?:the\s+)?(?:motion\s+picture|film|movie|series)\s+(?:of\s+)?/;
const SOUNDTRACK_SUFFIX = /\s*(?:[-:\u2013\u2014]\s*)?(?:(?:the\s+)?(?:original|official)\s+)?(?:(?:motion\s+picture|movie|film|tv|game)\s+)?(?:soundtrack|ost|score)\s*$/;
const COMPILATION_HINT = /soundtrack|\bost\b|motion picture|original score|music from|compilation|various/i;

/** Album title key that ignores "Soundtrack - X" / "X (Original Motion Picture Soundtrack)" / "X OST" decoration. */
export function albumKey(value: string | null | undefined): string {
  const text = (value ?? "").normalize("NFKC").toLowerCase().replace(/\s*[([].*?[)\]]\s*/g, " ").trim();
  const bare = text.replace(SOUNDTRACK_PREFIX, "").replace(SOUNDTRACK_SUFFIX, "").trim();
  return (bare || text).replace(/[^\p{L}\p{N}]+/gu, " ").trim();
}

const isVariousArtists = (value: string | null | undefined) => /^(?:various(?:\s+artists)?|v\.?\s?a\.?)$/i.test((value ?? "").trim());

/** Whether a track's album looks like a soundtrack or compilation (credited to Various Artists). */
export function isCompilationAlbum(album: string | null | undefined, albumArtist?: string | null): boolean {
  return isVariousArtists(albumArtist) || COMPILATION_HINT.test(album ?? "");
}

function httpsUrl(value: unknown): string | null {
  if (typeof value !== "string") return null;
  try {
    const url = new URL(value);
    return url.protocol === "https:" && !url.username && !url.password ? url.href : null;
  } catch { return null; }
}

export function isVideoThumbnail(provider: string | null | undefined, url: string): boolean {
  if (provider === "youtube") return true;
  try {
    const host = new URL(url).hostname;
    return host.endsWith("ytimg.com") || host.endsWith("ggpht.com") || host.endsWith("googleusercontent.com");
  } catch { return false; }
}

type CandidateArt = { provider?: string | null; artworkUrl?: string | null } | null | undefined;

/** The playing source's own art, split into proper covers and video thumbnails. */
export function sourceArtwork(track: Track, candidate: CandidateArt): { cover: string | null; thumbnail: string | null } {
  const provenance = track.provenance && typeof track.provenance === "object" ? track.provenance as Record<string, unknown> : {};
  const saved = provenance.audioCandidate && typeof provenance.audioCandidate === "object" ? provenance.audioCandidate as CandidateArt : null;
  let cover: string | null = null, thumbnail: string | null = null;
  for (const source of [candidate, saved]) {
    const url = httpsUrl(source?.artworkUrl);
    if (!url) continue;
    if (isVideoThumbnail(source?.provider, url)) thumbnail ??= url;
    else cover ??= url;
  }
  return { cover, thumbnail };
}

/** Cover Art Archive images from MusicBrainz identifiers in the track's provenance. */
export function catalogCoverUrls(track: Track): string[] {
  const provenance = track.provenance && typeof track.provenance === "object" ? track.provenance as Record<string, unknown> : {};
  const releaseId = typeof provenance.releaseId === "string" ? provenance.releaseId : typeof provenance.musicbrainzReleaseId === "string" ? provenance.musicbrainzReleaseId : null;
  return [...new Set([
    ...trackArtworkSources(track).slice(1),
    releaseId ? musicBrainzCover(`https://musicbrainz.org/release/${releaseId}`) : null,
    musicBrainzCover(track.sourceUrl),
  ].filter((url): url is string => Boolean(url)))];
}

/** A cover from album search results whose title and artist match the track. */
function releaseCover(release: ArtistReleaseRef, failed?: string | null) {
  return [...(release.artworkUrls ?? []).map(httpsUrl), musicBrainzCover(release.sourceUrl)]
    .find(url => url && url !== failed);
}

export function matchingAlbumCover(items: readonly ArtistReleaseRef[], artist: string, album: string, options: { alsoArtist?: string; compilation?: boolean; failed?: string | null } = {}): string | null {
  const wantedAlbum = albumKey(album);
  const wantedArtists = new Set([artist, options.alsoArtist ?? ""].flatMap(name => artistCreditNames(name)).map(key).filter(Boolean));
  if (!wantedAlbum || !wantedArtists.size) return null;
  for (const item of items.slice(0, 25)) {
    if (albumKey(item.title) !== wantedAlbum) continue;
    const credits = item.credits.flatMap(credit => [credit.creditedAs || credit.name]);
    const credited = credits.flatMap(name => artistCreditNames(name)).map(key);
    // Soundtracks and compilations are credited to "Various Artists" on the release.
    if (!credited.some(name => wantedArtists.has(name)) && !(options.compilation && credits.some(isVariousArtists))) continue;
    const url = releaseCover(item, options.failed);
    if (url) return url;
  }
  return null;
}

/**
 * Display-only cover for a playing track that has no artwork: the source's
 * proper cover, then catalog (Cover Art Archive), then an album lookup by
 * artist and album, and a video thumbnail only as a last resort.
 */
export async function findPlayingCover(track: Track, candidate: Candidate | null | undefined, call: Call, isCurrent: () => boolean = () => true): Promise<string | null> {
  const source = sourceArtwork(track, candidate);
  const failed = track.artworkUrl;
  if (source.cover && source.cover !== failed) return source.cover;
  const catalog = catalogCoverUrls(track).find(url => url !== failed);
  if (catalog) return catalog;
  const album = track.album?.trim(), artist = (track.albumArtist?.trim() || track.artist).trim();
  const compilation = isCompilationAlbum(album, track.albumArtist);
  if (album && artist && isCurrent()) {
    try {
      const cached = await call<{ destination?: { release?: ArtistReleaseRef } } | null>("get_cached_track_album", { track });
      const release = cached?.destination?.release;
      const url = release ? releaseCover(release, failed) : null;
      if (url) return url;
    } catch { /* Fall through to a search. */ }
    if (!isCurrent()) return null;
    const queries = [`${artist} ${album}`, ...(compilation ? [albumKey(album)] : [])].filter((query, index, all) => query && all.indexOf(query) === index);
    for (const query of queries) {
      if (!isCurrent()) return null;
      try {
        const page = await call<{ items?: ArtistReleaseRef[] }>("search_albums", { query, page: 1, candidateOnly: true });
        const url = Array.isArray(page?.items) ? matchingAlbumCover(page.items, artist, album, { alsoArtist: track.artist, compilation, failed }) : null;
        if (url) return url;
      } catch { /* Try the next search. */ }
    }
  }
  // Last resort: an exact artist + title recording match (never a near match).
  if (track.artist.trim() && track.title.trim() && isCurrent()) {
    try {
      const url = httpsUrl(await call<string | null>("lookup_recording_artwork", { artist: track.artist, title: track.title }));
      if (url && url !== failed) return url;
    } catch { /* Fall through to the source thumbnail. */ }
  }
  if (source.thumbnail && source.thumbnail !== failed) return source.thumbnail;
  if (failed && candidate?.provider === "youtube") {
    try {
      const url = new URL(candidate.url);
      const id = url.hostname === "youtu.be" ? url.pathname.slice(1) : url.searchParams.get("v");
      if (id && /^[A-Za-z0-9_-]+$/.test(id)) {
        return ["hqdefault", "mqdefault"].map(size => `https://i.ytimg.com/vi/${id}/${size}.jpg`).find(url => url !== failed) ?? null;
      }
    } catch { /* No usable video ID. */ }
  }
  return null;
}
