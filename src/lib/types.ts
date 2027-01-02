import type { PlaybackFailure } from "./playback-failure";
import type { LoudnessResourceIdentity } from "./loudness-normalization";

export interface Track {
  freshBroadcast?: boolean;
  id: string;
  provider: string;
  providerId: string;
  sourceUrl: string;
  artist: string;
  title: string;
  version?: string | null;
  album?: string | null;
  albumArtist?: string | null;
  recordingDate?: string | null;
  trackNumber?: number | null;
  trackTotal?: number | null;
  discNumber?: number | null;
  discTotal?: number | null;
  remixers?: string[] | null;
  playbackRange?: { parentTrackId: string; chapterId: string; sourceUrl: string; startTime: number; endTime: number; parentTitle: string; parentDurationSeconds?: number | null };
  label?: string | null;
  genre?: string | null;
  normalizedGenre?: string | null;
  durationSeconds?: number | null;
  bpm?: number | null;
  key?: string | null;
  releaseDate?: string | null;
  /** Raw legacy JSON; sort normalization treats non-string values as unknown. */
  dateAdded?: unknown;
  artworkUrl?: string | null;
  isrc?: string | null;
  catalogNumber?: string | null;
  rank?: number | null;
  /** Which entry of the open playlist this row is; it stays the same when the list changes. */
  playlistEntryId?: string | null;
  previewUrl?: string | null;
  favorite: boolean;
  disposition?: string | null;
  localPath?: string | null;
  localAvailability?: "none" | "available" | "missing" | string;
  assetId?: string | null;
  provenance: unknown;
}
/** One native yt-dlp page of public uploads from a YouTube channel. Uploads
 * retain their exact YouTube source identity; channel/uploader text is context,
 * not catalog artist metadata. */
