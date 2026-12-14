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
export type LoudnessPlaybackStatus = {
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
