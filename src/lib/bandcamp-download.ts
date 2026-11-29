import { nativeBandcampArtist } from "./artist-catalog";
import type { ArtistReleaseRef } from "./artist-types";
import type { Candidate, Track } from "./types";

const numericId = /^[1-9]\d{0,19}$/;

/** Search's older numeric album IDs still identify the same typed album route. */
export function typedBandcampRelease(release: ArtistReleaseRef): ArtistReleaseRef {
  if (release.release.provider !== "bandcamp" || !numericId.test(release.release.id)) return release;
  return { ...release, release: { ...release.release, id: `album:${release.release.id}` } };
}

function exactTrackPage(value: string) {
  try {
    const page = new URL(value);
    if (page.href !== value || !nativeBandcampArtist(page.origin) || page.username || page.password
      || page.search || page.hash || !/^\/track\/[^/]+$/.test(page.pathname)) return undefined;
    return page;
  } catch {
    return undefined;
  }
}

/** Pass the exact occurrence to the job for fresh Bandcamp identity verification. */
export function bandcampAlbumDownloadCandidate(track: Track, release: ArtistReleaseRef): Candidate | undefined {
  const duration = track.durationSeconds;
  if (track.provider !== "bandcamp" || !numericId.test(track.providerId) || track.id !== `bandcamp:${track.providerId}`
    || typeof duration !== "number" || !Number.isFinite(duration) || duration < 1 || duration > 86_400) return;
  const provenance = track.provenance as { bandcampArtistRelease?: {
    bandId?: unknown; releaseId?: unknown; trackId?: unknown; releaseUrl?: unknown; kind?: unknown;
  } } | null;
  const source = provenance?.bandcampArtistRelease;
  if (!source || typeof source.bandId !== "string" || !numericId.test(source.bandId)
    || typeof source.releaseId !== "string" || !numericId.test(source.releaseId)
    || !(source.kind === "album" || source.kind === "track") || release.release.provider !== "bandcamp"
    || `${source.kind}:${source.releaseId}` !== release.release.id
    || source.releaseUrl !== release.sourceUrl || source.trackId !== track.providerId) return;
  const page = exactTrackPage(track.sourceUrl);
  if (!page || !release.sourceUrl.startsWith(`${page.origin}/${source.kind}/`)
    || (source.kind === "track" && (source.releaseId !== source.trackId || page.href !== source.releaseUrl))) return;
  return {
    id: track.id, provider: "bandcamp", url: track.sourceUrl, title: track.title, uploader: track.artist,
    durationSeconds: track.durationSeconds, artworkUrl: track.artworkUrl,
    formats: [{ id: "mp3-128", codec: "mp3", extension: "mp3", bitrate: 128, lossless: false }],
    permission: "unknown", confidence: "review", score: 0, reasons: [], official: false,
  };
}

export function recommendedBandcampDownload(track: Track, candidates: Candidate[]): Candidate | undefined {
  const usable = candidates.filter(candidate => candidate.provider === "bandcamp" && candidate.permission !== "restricted" && exactTrackPage(candidate.url));
  return usable.find(candidate => candidate.id === track.id && candidate.url === track.sourceUrl)
    ?? usable.find(candidate => candidate.confidence === "high");
}