export interface RemoteYoutubeChannelVideosPage {
  channelId: string;
  title: string;
  url: string;
  tracks: Track[];
  nextCursor: string | null;
  complete: boolean;
  warnings: string[];
}
export interface Genre {
  id: string;
  name: string;
  chartUrl: string;
}
export interface Chart {
  id: string;
  provider: string;
  title: string;
  sourceUrl: string;
  fetchedAt: string;
  tracks: Track[];
  stale: boolean;
  warning?: string | null;
}
export interface BrowserStatus {
  connected: boolean; pendingCount: number; lastSeen: string | null; hostName: string;
  providerProtocolVersion?: number | null;
}
export interface BrowserImportResult {
  id: string; provider: string; kind: "chart" | "playlist" | "album" | "collection"; title: string; sourceUrl: string; fetchedAt: string; collectionId: string; capturedCount: number; importedCount: number; expectedTotal: number | null; complete: boolean; warnings: string[]; failedSources?: string[]; changes?: {added:number;removed:number;moved:number;retainedFromEarlierCapture:number;partial:boolean};
}
export interface CollectionImportPreview {
  previewId: string; title: string; sourceUrl: string; capturedCount: number; uniqueRecordings:number; expectedTotal:number|null; complete:boolean;
  changes: {added:number;removed:number;moved:number;retainedFromEarlierCapture:number;partial:boolean}; warnings:string[]; failedSources:string[];
  sample:{title:string;artist:string;version?:string|null}[];
  playlistTracks?: {position:number;title:string;artist:string;version?:string|null}[];
}
export interface CandidatePreviewStatus {
  sessionId: string; sourceId: string; provider: string; paused: boolean; position: number; duration: number; canSeek: boolean; canVolume: boolean; error?: string | null; closed?: boolean;
}
export interface Preview {
  matching?: {evaluatorVersion:string;level:"exact"|"balanced"|"flexible";assessment:{relationship:"exact"|"probable"|"alternative"|"unresolved";dimensions?:{title?:"agree"|"unknown"|"conflict";artists?:"agree"|"unknown"|"conflict"}};resolvedRecording:{title:string;artist?:string|null;version?:string|null;sourceId:string};requestedRecording?:{title?:string|null;artist?:string|null};otherVersion?:{live?:boolean;releasedYear?:string|null}};
  approximateExcerpt?: Pick<ApproximateExcerptProvenance, "label" | "source"> | null;
  sourceTransport?: string;
  sourceHeaderPolicy?: {headerCount:number;authorization:boolean;cookie:boolean;referer:boolean;origin:boolean;userAgent:boolean;other:boolean};
  sourceGeneration?: number;
  audioCodec?:string; audioBitrateKbps?:number; audioMimeType?:string;
  audioFormatId?:string; audioFormatHasVideo?:boolean; audioExpectedContentLength?:number;
  sessionId?: string; provider?: string; title?: string;
  /** Resolved media duration in seconds, when the source has a stable duration. */
  durationSeconds?: number | null;
  /** Provider-extracted duration bound to the resolved source, when available. */
  sourceDurationSeconds?: number | null;
  kind: string;
  url: string;
  canSeek: boolean;
  canVolume: boolean;
  canAutoplay: boolean;
  isExcerpt: boolean;
}
export interface ApproximateExcerptProvenance {
  schemaVersion?: number;
  policy?: string;
  evaluatorVersion?: string;
  relationship?: string;
  label?: string;
  source?: { provider?: string; id?: string; title?: string; durationSeconds?: number };
  startSeconds?: number;
  endSeconds?: number;
  boundaryUncertaintySeconds?: number;
}
export interface NativePlaybackSnapshot {
  positionSampledAtMs?: number;
  playbackRate?: number;
  handoffId?: string | null;
  failure?: PlaybackFailure | null;
  engine: "native" | "webview";
  revision: number;
  naturalQueueEnd?: boolean;
  pauseAfterEntryId?: string | null;
  /** The song is fading out towards a pause. */
  fading?: boolean;
  /** False where this device cannot turn its sound down. */
  canFade?: boolean;
  /** Only needed when browser shuffle plays upcoming entries outside queue row order. */
  pauseAfterUpcomingEntryIds?: string[];
  diagnostics?: {
    firstAudioMs?: number | null;
    operationId?: string | null;
    lastSourceFailure?: NativePlaybackFailure | null;
    lastSkippedTrackFailure?: NativePlaybackFailure | null;
    recentTrackFailures?: PlaybackTrackFailure[];
  };
  generation: number;
  seekSerial?: number;
  status: "idle" | "resolving" | "buffering" | "playing" | "paused" | "ended" | "failed";
  trackId: string | null;
  entryId?: string | null;
  transition?: PlaybackTransition | null;
  pendingSelectionTrackId?: string | null;
  track: (Track & { artworkFilePath?: string }) | null;
  candidate: Candidate | null;
  queue: Track[];
  queueRevision?: number;
  /** Global index of the first row in `queue`. */
  queueOffset?: number;
  /** Total logical queue size; `queue` may contain only a bounded page. */
  queueTotal?: number;
  queueLimit?: number;
  queueHasMore?: boolean;
  queueEntryIds?: string[];
  queueLoudnessContexts?: Record<string, LoudnessResourceIdentity>;
  /** Occurrences added with Play next / Add to queue ("Next up"). */
  queueUserQueuedEntryIds?: string[];
  /** Name of the list that started playback, when known. */
  queueContextName?: string | null;
  /** Playlist entry the current occurrence was started from (entry notes follow its occurrence id). */
  queueSource?: { playlistId: string; occurrenceId: string } | null;
  /** A recent context replacement that dropped several upcoming tracks. */
  queueUndo?: { token: string; droppedCount?: number; addedCount?: number; contextName?: string | null } | null;
  currentIndex: number;
  /** Also true while loading; `playWhenReady` tells that from a pause. */
  paused: boolean;
  playWhenReady?: boolean;
  position: number;
  duration: number;
  volume: number;
  canSeek: boolean;
  canVolume: boolean;
  shuffle: boolean;
  repeat: "off" | "all" | "one" | string;
  playerMessage: string;
  quality: { analysisSourceId?: string; provider?: string; musicVideoDurationSeconds?: number; matching?: Preview["matching"]; formatId?: string; mimeType?: string; formatHasVideo?: boolean; expectedContentLength?: number; assetId?: string; codec?: string; bitrateKbps?: number; sampleRate?: number; channels?: number; bitDepth?: number; bitrateOrigin?: string; lossless?: boolean; qualityNote?: string | null; sourceKind?: string; label?: string; approximateExcerpt?: ApproximateExcerptProvenance; libraryCopy?: LibraryCopyInfo };
  chapter?: { title: string; startSeconds: number; endSeconds?: number } | null;
  radioNowPlaying?: { id?: string; title: string; artist: string; stationName: string; occurrenceId?: string | null; track?: Track | null; metadata?: Record<string, unknown> | null } | null;
  radioHistory?: { id: string; track: Track; playedAt: string; stationName: string }[];
  radioQueueHistory?: { id: string; occurrenceId: string; sessionId: string; stationId: string; track: Track; playedAt: string; stationName: string }[];
  radioSessionId?: string | null;
  radioOccurrenceId?: string | null;
  /** Only while the setting is on and the song on screen was recognized. */
  radioLyrics?: import("./radio-lyrics").RadioLyrics | null;
}
export interface LiveBpmEstimate {
  /** False for an abstaining grid with fallback BPM. Absent on older engines. */
  modelGrid?: boolean;
  trailingGrid?: boolean;
  radioBeatEpoch?: number;
  windowEndSeconds?: number | null;
  generation: number;
  seekSerial: number;
  trackId: string;
  bpm: number;
  confidence: number;
  relatedTempoAlternativeBpm?: number | null;
  windowSeconds: number;
  /** Ms between the most recent beat and the end of the analysed window (add output latency). */
  lastBeatAgoMs?: number | null;
  /** 0..1 concentration of onsets at one beat phase; low for speech/tempo change. */
  beatPhaseConfidence?: number | null;
}
export interface LiveKeyEstimate {
  generation: number;
  seekSerial: number;
  trackId: string;
  key: string;
  /** LibKeyFinder profile fit, not a calibrated probability. */
  profileFit: number;
  profileMargin: number;
  windowSeconds: number;
}
export interface LivePlaybackEstimates {
  beatGrid?: import("./stream-grid").StreamGridAnalysis["beatGrid"];
  /** The detection mode `beatGrid` is final for; absent while a better one is on its way. */
  beatGridFor?: "off" | "light" | "balanced" | "accurate";
  beatSilent?: boolean;
  bpm?: LiveBpmEstimate | null;
  key?: LiveKeyEstimate | null;
}
/** Best extracted candidate held back only by metadata differences. */
export interface PlayAnywayOffer {
  provider: string;
  candidateId: string;
  url: string;
  title: string;
  uploader?: string | null;
  durationSeconds?: number | null;
  reasons?: string[];
  /** How the offered upload differs, as far as its source says. */
  performer?: string | null;
  album?: string | null;
  /** Year of release ("released 1978"), not of the recording. */
  releasedYear?: string | null;
  reasonKind?: "otherRecordingSamePerformer" | null;
}
export interface NativePlaybackFailure {
  trackId: string | null;
  provider?: string | null;
  providerId?: string | null;
  title: string;
  artist: string;
  reason: string;
  /** Backend verdict: an outdated yt-dlp is the likely cause. */
  needsYtDlpUpdate?: boolean;
  terminalMessage?: string;
  aiMatchingUnavailable?: boolean;
  missingDownloadWithoutVerifiedSource?: boolean;
  playAnyway?: PlayAnywayOffer | null;
  /** Only unsure playlists or videos of its album were found: the user can choose one. */
  albumSources?: boolean;
}
/** Ephemeral bounded failure history; entryId identifies duplicate queue occurrences. */
export interface PlaybackTrackFailure extends NativePlaybackFailure {
  queueRevision: string | number;
  generation: number;
  operationId: string | null;
  entryId: string;
  outcome: "skipped" | "queue_exhausted";
  category: "no_playable_match" | "no_audio_results" | "recording_identity_unverified" | "source_identity_mismatch" | "unsupported_audio_stream" | "failed_with_reason";
  version?: string | null;
}
export interface AudioFormat {
  id: string;
  codec: string;
  extension: string;
  bitrate?: number | null;
  sampleRate?: number | null;
  bitDepth?: number | null;
  channels?: number | null;
  sizeBytes?: number | null;
  lossless: boolean;
}
export interface Chapter { id: string; title: string; startTime: number; endTime: number; confidence: string; suggestedTrack?: Track | null; suggestionConfidence?: string | null; }
export interface Candidate {
  sourceMetadata?: Record<string, unknown> | null;
  chapters?: Chapter[] | null;
  id: string;
  provider: string;
  url: string;
  title: string;
  uploader?: string | null;
  durationSeconds?: number | null;
  artworkUrl?: string | null;
  formats: AudioFormat[];
  permission: string;
  confidence: string;
  score: number;
  reasons: string[];
  official: boolean;
  source?: {
    kind: "soulseek";
    username: string;
    filename: string;
    size_bytes: number;
    bitrate_kbps?: number | null;
    search_id?: string | null;
    batch_id?: string | null;
    transfer_id?: string | null;
  } | null;
}
export interface DownloadRequest {
  chapterIds?: string[] | null;
  playlistContext?: PlaylistContext | null;
  track: Track;
  candidate: Candidate;
  formatId: string | null;
  outputProfile: string;
}
export interface DownloadJob {
  soulseek?: {
    bytesReceived: number;
    lastProgressAt?: string | null;
    speedBytesPerSecond: number;
    queuePosition?: number | null;
    queueCheckedAt?: string | null;
    queueError?: string | null;
    attempts: number;
    nextAttemptAt?: string | null;
    daemonState: string;
  } | null;
  chapterIds?: string[] | null;
  downloadLayout?: DownloadLayout;
  playlistContext?: PlaylistContext | null;
  id: string;
  track: Track;
  candidate: Candidate;
  state: string;
  progress: number;
  error?: string | null;
  outputPath?: string | null;
  /** The name the host gives the download; never blank. */
  title?: string;
  /** The paired device that asked a server to run this download. */
  requestedBy?: string;
  /** Where the job was queued, as recorded when it was queued ("server" or "device"). */
  destination?: "server" | "device" | null;
  /** The host the job ran on, and the server's name when it was queued on a server. */
  host?: string | null;
  server?: string | null;
  /** How the library handoff (Lidarr, Jellyfin) of a finished download stands. */
  import?: { status: "imported" | "failed" | "running" | "pending"; message?: string | null; jellyfinVerified?: boolean };
  /** A finished download whose file is no longer on disk. */
  fileMissing?: boolean;
  createdAt: string;
  outputProfile: string;
  formatId?: string | null;
}
export type DownloadLayout = "flat" | "artistAlbum" | "playlist" | "lidarrJellyfin";
export interface PlaylistContext {
  id: string;
  name: string;
}
export interface Collection {
  canUndoGuestRemoval?: boolean;
  id: string;
  name: string;
  trackCount: number;
  sourceProvider?: string;
}
export interface PlaylistMirrorOptions {
  included: boolean;
  includeDjXml?: boolean;
  includeMediaLinks: boolean | null;
  includeYtdlpSearch: boolean | null;
}
export interface PlaylistMirrorOptionsView {
  collectionId: string;
  options: PlaylistMirrorOptions;
  effective: { included: boolean; includeDjXml?: boolean; includeMediaLinks: boolean; includeYtdlpSearch: boolean };
  defaults: { includeMediaLinks: boolean; includeYtdlpSearch: boolean };
  globallyEnabled: boolean;
}
export interface FlexibleMatching {
  version: 1;
  allowOtherReleases: boolean;
  allowOtherPerformances: boolean;
  allowOtherMixes: boolean;
  allowOtherArtists: boolean;
  /** Legacy toggle retained for persisted settings; gates duration limits. */
  allowDifferentLengths: boolean;
  /** Whether a missing duration can satisfy Flexible matching's length check. */
  allowUnknownLength?: boolean;
  /** Maximum accepted candidate duration below the request, in seconds. */
  maxShorterBySeconds?: number;
  /** Maximum accepted candidate duration above the request, in seconds. */
  maxLongerBySeconds?: number;
}
export const DEFAULT_FLEXIBLE_MATCHING: FlexibleMatching = { version: 1, allowOtherReleases: true, allowOtherPerformances: false, allowOtherMixes: false, allowOtherArtists: false, allowDifferentLengths: false, allowUnknownLength: false, maxShorterBySeconds: 30, maxLongerBySeconds: 30 };
export interface PlaybackTransition { fromEntryId: string; toEntryId: string; progress: number }
export type ArtistLinkingPreset = "strict" | "balanced" | "relaxed";
export interface ArtistLinkingSettings {
  preset: ArtistLinkingPreset;
  minSharedReleases?: number | null;
  minSharedTracks?: number | null;
  allowUniqueName?: boolean | null;
  distinctiveMinWords?: number | null;
  distinctiveMinLetters?: number | null;
  autoUnlinkOnContradiction?: boolean | null;
}
/** When AI may be asked; whatever is chosen, it is asked when the rules have refused everything. */
export type AiMatchingAsk = "asNeeded" | "afterSeconds" | "onlyWhenNothingMatches";
/** "Use AI to help find songs". `askAfterSeconds` counts with `afterSeconds` only. */
export interface AiMatching { enabled: boolean; ask: AiMatchingAsk; askAfterSeconds: number; playAfterSeconds: number }

