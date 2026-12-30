import { trackSource } from "./source-link";
import { displayAlbum } from "./track-display";
import type { Candidate, Track } from "./types";

export const CHAPTER_ORIGIN = Symbol("chapter-origin");
export type ChapterOrigin = { parent: Track; candidate?: Candidate; sourceUrl: string; chapterId?: string; start?: number; album: string | null };
export type ChapterOpener = { readonly enabled: boolean; open(origin: ChapterOrigin): void };

/** Older downloaded chapters have no playbackRange or embedded parent. Never
 * carry the song's local file, range or chapter provenance onto the whole video. */
export function chapterOrigin(track: Track): ChapterOrigin | null {
  const data = track.provenance as {
    chapter?: { parentTrackId?: string; parentTitle?: string; id?: string; startSeconds?: number };
    parentTrack?: Track; audioCandidate?: Candidate;
  } | null;
  const range = track.playbackRange, chapter = data?.chapter;
  const id = range?.parentTrackId || chapter?.parentTrackId;
  if (!id || typeof id !== "string" || id === track.id) return null;
  const stored = data?.parentTrack?.id === id ? data.parentTrack : undefined;
  const source = trackSource({ ...track, sourceUrl: range?.sourceUrl || data?.audioCandidate?.url || track.sourceUrl || stored?.sourceUrl || "" });
  const sourceUrl = source?.url ?? "";
  const candidate = sourceUrl && data?.audioCandidate?.url === sourceUrl ? data.audioCandidate : undefined;
  const title = stored?.title || range?.parentTitle || chapter?.parentTitle || candidate?.title || id;
  const videoProvider = source?.label === "YouTube" ? "youtube" : source?.label === "SoundCloud" ? "soundcloud" : undefined;
  const provider = candidate?.provider || stored?.provider || id.split(":")[0]!;
  const parent: Track = stored ?? {
    id, provider, providerId: id.slice(id.indexOf(":") + 1), sourceUrl, title,
    artist: candidate?.uploader ?? "", favorite: false, durationSeconds: range?.parentDurationSeconds ?? candidate?.durationSeconds,
    provenance: candidate ? { audioCandidate: candidate } : {},
  };
  const album = displayAlbum(track.album);
  const borrowed = album && [title, range?.parentTitle, chapter?.parentTitle, candidate?.title]
    .some(value => typeof value === "string" && value.trim().toLowerCase() === album.toLowerCase());
  // Keep the exact URL playable even before inspection finishes or if it fails.
  const video = candidate ?? (videoProvider ? {
    id: sourceUrl, provider: videoProvider, url: sourceUrl, title, uploader: parent.artist,
    durationSeconds: parent.durationSeconds ?? null, artworkUrl: parent.artworkUrl ?? null,
    formats: [], confidence: "low", score: 0, permission: "unknown", official: false, reasons: [],
  } satisfies Candidate : undefined);
  return { parent, candidate: video, sourceUrl, chapterId: range?.chapterId ?? chapter?.id, start: range?.startTime ?? chapter?.startSeconds, album: borrowed ? null : album };
}
