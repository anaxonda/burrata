import type { DetectedTrackObservation } from "./playing-track-detection";
import { detectedObservationTrack } from "./detected-track";
import { isPlaceholderChapterTitle } from "./chapters";
import type { Chapter, Track } from "./types";

/**
 * "Tracks in this set": the songs inside a long mix/set, merged from the source's chapters and the saved
 * recognition (detection) results. One entry per recording at its first time. Shared by every track list.
 */
export type SetEntry = {
  key: string;
  seconds: number;
  title: string;
  artist: string;
  source: "chapter" | "detection";
  chapter?: Chapter;
  observation?: DetectedTrackObservation;
};

/** A set/mix is long audio: only those rows ever trigger a lookup (rows with chapters always show them). */
export const SET_MIN_SECONDS = 20 * 60;
export const isSetLike = (track: Pick<Track, "durationSeconds">): boolean =>
  typeof track.durationSeconds === "number" && track.durationSeconds >= SET_MIN_SECONDS;

const norm = (value: string) => value.normalize("NFKD").replace(/[̀-ͯ]/g, "").toLowerCase().replace(/\s+/g, " ").trim();
const recordingKey = (artist: string, title: string) => `${norm(artist)}\u0000${norm(title)}`;

export function chapterEntry(chapter: Chapter): SetEntry | null {
  if (!chapter || isPlaceholderChapterTitle(chapter.title) || !Number.isFinite(chapter.startTime)) return null;
  const suggested = chapter.suggestedTrack;
  let artist = suggested?.artist && suggested.artist !== "Unknown artist" ? suggested.artist : "";
  let title = suggested?.title || chapter.title;
  if (!artist) {
    const parts = chapter.title.split(/\s+[—–-]\s+/);
    if (parts.length > 1 && parts[0]!.trim() && parts[1]!.trim()) { artist = parts[0]!.trim(); title = parts.slice(1).join(" - ").trim(); }
  }
  return { key: recordingKey(artist, title), seconds: chapter.startTime, title, artist, source: "chapter", chapter };
}

/** Merge and deduplicate by recording: the same song detected or listed repeatedly yields one entry at its first time. */
export function mergeSetEntries(chapters: readonly Chapter[] = [], observations: readonly DetectedTrackObservation[] = []): SetEntry[] {
  const all: SetEntry[] = [];
  for (const chapter of chapters) { const entry = chapterEntry(chapter); if (entry) all.push(entry); }
  for (const observation of observations) {
    if (!observation?.title?.trim() || !Number.isFinite(observation.detectedAtSeconds)) continue;
    all.push({ key: recordingKey(observation.artist ?? "", observation.title), seconds: observation.detectedAtSeconds, title: observation.title, artist: observation.artist ?? "", source: "detection", observation });
  }
  all.sort((a, b) => a.seconds - b.seconds);
  const seen = new Set<string>();
  return all.filter(entry => !seen.has(entry.key) && (seen.add(entry.key), true));
}

export const NO_SET_ENTRIES: readonly SetEntry[] = Object.freeze([]);

/** Merge already-built entry lists (for example app detections and search-inspected chapters), deduplicated by recording. */
export function mergeEntryLists(...lists: readonly (readonly SetEntry[])[]): readonly SetEntry[] {
  const all = lists.flat().slice().sort((a, b) => a.seconds - b.seconds);
  const seen = new Set<string>();
  const merged = all.filter(entry => !seen.has(entry.key) && (seen.add(entry.key), true));
  return merged.length ? merged : NO_SET_ENTRIES;
}

/** A standalone, searchable track for an entry (the ⋯ menu and the info/like/queue handlers work on it). */
export function setEntryTrack(entry: SetEntry): Track {
  const observation = entry.observation ?? { title: entry.title, artist: entry.artist, detectedAtSeconds: entry.seconds, capturedStartSeconds: entry.seconds, capturedEndSeconds: entry.seconds, observedAt: "" };
  return detectedObservationTrack(observation);
}

export const formatSetTime = (seconds: number): string => {
  const value = Math.max(0, Math.floor(seconds));
  const h = Math.floor(value / 3600), m = Math.floor((value % 3600) / 60), s = value % 60;
  return h ? `${h}:${String(m).padStart(2, "0")}:${String(s).padStart(2, "0")}` : `${m}:${String(s).padStart(2, "0")}`;
};

/** Provided once by the app; consumed by the shared track row. */
export const SET_TRACKS = Symbol("set-tracks");
export type SetTracksContext = {
  /** Reactive: merged, deduplicated entries known so far (empty array when none). Stable reference while inputs are unchanged. */
  entries(track: Track): readonly SetEntry[];
  /** Lazy, cached, concurrency-limited lookup; call when the row is visible or expanded. */
  request(track: Track): void;
  /** Play the set from this entry's time (chapter range or seek). */
  play(track: Track, entry: SetEntry): void;
};