export interface Settings {
  musicDirectory: string;
  autoPreview: boolean;
  playRadioOnClick?: boolean;
  playbackDiagnosticsEnabled?: boolean;
  liveBpmEnabled?: boolean;
  liveKeyEnabled?: boolean;
  /** Kept per device; accurate on computers and balanced on phones by default. */
  beatDetectionMode?: "off" | "light" | "balanced" | "accurate";
  analyzeStreamsAhead?: boolean;
  radioBeatDelaySeconds?: 0 | 5 | 10;
  radioCheckSeconds?: 8 | 15 | 30;
  recognitionPauseMinutes?: 1 | 5 | 15 | 30;
  radioLyricsTiming?: boolean;
  matchingLevel?: "exact" | "balanced" | "flexible";
  flexibleMatching?: FlexibleMatching;
  ifExactRecordingNotFound?: "play" | "offer";
  flexibleMatchingNoticePending?: boolean;
  /** Kept per device: neither synced nor backed up. */
  aiMatching?: AiMatching;
  crossfadeEnabled?: boolean;
  softNextEnabled?: boolean;
  softTrackSelectionEnabled?: boolean;
  crossfadeSeconds?: number;
  fadeOnPause?: boolean;
  fadePauseSeconds?: number;
  downloadAudioVerificationEnabled?: boolean;
  embedLyricsOnDownload?: boolean;
  downloadLayout?: DownloadLayout;
  streamingQuality?: "best" | "losslessMax" | "high" | "dataSaver";
  streamingQualityMobile?: "best" | "losslessMax" | "high" | "dataSaver" | null;
  streamingQualityFallback?: "allowLower" | "skip";
  hiResCap?: "none" | "hires96" | "cd";
  playlistSnapshotHistory?: boolean;
  playlistSnapshotKeep?: number;
  pauseOnSourceOpen?: boolean;
  sourceOpenAtPosition?: boolean;
  /** Saved Now Playing display presets, JSON text (see lib/np-display.ts); synced between linked devices. */
  npDisplayPresets?: string;
  previewDelayMs: number;
  playbackStartupTimeoutSeconds?: 20 | 30 | 45;
  /** Finished downloads leave the Downloads list after this many days (0 = never). */
  downloadClearFinishedDays?: 0 | 1 | 7 | 30;
  theme: string;
  showProviderCounts?: boolean;
  hideLibraryDuplicates?: boolean;
  searchSuggestionsEnabled?: boolean;
  showLibraryCatalogFilter?: boolean;
  markMissingDownloads?: boolean;
  markUnplayableRadioSongs?: boolean;
  groupUnspecifiedReleaseTypes?: boolean;
  /** Preferred artist biography sources, first with text wins. */
  artistBiographySourceOrder?: string[];
  /** Preferred artist photo sources, first with a photo wins. */
  artistImageSourceOrder?: string[];
  ytDlpPath: string;
  ffmpegPath: string;
  ffprobePath: string;
  jsRuntimePath: string;
  preferredDownloadSource?: string;
  preferredStreamingSource?: string; overridePlaylistTrackUrls?: boolean;
  streamingFallbackEnabled?: boolean;
  streamingFallbackDelayMs?: number;
  streamingFallbackSources?: string[];
  streamingFallbackPolicyVersion?: number;
  bandcampFallbackEnabled?: boolean;
  monochromeLosslessEnabled?: boolean;
  /** Device buffer policy; Automatic enlarges it for network/virtual sinks. */
  outputBuffer?: "automatic" | "low" | "large";
  backgroundSourcePreparation?: boolean;
  albumYoutubeMusicLinking?: boolean;
  /** Allowed length difference between a YouTube playlist and its album. */
  albumPlaylistLengths?: "strict" | "normal" | "loose";
  preferLibraryCopy?: boolean;
  libraryCopyQuality?: "any" | "preferLossless" | "losslessOnly";
  downloadFallbackEnabled?: boolean;
  downloadFallbackSources?: string[];
  downloadFallbackAllowLossy?: boolean;
  soulseekWaitForSource?: boolean;
  autoPickDownloadSource?: boolean;
  soulseekLosslessUpgrades?: boolean;
  playlistDirectories?: string[];
  playlistMirroringEnabled?: boolean;
  djXmlTargetMusicRoot?: string;
  compactPlaybackBar?: boolean;
  /** Closing the desktop window leaves playing music going. */
  keepPlayingWhenClosed?: boolean;
  /** Android: id of the granted folder that receives copies of the managed playlist files. */
  playlistFolderId?: string;
  compactPlaybackBarVersion?: number;
  artistLinking?: ArtistLinkingSettings;
}
export interface Dependency {
  name: string;
  available: boolean;
  version?: string | null;
  message: string;
}
export interface LocalAsset {
  id: string;
  recordingId: string;
  path: string;
  hash: string;
  sourceCodec: string;
  finalCodec: string;
  sourceBitrate?: number | null;
  finalBitrate?: number | null;
  sampleRate?: number | null;
  channels?: number | null;
  bitDepth?: number | null;
  durationSeconds?: number | null;
  sizeBytes?: number | null;
  bitrateOrigin?: string | null;
  processing: string;
  track: Track;
}
export type TrackInfoFile = LocalAsset & { presence: "present" | "missing" | "unverified" };

export interface ChartMembership {
  provider: string;
  title: string;
  sourceUrl: string;
  rank: number | null;
  fetchedAt: string;
}

/** The owner's own copy playing in place of a stream or video (playback quality.libraryCopy). */
export type LibraryCopyInfo = {
  kind: "local" | "jellyfin" | "subsonic";
  provider?: string;
  trackId?: string;
  originalTrackId?: string;
  evidence?: "isrc" | "mbid" | "exactPolicy";
  codec?: string | null;
  lossless?: boolean | null;
  text?: string;
  canPlayOriginal?: boolean;
};
