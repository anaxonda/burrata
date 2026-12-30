/** Shared Native normalization settings, resource identities and display labels. */

export type NormalizationMode = "off" | "track" | "album";
export type LoudnessStatus = "off" | "applied" | "album_fallback_track" | "unavailable";
export type LoudnessSettings = {
  mode: NormalizationMode;
  targetLufs: number;
  ceilingDbtp: number;
  maximumBoostDb: number;
  albumTrackFallback: boolean;
  analyzeWhenIdle: boolean;
  measureOnlineSongs?: "played" | "wifi" | "always";
};
export type LoudnessResourceIdentity = {
  scope: "track" | "album";
  members: Array<{
    assetId: string;
    fileHash: string;
    range: { startSeconds: number; endSeconds: number | null };
  }>;
  interTrackGapsSeconds: number[];
  resourceKey: string;
};
export type LoudnessAnalysisJobStatus = {
  jobId: string;
  status: "queued" | "running" | "completed" | "cancelled" | "failed" | string;
  total: number;
  completed: number;
  error: string | null;
  resource?: LoudnessResourceIdentity | null;
};
export type StreamLoudnessInfo = {
  state: "measured" | "estimated" | "notYetMeasured";
  lufs?: number | null;
  truePeakDbtp?: number | null;
  estimateOrigin?: string | null;
};
/** "Album loudness: N of M tracks measured" as the playback status reports it. */
export type AlbumLoudnessProgress = { measured: number; total: number; complete: boolean };
export type AlbumLoudnessSummary = {
  measured: number;
  total: number;
  complete: boolean;
  albumLufs?: number | null;
  albumTruePeakDbtp?: number | null;
  missingTrackIds: string[];
};
export type AlbumMeasureJob = {
  jobId: string;
  state: "queued" | "running" | "completed" | "cancelled" | "failed";
  total: number;
  completed: number;
  results: Array<{ trackId: string; status: string; error?: string | null }>;
  summary?: AlbumLoudnessSummary | null;
};
/** The few fields the host needs to find or fetch one album track's measurement. */
export function albumTrackContext(track: import("./types").Track, albumTotal?: number | null) {
  return {
    id: track.id, provider: track.provider, providerId: track.providerId, artist: track.artist, title: track.title,
    version: track.version ?? null, album: track.album ?? null, albumArtist: track.albumArtist ?? null,
    durationSeconds: track.durationSeconds ?? null, isrc: track.isrc ?? null, assetId: track.assetId ?? null,
    trackNumber: track.trackNumber ?? null, trackTotal: Math.max(track.trackTotal ?? 0, albumTotal ?? 0) || null,
  };
}
export function albumLoudnessText(album?: AlbumLoudnessProgress | null): string {
  if (!album || album.total < 2) return "";
  return album.complete ? `Album loudness: all ${album.total} tracks measured` : `Album loudness: ${album.measured} of ${album.total} tracks measured`;
}

export type LoudnessPlaybackStatus = {
  album?: AlbumLoudnessProgress | null;
  stream?: StreamLoudnessInfo | null;
  mode?: NormalizationMode;
  appliedGainDb: number;
  status: LoudnessStatus;
  reason?: string | null;
  sourceResourceKey?: string | null;
  measurementSource?: string | null;
};

export function loudnessMeasurementSourceLabel(source?: string | null): string {
  const labels: Record<string, string> = {
    ffmpegAnalysis: "Audio analysis",
    replayGainTrack: "ReplayGain track tag",
    replayGainAlbum: "ReplayGain album tag",
    opusR128Track: "Opus track tag",
    opusR128Album: "Opus album tag",
    streamObserved: "Measured while playing",
    streamProviderHint: "Provider estimate",
    albumDerived: "Measured tracks of the album",
  };
  if (source && Object.prototype.hasOwnProperty.call(labels, source)) return labels[source]!;
  if (source && Object.values(labels).includes(source)) return source;
  return "Audio measurement";
}


/** Track info line for a streamed source, independent of the normalization mode. */
export function streamLoudnessText(info?: StreamLoudnessInfo | null): string {
  if (!info) return "";
  const lufs = typeof info.lufs === "number" && Number.isFinite(info.lufs) ? `${info.lufs.toFixed(1).replace("-", "\u2212")} LUFS` : "";
  if (info.state === "measured") return lufs ? `Loudness: measured ${lufs}` : "Loudness: measured";
  if (info.state === "estimated") return `Loudness: estimated from ${info.estimateOrigin || "the provider"}${lufs ? ` (about ${lufs})` : ""}`;
  return "Loudness: not yet measured";
}
