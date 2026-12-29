import type { Track, NativePlaybackSnapshot, LocalAsset } from "./types";

/** The writer rechecks the file on disk. Only offer it for the matching managed asset. */
export function writableLyricsAsset(track: Track, asset: LocalAsset | null): boolean {
  return Boolean(track.localPath && asset && asset.path === track.localPath && asset.recordingId === track.id
    && asset.track.id === track.id && asset.processing !== "external-readonly" && asset.track.localAvailability !== "missing");
}

export interface VisibleLyricsTrack {
  provider: string;
  trackId: string;
  localPath: string | null;
  trackName: string;
  artistName: string;
  albumName: string | null;
  durationSeconds: number;
  playbackRange: Track["playbackRange"] | null;
  radio?: boolean;
  detection?: { trackId: string; generation: number; seekSerial: number; resourceKey: string; detectedAtSeconds: number };
}

/** Snapshot the player item metadata used for WebView lyrics lookup and translation. */
export function visibleLyricsTrack(track: Track | null | undefined, detection?: VisibleLyricsTrack["detection"]): VisibleLyricsTrack | undefined {
  if (!track) return undefined;
  const metadata=(track.provenance as {radioMetadata?:{title?:unknown;artist?:unknown;durationSeconds?:unknown}}|null)?.radioMetadata;
  const songDuration = metadata?.durationSeconds;
  const radio=["radio","radioparadise","internet-radio"].includes(track.provider) && typeof metadata?.title === "string" && metadata.title.trim() && metadata.title===track.title && typeof metadata.artist === "string" && metadata.artist.trim() && metadata.artist===track.artist;
  return {
    provider: track.provider,
    trackId: detection?.trackId ?? track.id,
    localPath: track.localPath ?? null,
    trackName: track.title,
    artistName: track.artist,
    albumName: track.album ?? null,
    durationSeconds: track.durationSeconds ?? 0,
    playbackRange: track.playbackRange ?? null,
    ...(radio ? { radio: true, durationSeconds: typeof songDuration === "number" && Number.isFinite(songDuration) && songDuration > 0 ? songDuration : 0 } : {}),
    ...(detection ? {detection, durationSeconds:0, playbackRange:null} : {}),
  };
}

/** Playback-only duration projection; never promotes decoder observations into saved metadata. */
export function lyricsTrackWithPlaybackDuration(track: Track | null, snapshot: Pick<NativePlaybackSnapshot, "engine" | "trackId" | "duration"> | null): Track | null {
  const valid = (duration: unknown): duration is number => typeof duration === "number" && Number.isFinite(duration) && duration >= 1 && duration <= 3600;
  if (!track || ["radio","radioparadise","internet-radio"].includes(track.provider) || valid(track.durationSeconds) || track.playbackRange || (track.provenance as Record<string, unknown> | null)?.approximateExcerpt || snapshot?.engine !== "native" || snapshot.trackId !== track.id || !valid(snapshot.duration)) return track;
  return {...track, durationSeconds: snapshot.duration};
}

/** Lyrics for a detected set chapter use the chapter-local playback clock. */
export function lyricsPlaybackPosition(track: Track | null | undefined, absolutePosition: number): number {
  const detectedAt = (track?.provenance as {lyricsDetectedAtSeconds?:unknown}|null)?.lyricsDetectedAtSeconds;
  if (typeof detectedAt === "number" && Number.isFinite(detectedAt)) return Math.max(0, absolutePosition - detectedAt);
  const start = track?.playbackRange?.startTime;
  return typeof start === "number" && Number.isFinite(start) ? Math.max(0, absolutePosition - start) : absolutePosition;
}
