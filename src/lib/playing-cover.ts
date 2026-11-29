import type { Candidate, Track } from "./types";
import type { ArtistReleaseRef } from "./artist-types";
import { musicBrainzCover, trackArtworkSources } from "./catalog-artwork";
import { artistCreditNames } from "./track-display";

type Call = <T = unknown>(command: string, args?: Record<string, unknown>) => Promise<T>;

const key = (value: string | null | undefined) =>
  (value ?? "").normalize("NFKC").toLowerCase().replace(/\s*[([].*?[)\]]\s*/g, " ").replace(/[^\p{L}\p{N}]+/gu, " ").trim();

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
export function matchingAlbumCover(items: readonly ArtistReleaseRef[], artist: string, album: string): string | null {
  const wantedAlbum = key(album);
  const wantedArtists = new Set(artistCreditNames(artist).map(key).filter(Boolean));
  if (!wantedAlbum || !wantedArtists.size) return null;
  for (const item of items.slice(0, 25)) {
    if (key(item.title) !== wantedAlbum) continue;
    const credited = item.credits.flatMap(credit => artistCreditNames(credit.creditedAs || credit.name)).map(key);
    if (!credited.some(name => wantedArtists.has(name))) continue;
    const url = (item.artworkUrls ?? []).map(httpsUrl).find(Boolean) ?? musicBrainzCover(item.sourceUrl);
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
  if (source.cover) return source.cover;
  const catalog = catalogCoverUrls(track)[0];
  if (catalog) return catalog;
  const album = track.album?.trim(), artist = (track.albumArtist?.trim() || track.artist).trim();
  if (album && artist && isCurrent()) {
    try {
      const cached = await call<{ destination?: { release?: ArtistReleaseRef } } | null>("get_cached_track_album", { track });
      const release = cached?.destination?.release;
      const url = release ? (release.artworkUrls ?? []).map(httpsUrl).find(Boolean) ?? musicBrainzCover(release.sourceUrl) : null;
      if (url) return url;
    } catch { /* Fall through to a search. */ }
    if (!isCurrent()) return null;
    try {
      const page = await call<{ items?: ArtistReleaseRef[] }>("search_albums", { query: `${artist} ${album}`, page: 1, candidateOnly: true });
      const url = Array.isArray(page?.items) ? matchingAlbumCover(page.items, artist, album) : null;
      if (url) return url;
    } catch { /* Fall through to the source thumbnail. */ }
  }
  return source.thumbnail;
}
