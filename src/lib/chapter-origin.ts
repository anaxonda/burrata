import { trackSource } from "./source-link";
import { displayAlbum } from "./track-display";
import type { Candidate, Track } from "./types";

export const CHAPTER_ORIGIN = Symbol("chapter-origin");
// Only newly constructed videos need a catalog check. Symbols stay out of saved queues.
export const WHOLE_VIDEO = Symbol("whole-video");
export type ChapterOrigin = { parent: Track; video?: Track; sourceLabel: string; candidate?: Candidate; sourceUrl: string; chapterId?: string; start?: number; album: string | null };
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
  const chapterUrl = range?.sourceUrl || track.sourceUrl;
  const source = trackSource({ ...track, sourceUrl: chapterUrl || data?.audioCandidate?.url || stored?.sourceUrl || "" });
  const sourceUrl = source?.url ?? "";
  const candidate = sourceUrl && data?.audioCandidate?.url === sourceUrl ? data.audioCandidate : undefined;
  const title = stored?.title || range?.parentTitle || chapter?.parentTitle || candidate?.title || id;
  const provider = candidate?.provider || stored?.provider || id.split(":")[0]!;
  const parent: Track = stored ?? {
    id, provider, providerId: id.slice(id.indexOf(":") + 1), sourceUrl, title,
    artist: candidate?.uploader ?? "", favorite: false, durationSeconds: range?.parentDurationSeconds ?? candidate?.durationSeconds,
    provenance: candidate ? { audioCandidate: candidate } : {},
  };
  const album = displayAlbum(track.album);
  const borrowed = album && [title, range?.parentTitle, chapter?.parentTitle, candidate?.title]
    .some(value => typeof value === "string" && value.trim().toLowerCase() === album.toLowerCase());
  // Only the chapter URL identifies the upload. Catalog parents may span multiple videos.
  const url = chapterUrl && source?.label === "YouTube" ? new URL(sourceUrl) : null;
  const providerId = url?.hostname === "youtu.be" ? url.pathname.slice(1)
    : url?.pathname === "/watch" ? url.searchParams.get("v") : null;
  const video: (Track & { [WHOLE_VIDEO]: true }) | undefined = providerId && /^[A-Za-z0-9_-]{11}$/.test(providerId) ? {
    [WHOLE_VIDEO]: true,
    id: `youtube:${providerId}`, provider: "youtube", providerId, title, favorite: false,
    sourceUrl: `https://www.youtube.com/watch?v=${providerId}`, artist: candidate?.uploader ?? parent.artist,
    durationSeconds: range?.parentDurationSeconds ?? candidate?.durationSeconds,
    artworkUrl: candidate?.artworkUrl, provenance: { sourceKind: "audioSearch" },
  } : undefined;
  return { parent, video, candidate, sourceLabel: source?.label ?? "source", sourceUrl, chapterId: range?.chapterId ?? chapter?.id, start: range?.startTime ?? chapter?.startSeconds, album: borrowed ? null : album };
}
