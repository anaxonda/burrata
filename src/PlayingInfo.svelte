<script module lang="ts">
  import type { MenuIconName } from "./lib/menu-icon";
  export type TrackMenuItem = { id: string; icon: MenuIconName; label: string; disabled?: boolean; onSelect: () => void };
</script>

<script lang="ts">
  import ChapterLink from "./ChapterLink.svelte";
  import { chapterOrigin } from "./lib/chapter-origin";
  import { matchedByAi } from "./lib/ai-matching";
  import { limitToGuest } from "./lib/guest-track-actions";
  import { webDevice } from "./lib/web-device.svelte";
  import { copyText } from "./lib/copy-text";
  import HeartIcon from "./HeartIcon.svelte";
  import ArtworkImage from "./ArtworkImage.svelte";
  import VideoDescriptionFold from "./VideoDescriptionFold.svelte";
  import { existingYoutubeDescription, validYoutubeDescriptionId } from "./lib/youtube-description";
  import { getContext, onMount, untrack } from "svelte";
  import { TRACK_BOOKMARKS, type TrackBookmarksContext } from "./lib/track-bookmark-context";
  import { SOURCE_OPENER, type SourceOpener } from "./lib/source-opening";
  import { pairLabel, type TempoPair, liveBpmLabel, bpmAlternativeHint, bpmNumber } from "./lib/live-bpm";
  import { retimedBpm } from "./lib/beat-correction";
  import { classicalTrackDisplay, displayAlbum, trackDisplayVersion } from "./lib/track-display";
  import { metadataCount } from "./lib/provider-counts";
  import { call, supports } from "./lib/api";
  import PlaybackQuality from "./PlaybackQuality.svelte";
  import ArtistInformation from "./ArtistInformation.svelte";
  import { artistIsOnlyChannel } from "./lib/channel-artist";
  import { cleanErrorText } from "./lib/not-shared";
  import ArtistCreditEditor, { type ArtistCreditDraft } from "./ArtistCreditEditor.svelte";
  import RecordingInformation from "./RecordingInformation.svelte";
  import type {RecordingInformationResult, RecordingReleaseInfo} from "./lib/recording-information";
  import type {ArtistProfile, ArtistRef} from "./lib/artist-types";
  import TrackFiles from "./TrackFiles.svelte";
  import PlayingTrackDetections from "./PlayingTrackDetections.svelte";
  import type { PlayingTrackDetectionView } from "./lib/playing-track-detection";
  import { detectedObservationTrack } from "./lib/detected-track";
import { trackSource } from "./lib/source-link";
import { playingSourceNote } from "./lib/playing-source";
  import MenuIcon from "./MenuIcon.svelte";
  import ActionMenu from "./ActionMenu.svelte";
  import type { MenuAnchorRect } from "./lib/menu-geometry";
  import { albumSource as albumSourceOf, albumSourceOrigin, albumSourceText } from "./lib/album-source";
  import PlaylistOriginLine from "./PlaylistOriginLine.svelte";
  import type { PlaylistOrigin, PlaylistOriginTarget } from "./lib/playlist-origin";
  import type { Track, Candidate, LocalAsset, LiveBpmEstimate, LiveKeyEstimate, LibraryCopyInfo } from "./lib/types";
  import { escapeLayer } from "./lib/dismiss";
  import type { TrackLibrarySummary } from "./lib/track-library-summary";
  import { albumLoudnessText, loudnessMeasurementSourceLabel, streamLoudnessText, type LoudnessAnalysisJobStatus, type LoudnessPlaybackStatus } from "./lib/loudness-normalization";

  function estimateNote(track: Track, field: "bpm" | "key"): string {
    const provenance = (track.provenance ?? {}) as Record<string, unknown>;
    if ((provenance.manualFields as Record<string, unknown> | undefined)?.[field] === true) return "";
    const analysis = provenance[field === "bpm" ? "bpmAnalysis" : "keyAnalysis"] as Record<string, unknown> | undefined;
    if (!analysis || typeof analysis !== "object") return "";
    const value = field === "bpm" ? analysis.bpm ?? analysis.estimatedBpm : analysis.key ?? analysis.estimatedKey ?? analysis.wholeTrackKey;
    const matches = field === "bpm" ? typeof value === "number" && track.bpm != null && Math.abs(value - track.bpm) <= 0.1
      : typeof value === "string" && track.key != null && value.trim().toLowerCase() === track.key.trim().toLowerCase();
    if (!matches || /failed|error|unavailable|no[_ -](?:confident[_ -])?estimate/i.test(String(analysis.status ?? ""))) return "";
    return ` · estimated${!pair && field === "bpm" && typeof analysis.relatedTempoAlternativeBpm === "number" ? ` · alternative ${bpmNumber(analysis.relatedTempoAlternativeBpm, true)} BPM` : ""}`;
  }

  let {
    track,
    candidate,
    musicVideoVersion,
    playlistOrigin = null,
    onOpenPlaylistOrigin,
    artworkFailed = false,
    artworkDisplayUrl,
    fallbackArtworkUrl = null,
    onArtworkError,
    onClose,
    onArtist,
    onArtistRef,
    onArtistName,
    onAiTextSetting,
    loadArtist,
    loadRecording,
    onChooseSource,
    onRejectMatch,
    contextLookupConfigured = false,
    contextLookupRevision = 0,
    contextTargets = undefined,
    onRecordingRelease,
    onAlbum,
    onDownload,
    onUpgrade = onDownload,
    asset = null,
    streamQuality = null,
    libraryCopy = null,
    onPlayOriginal,
    availableFiles = [],
    verifyFilePresence = false,
    onLocateFile,
    onRedownloadFile,
    onRemoveFileRecord,
    preferredAssetId = asset?.id ?? null,
    onPreferredFile,
    onPlaylist,
    onRadio,
    radioBusy = false,
    docked = false,
    current = true,
    activeChapter = "",
    onPlay,
    onMoreInfo,
    onLiveVersions,
    onOpenMpv, onIdentifyRadio, onCancelIdentifyRadio, identifyingRadio = false, identifyProgress = 0,
    onFavorite,
    favorite = track.favorite,
    panelWidth = 340,
    onPanelWidthChange,
    stationName = "",
    stationUrl: suppliedStationUrl = "",
    liveBpm = null,
    correctedBpm = null, pair = null, livePair = null, onUseTempo,
    liveKey = null,
    liveBpmStatus,
    liveKeyStatus = undefined,
    liveBpmStatusReason = null,
    lastLiveBpm = null, lastLiveKey = null,
    detect,
    analysisEstimate = null,
    analysisStatus = "",
    playbackSettings = true,
    loudnessStatus = null, loudnessMode = null, loudnessAnalysisJob = null, pendingLoudnessAnalysisCount = 0, loudnessAnalysisMessage = "",
    trackLibrarySummary = null, trackLibrarySummaryLoading = false, trackLibrarySummaryRequested = false,
    onHistoryOccurrence, onPlaylistMembership, onSaveLibraryArtistCredits,
    trackDetectionView = null, trackDetectionStatus = "", trackDetectionDisabledReason = "",
    trackDetectionAvailable = false, onTrackDetectionToggle, onTrackDetectionSeek, onTrackDetectionOpen, onTrackDetectionAddToPlaylist, onTrackDetectionsAddToPlaylist,
    trackDetectionMarkersEnabled = false, onTrackDetectionMarkersToggle,
    trackDetectionKeepEnabledForQueue = false, onTrackDetectionKeepEnabledForQueueToggle,
    onAnalyzeLoudness, onCancelLoudnessAnalysis, onRetryLoudnessAnalysis, onMenuItems,
  }: {
    track: Track;
    candidate?: Candidate | null;
    playlistOrigin?: PlaylistOrigin | null;
    onOpenPlaylistOrigin?: (target: PlaylistOriginTarget) => void;
    musicVideoVersion?: string;
    artworkFailed?: boolean;
    artworkDisplayUrl?: string;
    /** The cover the player looked up, for a song without a working one of its own. */
    fallbackArtworkUrl?: string | null;
    onArtworkError?: (track: Track, failedUrl: string) => void;
    onClose: () => void;
    onArtist: () => void;
    onArtistRef?: (artist: ArtistRef) => void;
    onArtistName?: (name: string) => void;
    onAiTextSetting?: () => void;
    loadArtist?: (track: Track) => Promise<ArtistProfile | null>;
    loadRecording?: (track: Track) => Promise<RecordingInformationResult>;
    onChooseSource?: (track: Track) => void;
    /** "Not the right song" for what the AI or the album found; absent when it cannot be changed here. */
    onRejectMatch?: () => Promise<void> | void;
    contextLookupConfigured?: boolean;
    contextLookupRevision?: number;
    contextTargets?: { track: Track; label: string; targetKind: "song" | "concert" | "set" }[];
    onRecordingRelease?: (release:RecordingReleaseInfo, artist:ArtistRef|null) => void;
    onAlbum?: () => void;
    onDownload: () => void;
    onUpgrade?: () => void;
    asset?: LocalAsset | null;
    streamQuality?: { codec?: string; bitrateKbps?: number; bitrateOrigin?: string; sampleRate?: number; channels?: number; bitDepth?: number; qualityNote?: string | null; live?: boolean } | null;
    libraryCopy?: LibraryCopyInfo | null;
    onPlayOriginal?: () => void;
    availableFiles?: LocalAsset[];
    verifyFilePresence?: boolean;
    onLocateFile?: (assetId: string) => void;
    onRedownloadFile?: () => void;
    onRemoveFileRecord?: (assetId: string) => void;
    preferredAssetId?: string | null;
    onPreferredFile?: (assetId: string) => void;
    onPlaylist: () => void;
    onTrackDetectionOpen?: (track: Track) => void;
    onTrackDetectionAddToPlaylist?: (track: Track) => void;
    onTrackDetectionsAddToPlaylist?: (tracks: Track[]) => void;
    onRadio?: () => void;
    radioBusy?: boolean;
    docked?: boolean;
    /** False when the shown track is not the one in the player. */
    current?: boolean;
    activeChapter?: string;
    onPlay?: () => void;
    onMoreInfo?: () => void;
    onLiveVersions?: () => void;
    onOpenMpv?: () => void; onIdentifyRadio?: () => void; onCancelIdentifyRadio?: () => void; identifyingRadio?: boolean; identifyProgress?: number;
    onFavorite?: () => void;
    favorite?: boolean;
    panelWidth?: number;
    onPanelWidthChange?: (width: number) => void;
    stationName?: string;
    stationUrl?: string;
    liveBpm?: LiveBpmEstimate | null;
    /** Tempo after a tapped beat correction changed the beat level; printed BPM follows it. */
    correctedBpm?: number | null;
    pair?: TempoPair | null;
    livePair?: TempoPair | null;
    onUseTempo?: () => void;
    liveKey?: LiveKeyEstimate | null;
    liveBpmStatus?: "disabled" | "unsupported" | "paused" | "warming" | "estimating" | "insufficient" | "unavailable" | "waiting";
    liveBpmStatusReason?: string | null;
    /** Key analysis has its own switch; falls back to the BPM status. */
    liveKeyStatus?: "disabled" | "unsupported" | "paused" | "warming" | "estimating" | "insufficient" | "unavailable" | "waiting";
    lastLiveBpm?: { value: number; measuredAt: string; positionSeconds: number } | null;
    lastLiveKey?: { value: string; measuredAt: string; positionSeconds: number } | null;
    detect?: { run: () => void; status: string };
    analysisEstimate?: { bpm?: { bpm: number } | null; key?: { key: string } | null } | null;
    analysisStatus?: string;
    /** This user has the Settings → Playback page; without it, do not point them there. */
    playbackSettings?: boolean;
    loudnessStatus?: LoudnessPlaybackStatus | null;
    loudnessMode?: "off" | "track" | "album" | null;
    loudnessAnalysisJob?: LoudnessAnalysisJobStatus | null;
    pendingLoudnessAnalysisCount?: number;
    loudnessAnalysisMessage?: string;
    trackLibrarySummary?: TrackLibrarySummary | null;
    trackLibrarySummaryLoading?: boolean;
    trackLibrarySummaryRequested?: boolean;
    onSaveLibraryArtistCredits?: (track: Track, credits: ArtistCreditDraft[]) => Promise<void>;
    onHistoryOccurrence?: (sessionId: string) => void;
    onPlaylistMembership?: (playlistId: string, trackId: string) => void;
    trackDetectionView?: PlayingTrackDetectionView | null;
    trackDetectionStatus?: string;
    trackDetectionDisabledReason?: string;
    trackDetectionAvailable?: boolean;
    onTrackDetectionToggle?: (enabled: boolean) => void;
    trackDetectionKeepEnabledForQueue?: boolean;
    onTrackDetectionKeepEnabledForQueueToggle?: (enabled: boolean) => void;
    trackDetectionMarkersEnabled?: boolean;
    onTrackDetectionMarkersToggle?: (enabled: boolean) => void;
    onTrackDetectionSeek?: (seconds: number) => void;
    /** Phone: the player's menu lists these instead of a second menu here. Null when this panel closes. */
    onMenuItems?: (items: TrackMenuItem[] | null) => void;
    onAnalyzeLoudness?: () => void;
    onCancelLoudnessAnalysis?: () => void;
    onRetryLoudnessAnalysis?: () => void;
  } = $props();
  /** A browser guest is offered the same actions here as in the song's menu: one rule for both. */
  const offered = $derived.by(() => {
    const all = { like: () => {}, play: () => {}, mpv: () => {}, moreInfo: () => {}, playlist: () => {}, radio: () => {}, download: () => {} };
    return webDevice.active?.guest ? limitToGuest(all, webDevice.allowed) : all;
  });
  const showFile = $derived(Boolean(track.localPath && !webDevice.active?.guest && supports("open_in_file_manager")));
  const canIdentify = $derived(Boolean(onIdentifyRadio && !webDevice.active?.guest));
  const trackMenu = $derived.by((): TrackMenuItem[] => {
    const items: TrackMenuItem[] = [];
    const add = (show: unknown, item: TrackMenuItem) => { if (show) items.push(item); };
    add(onRadio && offered.radio, { id: "songRadio", icon: "radio", label: radioBusy ? "Finding radio…" : "Start song radio", disabled: radioBusy, onSelect: () => onRadio?.() });
    add(onLiveVersions && offered.moreInfo, { id: "liveVersions", icon: "album", label: "Find live versions", onSelect: () => onLiveVersions?.() });
    add(canIdentify && !identifyingRadio, { id: "identifySong", icon: "search", label: "Identify song", onSelect: () => onIdentifyRadio?.() });
    add(onMoreInfo && offered.moreInfo, { id: "moreInfo", icon: "info", label: "Search for more info", onSelect: () => onMoreInfo?.() });
    add(onOpenMpv && offered.mpv, { id: "openMpv", icon: "external", label: "Open in mpv", onSelect: () => onOpenMpv?.() });
    add(showFile, { id: "showFile", icon: "folder-open", label: "Show local file", onSelect: () => void call("open_in_file_manager", { path: track.localPath }) });
    add(offered.download, { id: "downloadTrack", icon: "download", label: "Download", onSelect: () => onDownload() });
    return items;
  });
  $effect(() => {
    const report = onMenuItems, items = trackMenu;
    if (!report) return;
    untrack(() => report(items));
    return () => untrack(() => report(null));
  });
  const hasMore = $derived(!onMenuItems && trackMenu.length > 0);
  let actionMenu = $state.raw<{ trackId: string; anchor: MenuAnchorRect | null } | null>(null);
  $effect(() => {
    if (actionMenu && (actionMenu.trackId !== track.id || !hasMore)) actionMenu = null;
  });
  function openActions(button: HTMLButtonElement) {
    actionMenu = { trackId: track.id, anchor: window.innerWidth < 600 ? null : button.getBoundingClientRect() };
  }
  function runAction(action?: () => void) {
    if (actionMenu?.trackId !== track.id) return;
    actionMenu = null;
    action?.();
  }
  const bookmarksContext = getContext<TrackBookmarksContext | undefined>(TRACK_BOOKMARKS);
  let bookmarkCount = $state(0);
  $effect(() => {
    const subject = track;
    if (!bookmarksContext || !subject || subject.provider === "radio") { bookmarkCount = 0; return; }
    let current = true;
    void bookmarksContext.count(subject).then(count => { if (current) bookmarkCount = count; }).catch(() => {});
    return () => { current = false; };
  });

  function loudnessStatusText(): string {
    if (!loudnessStatus) return "Playback status is unavailable for this recording.";
    if (loudnessStatus.mode === "off" || loudnessStatus.status === "off") return "Off · playback levels are unchanged.";
    if (loudnessStatus.status === "unavailable") return loudnessStatus.reason || "No trusted loudness measurement is available.";
    const source = loudnessMeasurementSourceLabel(loudnessStatus.measurementSource);
    const gain = Number.isFinite(loudnessStatus.appliedGainDb) ? `${loudnessStatus.appliedGainDb > 0 ? "+" : ""}${loudnessStatus.appliedGainDb.toFixed(1)} dB` : "0.0 dB";
    return `${loudnessStatus.status === "album_fallback_track" ? "Track fallback" : "Applied"} · ${gain} · ${source}${loudnessStatus.reason ? ` · ${loudnessStatus.reason}` : ""}`;
  }

  function analysisStatusText(): string {
    const status = analysisStatus.trim().toLowerCase();
    if (!status) return "";
    if (/failed|error|unavailable|unsupported|could not/.test(status)) return "Audio analysis is unavailable for this source.";
    if (/\b(?:queued|running|analyzing|analysing|starting|checking)\b/.test(status)) return "Analyzing this audio for BPM and key…";
    if (/complete|finished|cached|done/.test(status)) return "No estimate was detected for this audio.";
    if (/paused|disabled|background analysis is off/.test(status)) return "Not analyzed.";
    return "Audio analysis status: " + analysisStatus.trim().slice(0, 120);
  }

  const sourceOpener = getContext<SourceOpener | undefined>(SOURCE_OPENER);
  let sourceOpenError = $state("");
  // A song that plays from its album's YouTube playlist or full-album video.
  const origin = $derived(chapterOrigin(track));
  const albumSource = $derived(albumSourceOf(candidate));
  const albumSourceTarget = $derived(albumSourceOrigin(albumSource)?.target);
  // Who found an upload that nobody verified; both have one row and one way to refuse it.
  const aiDownload = $derived((track.provenance as Record<string, unknown> | undefined)?.aiMatched === true);
  const unverifiedBy = $derived(albumSource ? "album" : aiDownload || matchedByAi(candidate) ? "AI" : null);
  let refusingSource = $state(false);
  async function refuseSource() {
    if (!onRejectMatch || refusingSource) return;
    refusingSource = true; sourceOpenError = "";
    try { await onRejectMatch(); }
    catch (error) { sourceOpenError = cleanErrorText(error instanceof Error ? error.message : String(error)); }
    finally { refusingSource = false; }
  }
  let sourceCopyStatus = $state("");
  let sourceCopyGeneration = 0;
  function copyableSourceUrl(value: unknown): string {
    if (typeof value !== "string") return "";
    try {
      const url = new URL(value);
      if (url.protocol !== "https:" || url.username || url.password || !url.hostname.includes(".") ||
        /^(localhost|127\.|0\.|10\.|192\.168\.|169\.254\.)/.test(url.hostname) ||
        [".local", ".internal", ".localhost"].some(suffix => url.hostname.endsWith(suffix)) ||
        url.pathname.split("/").some(part => /^s-[A-Za-z0-9_-]+$/.test(part)) ||
        [...url.searchParams.keys()].some(key => /(?:token|signature|^sig$|secret|auth|credential|session|policy|expires|^key$|x-amz)/i.test(key))) return "";
      return url.href;
    } catch { return ""; }
  }
  async function copyAudioSource(url: string) {
    const generation = ++sourceCopyGeneration;
    const copiedTrackId = track.id;
    sourceCopyStatus = "";
    try {
      await copyText(url);
      if (generation === sourceCopyGeneration && copiedTrackId === track.id && [copyableSourceUrl(sourcePage?.url), copyableSourceUrl(candidate?.url)].includes(url)) sourceCopyStatus = "Source link copied.";
    } catch {
      if (generation === sourceCopyGeneration && copiedTrackId === track.id && [copyableSourceUrl(sourcePage?.url), copyableSourceUrl(candidate?.url)].includes(url)) sourceCopyStatus = "Could not copy the source link.";
    }
  }
  async function openSource(event: MouseEvent, url: string, metadata = false) {
    event.preventDefault();
    sourceOpenError = "";
    try {
      await (sourceOpener && !metadata ? sourceOpener(track, url) : call("open_external_url", { url }));
    } catch (error) {
      sourceOpenError = `Could not open the ${metadata ? "metadata" : "audio"} source: ${cleanErrorText(String(error))}`;
    }
  }
  const visibleTrackDetections = $derived.by(() => {
    const observations = trackDetectionView?.observations ?? [];
    const range = track.playbackRange;
    return range ? observations.filter(item => item.detectedAtSeconds >= range.startTime && item.detectedAtSeconds < range.endTime) : observations;
  });

  // An old record by what a collector calls it: label, number and side.
  const recordSide = $derived.by(() => {
    if (track.provider !== "archive78" || !track.album) return "";
    const side = (track.provenance as { record?: { side?: unknown } } | null)?.record?.side;
    return typeof side === "string" ? `${track.album}, side ${side}` : track.album;
  });
  const catalogProvider = $derived.by(() => {
    if (track.provider !== "catalog") return track.provider;
    const provenance = (track.provenance ?? {}) as Record<string, unknown>;
    return typeof provenance.catalogProvider === "string" ? provenance.catalogProvider : "";
  });
  function providerLabel(provider: string): string {
    return ({ musicbrainz: "MusicBrainz", discogs: "Discogs", deezer: "Deezer", itunes: "iTunes Search", spotify: "Spotify", youtube: "YouTube", soundcloud: "SoundCloud", bandcamp: "Bandcamp", beatport: "Beatport", traxsource: "Traxsource", lastfm: "Last.fm", monochrome: "Monochrome", soulseek: "Soulseek", slskd: "Soulseek", archive78: "78 rpm records" } as Record<string, string>)[provider] || provider;
  }
  let resizing = $state(false);
  function resizePanel(event: PointerEvent) {
    if (!docked || event.button !== 0) return;
    event.preventDefault();
    const startX = event.clientX;
    const startWidth = panelWidth;
    resizing = true;
    const move = (next: PointerEvent) => onPanelWidthChange?.(Math.max(280, Math.min(420, startWidth + startX - next.clientX)));
    const end = () => { resizing = false; window.removeEventListener("pointermove", move); window.removeEventListener("pointerup", end); };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", end, { once: true });
  }
  let failedCovers = $state<string[]>([]);
  let failedFor = "";
  const originalCoverUrl = $derived(track.artworkUrl || candidate?.artworkUrl || "");
  const classical = $derived(classicalTrackDisplay(track));
  const displayVersion = $derived(trackDisplayVersion(track));
  const ownCoverUrl = $derived(artworkDisplayUrl || (artworkFailed ? "" : originalCoverUrl));
  const coverUrl = $derived([ownCoverUrl, fallbackArtworkUrl].find(url => url && !failedCovers.includes(url)) ?? "");
  function safeHttpUrl(value: unknown): string {
    if (typeof value !== "string") return "";
    try {
      const url = new URL(value);
      return (url.protocol === "http:" || url.protocol === "https:") && !url.username && !url.password ? url.href : "";
    } catch { return ""; }
  }
  const radioLinks = $derived.by(() => {
    const provenance = track.provenance && typeof track.provenance === "object" ? track.provenance as Record<string, unknown> : {};
    const streamUrl = safeHttpUrl(provenance.radioStreamUrl);
    const isRadio = provenance.sourceKind === "radio" || Boolean(streamUrl);
    const stationUrl = isRadio
      ? safeHttpUrl(suppliedStationUrl)
        || safeHttpUrl(provenance.radioStationUrl)
        || safeHttpUrl(provenance.radioHomepageUrl)
        || safeHttpUrl(provenance.stationUrl)
        || safeHttpUrl(provenance.homepageUrl)
        || trackSource(track)?.url
        || ""
      : "";
    return { isRadio, stationUrl };
  });
  const displayedStationName = $derived.by(() => {
    const provenance = track.provenance && typeof track.provenance === "object" ? track.provenance as Record<string, unknown> : {};
    return stationName.trim() || (typeof provenance.radioStationName === "string" ? provenance.radioStationName : "") || track.title;
  });
  const originalSource = $derived(trackSource(track));
  const playingSource = $derived(playingSourceNote(track, candidate, streamQuality));
  const metadataPage = $derived(docked && !radioLinks.isRadio && originalSource?.label === providerLabel(catalogProvider)
    ? originalSource : null);
  const sourcePage = $derived.by(() => {
    if (radioLinks.isRadio) return radioLinks.stationUrl ? { url: radioLinks.stationUrl, label: displayedStationName } : null;
    return !candidate?.url && (!metadataPage || ["youtube", "soundcloud", "bandcamp"].includes(track.provider)) ? originalSource : null;
  });
  $effect(() => {
    const identity = JSON.stringify([track.id, sourcePage?.url ?? "", candidate?.url ?? ""]);
    void identity;
    sourceCopyGeneration++;
    sourceCopyStatus = "";
  });
  const views = $derived(metadataCount(track,candidate,["views", "viewCount", "view_count"]));
  const plays = $derived(metadataCount(track,candidate,["plays", "playCount", "play_count", "playcount"]));
  const formatCount = (value: number) => new Intl.NumberFormat().format(value);
  const currentLiveBpm = $derived(liveBpm?.trackId === track.id ? liveBpm : null);
  const tempoHint = $derived(livePair ? bpmAlternativeHint({ bpm: livePair.bpm, relatedTempoAlternativeBpm: livePair.other })
    : currentLiveBpm ? bpmAlternativeHint(currentLiveBpm) : null);
  /** Replaces the live key, which hears only a short window. */
  const wholeSongKey = $derived(track.key ? "" : analysisEstimate?.key?.key ?? "");
  const currentLiveKey = $derived(liveKey?.trackId === track.id ? liveKey : null);
  const currentLiveStatus = $derived(
    liveBpmStatus && (!liveBpm || liveBpm.trackId === track.id) && (!liveKey || liveKey.trackId === track.id)
      ? liveBpmStatus
      : undefined,
  );
  function liveKeyStatusText(): string {
    const status = liveKeyStatus ?? currentLiveStatus;
    if (!status || status === "disabled" || (liveKey && liveKey.trackId !== track.id)) return "";
    if (currentLiveBpm && !currentLiveKey) return "No confident key estimate yet";
    return ({
      unsupported: "Live key is unavailable for this audio route",
      paused: "Paused",
      warming: "Listening for audio…",
      estimating: "Estimating key…",
      insufficient: "No confident key estimate yet",
      unavailable: "Live key estimate temporarily unavailable",
      waiting: "Waiting for enough audio…",
    } as const)[status] ?? "";
  }
  function lastMeasurementText(measuredAt: string, positionSeconds: number): string {
    const date = new Date(measuredAt);
    const when = Number.isFinite(date.getTime())
      ? new Intl.DateTimeFormat(undefined, { dateStyle: "medium", timeStyle: "short" }).format(date)
      : "previously";
    const seconds = Math.max(0, Math.floor(Number.isFinite(positionSeconds) ? positionSeconds : 0));
    const position = seconds >= 3600
      ? `${Math.floor(seconds / 3600)}:${String(Math.floor(seconds % 3600 / 60)).padStart(2, "0")}:${String(seconds % 60).padStart(2, "0")}`
      : `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, "0")}`;
    return `Last measured ${when} · around ${position}`;
  }
  const acceptedLastLiveBpm = $derived(lastLiveBpm && Number.isFinite(lastLiveBpm.value) && lastLiveBpm.value > 0 ? lastLiveBpm : null);
  const acceptedLastLiveKey = $derived(lastLiveKey && typeof lastLiveKey.value === "string" && lastLiveKey.value.trim() ? lastLiveKey : null);
  const librarySummary = $derived(trackLibrarySummary?.trackId === track.id ? trackLibrarySummary : null);
  let editingArtistCreditsFor = $state<string | null>(null);
  function artistCreditDrafts(track: Track): ArtistCreditDraft[] {
    const provenance = (track.provenance ?? {}) as Record<string, unknown>;
    const raw = provenance.libraryArtistCredits ?? provenance.artistCredits;
    const credits = Array.isArray(raw) ? raw.slice(0, 32).flatMap((credit: unknown) => {
      if (typeof credit === "string" && credit.trim()) return [{ name: credit, role: "artist" }];
      if (!credit || typeof credit !== "object") return [];
      const { name, role } = credit as { name?: unknown; role?: unknown };
      if (typeof name !== "string" || !name.trim()) return [];
      return [{ name, role: typeof role === "string" && role.trim() ? role : "artist" }];
    }) : [];
    return credits.length ? credits : [{ name: track.artist, role: "artist" }];
  }
  const historyOccurrences = $derived.by(() => {
    if (!librarySummary) return [];
    if (librarySummary.playedOccurrences?.length) return librarySummary.playedOccurrences;
    return librarySummary.playedAt.map((playedAt, index) => ({ sessionId: "", playedAt, key: `legacy-${index}` }));
  });
  const playedAtLabel = (value: string) => {
    const date = new Date(value);
    return Number.isFinite(date.getTime())
      ? new Intl.DateTimeFormat(undefined, { dateStyle: "medium", timeStyle: "short" }).format(date)
      : value;
  };
  $effect(() => {
    if (failedFor !== ownCoverUrl) {
      failedFor = ownCoverUrl;
      failedCovers = [];
    }
  });

  function focusPanel(node: HTMLElement) {
    if (docked) return { destroy() {} };
    const previous = document.activeElement as HTMLElement | null;
    node.querySelector<HTMLButtonElement>(".close")?.focus();
    const releaseEscape = escapeLayer(() => node, () => onClose());
    return {
      destroy() {
        releaseEscape();
        if (previous?.isConnected) previous.focus();
      },
    };
  }
</script>

{#snippet tempo(single: string, shown: TempoPair | null = pair)}
  {#if shown && shown.bpm === pair?.bpm && shown.other === pair.other && onUseTempo && !webDevice.active?.guest}
    <span class="tempo-pair">{bpmNumber(shown.bpm)} / <button type="button" aria-label={`Use ${bpmNumber(shown.other)} BPM`} onclick={onUseTempo}>{bpmNumber(shown.other)} BPM</button></span>
  {:else if shown}<span class="tempo-pair">{pairLabel(shown)}</span>
  {:else}{single}{/if}
{/snippet}

<div class="playing-info-backdrop" class:docked class:resizing style={`--info-panel-width:${Math.max(280, Math.min(420, panelWidth))}px`} role="presentation" onclick={(event) => { if (!docked && event.target === event.currentTarget) onClose(); }}>
  <aside
    use:focusPanel
    class="playing-info"
    aria-label="Playing track information"
    tabindex="-1"
  >
    {#if docked}
    <!-- svelte-ignore a11y_no_noninteractive_tabindex, a11y_no_noninteractive_element_interactions (Focusable window splitter provides keyboard resizing.) -->
    <div tabindex="0" class="panel-resize" role="separator" aria-label="Resize information panel" aria-orientation="vertical" aria-valuemin="280" aria-valuemax="420" aria-valuenow={Math.max(280, Math.min(420, panelWidth))} onpointerdown={resizePanel} onkeydown={(event) => { if (event.key === "ArrowLeft") { event.preventDefault(); onPanelWidthChange?.(Math.min(420, panelWidth + 10)); } else if (event.key === "ArrowRight") { event.preventDefault(); onPanelWidthChange?.(Math.max(280, panelWidth - 10)); } }}></div>{/if}
    <header>
      <div>{#if current}<span class="eyebrow">NOW PLAYING</span>{/if}<strong>Track info</strong></div>
      <button class="close icon-button" aria-label="Close playing track information" onclick={onClose}>✕</button>
    </header>
    <div class="track-hero">
      {#if coverUrl}
        {#key coverUrl}<img src={coverUrl} alt={"Artwork for " + track.title} onerror={(event) => {
          if (!event.currentTarget.isConnected) return;
          const failed = coverUrl;
          failedCovers = [...failedCovers, failed];
          if (failed !== artworkDisplayUrl) onArtworkError?.(track, failed);
        }} />{/key}
      {:else}
        <div class="cover-placeholder" role="img" aria-label="No artwork available"><ArtworkImage urls={[]} generated={track} /></div>
      {/if}
      <div class="hero-copy">
        <!-- The docked desktop and phone Now Playing tabs replace the panel header. -->
        {#if hasMore || candidate?.provider || track.provider}
          <div class="track-source">
            {#if candidate?.provider || track.provider}<p class="eyebrow">{candidate?.provider ?? track.provider} audio</p>{/if}
            {#if hasMore}
              <button type="button" class="more-actions icon-button" aria-label="More track actions" title="More track actions"
                aria-haspopup="dialog" aria-expanded={actionMenu?.trackId === track.id}
                onclick={event => openActions(event.currentTarget)}><MenuIcon name="more" /></button>
            {/if}
          </div>
        {/if}
        <h2 title={track.title}>{activeChapter || classical?.movement || track.title}</h2>
        {#if !activeChapter && classical?.movement && classical.workTitle}<p class="track-version">{classical.workTitle}</p>{/if}
        {#if !activeChapter && displayVersion}<p class="track-version">{displayVersion}</p>{/if}
        {#if musicVideoVersion}<p class="track-version">{musicVideoVersion}</p>{/if}
      {#if track.artist}<button class="artist-link entity-link" onclick={onArtist}>{track.artist}</button>{:else}<p class="unknown-artist">Artist unknown</p>{/if}
        {#if origin ? origin.album : displayAlbum(track.album)}{#if onAlbum}<button class="album album-link entity-link" onclick={onAlbum}>{displayAlbum(track.album)}</button>{:else}<p class="album">{displayAlbum(track.album)}</p>{/if}{/if}
      {#if origin}<ChapterLink {origin} />{:else if activeChapter && !albumSource}<p class="chapter"><span>From</span><strong>{track.playbackRange?.parentTitle || track.title}</strong></p>{/if}
      </div>
    </div>
    {#if (onPlay && offered.play) || (onFavorite && offered.like) || offered.playlist}
      <div class="actions" role="group" aria-label="Track actions">
        {#if onPlay && offered.play}<button type="button" class="primary" onclick={onPlay}><MenuIcon name="play" />Play</button>{/if}
        {#if onFavorite && offered.like}
          <button type="button" class="favorite" aria-label={favorite ? "Remove from Liked Songs" : "Add to Liked Songs"}
            title={favorite ? "Remove from Liked Songs" : "Add to Liked Songs"} aria-pressed={favorite}
            onclick={onFavorite}><HeartIcon filled={favorite} /></button>
        {/if}
        {#if offered.playlist}<button type="button" class="playlist" onclick={onPlaylist}><MenuIcon name="playlist-add" />Add to playlist</button>{/if}
      </div>
    {/if}
    {#if canIdentify && identifyingRadio}
      <button type="button" class="identify-progress" disabled={!onCancelIdentifyRadio} onclick={onCancelIdentifyRadio}>
        {onCancelIdentifyRadio ? `Cancel capture · ${Math.floor(identifyProgress)} / 8 s` : "Identifying…"}
      </button>
    {/if}
    {#if playlistOrigin}<div class="info-origin"><PlaylistOriginLine origin={playlistOrigin} onOpen={onOpenPlaylistOrigin ? () => onOpenPlaylistOrigin(playlistOrigin.target) : undefined} /></div>{/if}

    {#if bookmarksContext && bookmarkCount}
      <section class="track-bookmarks-summary" aria-label="Bookmarks"><dl><div><dt>Bookmarks</dt><dd><button type="button" class="bookmarks-open" onclick={() => bookmarksContext.open(track)}>{bookmarkCount} on this track ›</button></dd></div></dl></section>
    {/if}
    {#if librarySummary}
      <section class="track-library-summary" aria-label="Library and listening activity">
        <dl>
          {#if librarySummary.inLibrary && !librarySummary.playlists.length}<div><dt>Library</dt><dd>In library</dd></div>{/if}
          {#if librarySummary.downloaded}<div><dt>Downloaded</dt><dd>Available on this device</dd></div>{/if}
        </dl>
        <div class="plays-disclosure-row">
          <details class="plays-disclosure">
            <summary><span>Plays</span><strong>{formatCount(librarySummary.playCount)}</strong><span class="plays-chevron" aria-hidden="true">⌄</span></summary>
            <div class="played-history-body">
              <p class="track-history-hint">Successful starts recorded in playback history; restored history may include other devices.</p>
              {#if historyOccurrences.length}
                {#if librarySummary.playedAtHasMore}
                  <p class="played-dates-note">Showing the {formatCount(historyOccurrences.length)} most recent of {formatCount(librarySummary.playCount)} recorded plays, newest first.</p>
                {:else}
                  <p class="played-dates-note">Dates are shown newest first.</p>
                {/if}
                <ol class="played-dates">
                  {#each historyOccurrences as occurrence, index (occurrence.sessionId || `${track.id}:${occurrence.playedAt}:${index}`)}
                    <li>
                      {#if occurrence.sessionId && onHistoryOccurrence}
                        <button type="button" class="history-occurrence" onclick={() => onHistoryOccurrence?.(occurrence.sessionId)}><time datetime={occurrence.playedAt}>{playedAtLabel(occurrence.playedAt)}</time></button>
                      {:else}
                        <time datetime={occurrence.playedAt}>{playedAtLabel(occurrence.playedAt)}</time>
                      {/if}
                    </li>
                  {/each}
                </ol>
              {:else}
                <p class="played-dates-note">No play dates are available.</p>
              {/if}
            </div>
          </details>
        </div>
        {#if librarySummary.playlists.length}
          <div class="playlist-membership">
            <strong>In playlists</strong>
          <ul>{#each librarySummary.playlists as playlist (playlist.id)}<li><button type="button" class="playlist-membership-link" onclick={() => onPlaylistMembership?.(playlist.id, track.id)}>{playlist.name}</button></li>{/each}</ul>
          </div>
        {/if}
      </section>
      {#if librarySummary.inLibrary && onSaveLibraryArtistCredits}
        {#if editingArtistCreditsFor === track.id}
          {#key track.id}
            {@const editedTrack = track}
            <ArtistCreditEditor credits={artistCreditDrafts(editedTrack)}
              onSave={async (credits) => {
                await onSaveLibraryArtistCredits?.(editedTrack, credits);
                if (editingArtistCreditsFor === editedTrack.id) editingArtistCreditsFor = null;
              }}
              onReset={Array.isArray((editedTrack.provenance as Record<string, unknown> | null)?.libraryArtistCredits)
                ? async () => {
                  await onSaveLibraryArtistCredits?.(editedTrack, []);
                  if (editingArtistCreditsFor === editedTrack.id) editingArtistCreditsFor = null;
                }
                : undefined}
              onCancel={() => { editingArtistCreditsFor = null; }} />
          {/key}
        {:else}
          <button type="button" onclick={() => { editingArtistCreditsFor = track.id; }}>Edit Library artist credits</button>
        {/if}
      {/if}
    {:else if trackLibrarySummaryLoading}
      <p class="track-library-loading" role="status">Loading listening and library details…</p>
    {:else if !trackLibrarySummaryRequested && (track.localAvailability === "available" || (!track.localAvailability && track.localPath))}
      <p class="downloaded-badge" aria-label="Downloaded and available on this device"><span aria-hidden="true">✓</span> Downloaded</p>
    {/if}

    {#if trackDetectionAvailable || visibleTrackDetections.length}
      <PlayingTrackDetections
        enabled={trackDetectionView?.enabled ?? false}
        observations={visibleTrackDetections}
        status={trackDetectionStatus}
        disabledReason={trackDetectionDisabledReason}
        retentionLimitReached={trackDetectionView?.retentionLimitReached ?? false}
        keepEnabledForQueue={trackDetectionKeepEnabledForQueue}
        onKeepEnabledForQueueToggle={onTrackDetectionKeepEnabledForQueueToggle}
        markersEnabled={trackDetectionMarkersEnabled}
        interactive={trackDetectionAvailable}
        onToggle={(enabled) => onTrackDetectionToggle?.(enabled)}
        onMarkersToggle={onTrackDetectionMarkersToggle}
        onSeek={(seconds) => onTrackDetectionSeek?.(seconds)}
        onOpenTrack={(observation) => onTrackDetectionOpen?.(detectedObservationTrack(observation))}
        onAddToPlaylist={(observation) => onTrackDetectionAddToPlaylist?.(detectedObservationTrack(observation))}
        onAddAllToPlaylist={(observations) => onTrackDetectionsAddToPlaylist?.(observations.map(detectedObservationTrack))}
      />
    {/if}

    <PlaybackQuality {track} {asset} {streamQuality} />
    {#if loudnessStatus?.stream}<p class="stream-loudness" aria-label="Stream loudness">{streamLoudnessText(loudnessStatus.stream)}</p>{/if}
    {#if albumLoudnessText(loudnessStatus?.album)}<p class="stream-loudness album-loudness" aria-label="Album loudness">{albumLoudnessText(loudnessStatus?.album)}</p>{/if}
    {#if availableFiles.length}<TrackFiles assets={availableFiles} {preferredAssetId} onPreferred={onPreferredFile} verifyPresence={verifyFilePresence} onLocate={onLocateFile} onRedownload={onRedownloadFile} onRemoveRecord={onRemoveFileRecord} compact />{/if}
    {#if loudnessMode !== "off" && loudnessStatus?.mode !== "off" && loudnessStatus?.status !== "off"}<section class="loudness-details" aria-label="Loudness normalization playback details">
      <strong>Loudness normalization</strong>
      <p>{loudnessStatusText()}</p>
      {#if onAnalyzeLoudness}<button type="button" onclick={onAnalyzeLoudness}>Analyze this local track</button>{/if}
      {#if loudnessAnalysisJob}<p>{loudnessAnalysisJob.status === "running" || loudnessAnalysisJob.status === "queued" ? "Analyzing " + loudnessAnalysisJob.completed + " of " + loudnessAnalysisJob.total + " selected tracks" : loudnessAnalysisJob.status === "failed" ? "Analysis failed: " + (loudnessAnalysisJob.error ?? "unknown error") : "Analysis " + loudnessAnalysisJob.status}</p>{#if loudnessAnalysisJob.status === "running" || loudnessAnalysisJob.status === "queued"}<progress max={loudnessAnalysisJob.total || 1} value={loudnessAnalysisJob.completed}></progress>{/if}{/if}
      {#if pendingLoudnessAnalysisCount}<p>{pendingLoudnessAnalysisCount} selected track(s) waiting for idle playback.</p>{/if}
      {#if loudnessAnalysisMessage}<p>{loudnessAnalysisMessage}</p>{/if}
      {#if onCancelLoudnessAnalysis && (loudnessAnalysisJob?.status === "running" || loudnessAnalysisJob?.status === "queued" || pendingLoudnessAnalysisCount)}<button type="button" onclick={onCancelLoudnessAnalysis}>Cancel loudness analysis</button>{/if}
      {#if onRetryLoudnessAnalysis && pendingLoudnessAnalysisCount && (!loudnessAnalysisJob || loudnessAnalysisJob.status === "failed" || loudnessAnalysisJob.status === "cancelled")}<button type="button" onclick={onRetryLoudnessAnalysis}>Retry selected analysis</button>{/if}
    </section>{/if}

    <dl>
      {#if classical}
        {#each classical.credits as credit (`${credit.artist.id}:${credit.role}`)}
          <div><dt>{credit.role}</dt><dd>{#if onArtistRef}<button class="artist-link entity-link" onclick={() => onArtistRef(credit.artist)}>{credit.name}</button>{:else}{credit.name}{/if}</dd></div>
        {/each}
        {#if classical.movement}<div><dt>Original title</dt><dd>{track.title}</dd></div>{/if}
      {/if}
      {#if views !== null}<div><dt>Views</dt><dd>{formatCount(views)}</dd></div>{/if}
      {#if plays !== null}<div><dt>Source plays</dt><dd>{formatCount(plays)}</dd></div>{/if}
      <!-- A song known only by name has no catalog to name as its origin. -->
      {#if catalogProvider && catalogProvider !== "catalog" && catalogProvider !== "radio_song"}
        <div><dt>Metadata source</dt><dd>
          {#if metadataPage}
            <a href={metadataPage.url} target="_blank" rel="noopener noreferrer" onclick={event => void openSource(event, metadataPage!.url, true)}>{providerLabel(catalogProvider)} ↗︎</a>
          {:else}{providerLabel(catalogProvider)}{/if}
        </dd></div>
      {/if}
      {#if sourcePage}<div class:radio-source={radioLinks.isRadio}><dt>Source</dt><dd><a href={sourcePage.url} target="_blank" rel="noopener noreferrer" onclick={event => void openSource(event, sourcePage!.url)}>{radioLinks.isRadio ? `${displayedStationName} ↗︎` : `Open ${sourcePage.label} ↗︎`}</a>{#if (radioLinks.isRadio || !candidate?.url && ["youtube","soundcloud","bandcamp"].includes(track.provider)) && copyableSourceUrl(sourcePage.url)}<button type="button" class="copy-source icon-button" aria-label={radioLinks.isRadio ? "Copy station page link" : "Copy audio source link"} title={radioLinks.isRadio ? "Copy station page link" : "Copy audio source link"} onclick={() => void copyAudioSource(copyableSourceUrl(sourcePage!.url))}><MenuIcon name="copy" /></button>{/if}</dd></div>{/if}
      {#if candidate?.provider}<div><dt>Audio provider</dt><dd>{providerLabel(candidate.provider)}</dd></div>{/if}
      {#if albumSource}<div class="album-match"><dt>Audio source</dt><dd title={albumSourceText(albumSource)}>{#if albumSource.kind === "playlist" && onOpenPlaylistOrigin && albumSourceTarget}<button type="button" class="playlist-membership-link" onclick={() => onOpenPlaylistOrigin(albumSourceTarget)}>{albumSourceText(albumSource)}</button>{:else if candidate?.url}<a class="playlist-membership-link" href={candidate.url} target="_blank" rel="noopener noreferrer" onclick={event => void openSource(event, candidate!.url!)}>{albumSourceText(albumSource)} ↗︎</a>{:else}{albumSourceText(albumSource)}{/if}</dd></div>
      {:else if candidate?.title}<div><dt>Audio source</dt><dd title={candidate.title}>{#if candidate.url && /^https:\/\//i.test(candidate.url)}<a class="playlist-membership-link" href={candidate.url} target="_blank" rel="noopener noreferrer" onclick={event => void openSource(event, candidate!.url!)}>{candidate.title} ↗︎</a>{:else}{candidate.title}{/if}{#if copyableSourceUrl(candidate.url)}<button type="button" class="copy-source icon-button" aria-label="Copy audio source link" title="Copy audio source link" onclick={() => void copyAudioSource(copyableSourceUrl(candidate!.url))}><MenuIcon name="copy" /></button>{/if}</dd></div>{/if}
      {#if unverifiedBy}<div class="album-match"><dt>Match</dt><dd data-testid="match-note">Matched by {unverifiedBy}, not verified{#if onRejectMatch && !aiDownload} <button type="button" class="playlist-membership-link" data-testid="reject-match" disabled={refusingSource} title={albumSource ? "Look for another source and never use this one for this album again" : "Look for another source and never use this upload for this song again"} onclick={() => void refuseSource()}>Not the right song</button>{/if}</dd></div>{/if}
      {#if candidate?.uploader}<div><dt>Uploader</dt><dd title={candidate.uploader}>{candidate.uploader}</dd></div>{/if}
      {#if track.bpm}{@const note = estimateNote(track, "bpm")}<div><dt>Tempo</dt><dd>{@render tempo(bpmNumber(note ? retimedBpm(track.bpm, correctedBpm) : track.bpm, true) + " BPM")}{note}</dd></div>{:else if analysisEstimate?.bpm && Number.isFinite(analysisEstimate.bpm.bpm) && analysisEstimate.bpm.bpm > 0}<div><dt>Tempo</dt><dd>{@render tempo(bpmNumber(retimedBpm(analysisEstimate.bpm.bpm, correctedBpm), true) + " BPM")} · estimated from audio</dd></div>{:else if analysisStatus}<div><dt>Tempo</dt><dd>{analysisStatusText()}</dd></div>{/if}
      {#if detect}<div><dt>Beat</dt><dd><button type="button" disabled={detect.status === "Detecting…"} onclick={detect.run}>Detect again</button> <span role="status">{detect.status}</span></dd></div>{/if}
      {#if currentLiveBpm || acceptedLastLiveBpm}<div class="live-bpm" title={currentLiveBpm ? `Approximate tempo estimated from ${currentLiveBpm.windowSeconds.toFixed(1)} seconds of current playback${tempoHint ? `. ${tempoHint}` : ""}` : undefined}><dt>{currentLiveBpm ? "Live BPM" : "Last BPM"}</dt><dd>{#if currentLiveBpm}{@render tempo(liveBpmLabel(currentLiveBpm), livePair)}{:else if acceptedLastLiveBpm}{bpmNumber(acceptedLastLiveBpm.value, true)} BPM<small class="last-measurement">{lastMeasurementText(acceptedLastLiveBpm.measuredAt, acceptedLastLiveBpm.positionSeconds)}</small>{/if}</dd></div>{:else if currentLiveStatus && (playbackSettings || currentLiveStatus !== "disabled")}<div class="live-bpm" title={liveBpmStatusReason ?? undefined}><dt>Live BPM</dt><dd>{liveBpmStatusReason ? liveBpmStatusReason.slice(0, 160) : {disabled:"Disabled · enable in Settings → Playback",unsupported:"This source has no supported Web Audio PCM route",paused:"Paused",warming:"Listening for audio…",estimating:"Estimating BPM…",insufficient:"No live BPM reading yet",waiting:"Waiting for the current playback buffer…",unavailable:"Estimate temporarily unavailable"}[currentLiveStatus]}</dd></div>{/if}
      {#if !wholeSongKey && (currentLiveKey || acceptedLastLiveKey)}<div class="live-bpm" title={currentLiveKey ? `Provisional key profile from ${currentLiveKey.windowSeconds.toFixed(1)} seconds of current playback. This does not change saved track metadata.` : undefined}><dt>{currentLiveKey ? "Live key" : "Last key"}</dt><dd>{currentLiveKey ? `${currentLiveKey.key} · recent window` : acceptedLastLiveKey!.value}{#if acceptedLastLiveKey}<small class="last-measurement">{lastMeasurementText(acceptedLastLiveKey.measuredAt, acceptedLastLiveKey.positionSeconds)}</small>{/if}</dd></div>{:else if !wholeSongKey && liveKeyStatusText()}<div class="live-bpm live-key-status"><dt>Live key</dt><dd>{liveKeyStatusText()}</dd></div>{/if}
      {#if track.key}<div><dt>Key</dt><dd>{track.key}{estimateNote(track, "key")}</dd></div>{:else if wholeSongKey}<div><dt>Key</dt><dd>{wholeSongKey} · estimated from audio</dd></div>{:else if !currentLiveKey && !acceptedLastLiveKey}<div><dt>Key</dt><dd>{analysisStatus ? analysisStatusText() : "Not analyzed"}</dd></div>{/if}
      {#if recordSide}<div><dt>Record</dt><dd>{recordSide}</dd></div>{/if}
      {#if track.label}<div><dt>Label</dt><dd>{track.label}</dd></div>{/if}
      {#if track.releaseDate}<div><dt>Released</dt><dd>{track.releaseDate}</dd></div>{/if}
      {#if track.durationSeconds}<div><dt>Duration</dt><dd>{Math.floor(track.durationSeconds / 60)}:{String(Math.floor(track.durationSeconds % 60)).padStart(2, "0")}</dd></div>{/if}
      {#if libraryCopy?.text}<div><dt>Playing</dt><dd data-testid="library-copy-note">{libraryCopy.text.replace(/^Playing /, "")}{#if onPlayOriginal && libraryCopy.canPlayOriginal !== false} <button type="button" class="playlist-membership-link" data-testid="play-original-instead" onclick={onPlayOriginal}>{track.provider === "youtube" ? "Play the video instead" : "Play the original instead"}</button>{/if}</dd></div>{/if}
      {#if playingSource}<div><dt>Playing</dt><dd data-testid="playing-source-note">{playingSource.replace(/^Playing from /, "")}</dd></div>{/if}
      {#if candidate?.provider === "monochrome" && candidate.formats[0]}
        <div><dt>Audio source</dt><dd>Monochrome · {candidate.formats[0].extension.toUpperCase()}{candidate.formats[0].lossless ? " (lossless)" : ""}</dd></div>
      {/if}
    </dl>

    {#if track.provider === "youtube" && validYoutubeDescriptionId(track.providerId)}
      {@const description = existingYoutubeDescription(track.provenance)}
      {#if description !== null || !webDevice.active?.guest || webDevice.allowed.search}
        {#key track.providerId}<VideoDescriptionFold videoId={track.providerId} text={description} />{/key}
      {/if}
    {/if}

    {#if sourceCopyStatus}<p class="source-copy-status" role="status">{sourceCopyStatus}</p>{/if}
    {#if sourceOpenError}<p role="status">{sourceOpenError}</p>{/if}

    {#if loadArtist && track.artist && !artistIsOnlyChannel(track) && (!radioLinks.isRadio || track.provenance && (track.provenance as Record<string, unknown>).radioMetadata)}<ArtistInformation {track} {loadArtist} {onArtist} {onArtistRef} {onArtistName} {onAiTextSetting} compact />{/if}
    {#if loadRecording && (!radioLinks.isRadio || track.provenance && (track.provenance as Record<string, unknown>).radioMetadata)}<RecordingInformation catalogEnrichment {onChooseSource} {track} {loadRecording} {contextLookupConfigured} {contextLookupRevision} {contextTargets} onRelease={onRecordingRelease} onArtist={onArtistRef} showSourceDetails={!docked} compact />{/if}
  </aside>
</div>

{#if hasMore && actionMenu?.trackId === track.id}
  <ActionMenu class="track-info-menu" label="More track actions" title={track.title} subtitle={track.artist}
    anchorRect={actionMenu.anchor} onClose={() => { actionMenu = null; }}>
    {#each trackMenu as item (item.id)}
      <button type="button" class:download={item.id === "downloadTrack"} disabled={item.disabled} onclick={() => runAction(item.onSelect)}><MenuIcon name={item.icon} />{item.label}</button>
    {/each}
  </ActionMenu>
{/if}

<style>
  .playing-info-backdrop { position: fixed; z-index: 41; inset: 0; display: flex; justify-content: flex-end; padding: 12px 12px calc(var(--player-height, 92px) + 12px + var(--sai-bottom)); pointer-events: none; }
  .playing-info-backdrop.docked { position:relative; z-index:auto; inset:auto; display:flex; justify-content:flex-end; min-width:0; min-height:0; height:100%; padding:0; pointer-events:auto; }
  .playing-info { display: flex; flex-direction: column; position: relative; width: min(510px, calc(100vw - 24px)); min-width:0; min-height: 0; max-height: 100%; margin: 0; padding: 18px; overflow: auto; overscroll-behavior: contain; border: 1px solid var(--line); border-radius: var(--preset-corner, 16px); background: var(--surface); color: var(--text); box-shadow: 0 18px 58px #0008; pointer-events: auto; }
  .docked .playing-info { width:var(--info-panel-width,340px); max-width:none; border-radius:0; border-block:0; box-shadow:none; }
  .panel-resize { position:absolute; z-index:2; left:0; top:0; width:8px; height:100%; padding:0; border:0; background:transparent; cursor:col-resize; touch-action:none; }
  .panel-resize:hover,.panel-resize:focus-visible { background:color-mix(in srgb,var(--accent) 35%,transparent); outline:0; }
  .resizing { user-select:none; }
  header { display: flex; flex: 0 0 auto; align-items: center; justify-content: space-between; gap: 12px; padding-bottom: 14px; }
  header > div { flex: 1; display: grid; gap: 4px; min-width: 0; }
  header strong { font-size: 13px; font-weight: 580; }
  .eyebrow { margin: 0; color: var(--muted); font-size: 9px; font-weight: 650; letter-spacing: .12em; }
  .close, .more-actions { display: grid; place-items: center; width: 44px; height: 44px; flex: 0 0 44px; padding: 0; color: var(--muted); touch-action: manipulation; }
  .track-hero { display: grid; grid-template-columns: 132px minmax(0, 1fr); align-items: center; gap: 16px; }
  img, .cover-placeholder { display: grid; width: 132px; aspect-ratio: 1; object-fit: cover; border-radius: var(--preset-corner, 11px); box-shadow: 0 8px 24px #0004; }
  .cover-placeholder { overflow: hidden; place-items: center; background: var(--raised); color: var(--muted); font-size: 54px; }
  .hero-copy { min-width: 0; }
  .info-origin { min-width: 0; margin-top: 8px; }
  .track-source { display: flex; align-items: center; gap: 4px; margin-bottom: 6px; }
  .track-source .eyebrow { min-width: 0; overflow-wrap: anywhere; }
  .track-source .more-actions { margin-inline-start: auto; }
  h2 { margin: 0 0 6px; overflow-wrap: anywhere; font-size: clamp(19px, 2vw, 26px); line-height: 1.15; letter-spacing: -.025em; }
  .bookmarks-open { min-height: 44px; padding: 0 12px; border: 1px solid var(--line); border-radius: var(--preset-corner, var(--button-radius)); background: transparent; color: var(--accent); font: inherit; white-space: nowrap; }
  .artist-link { display: block; width: 100%; min-width: 0; max-width: 100%; padding: 2px 0; overflow: visible; overflow-wrap: anywhere; white-space: normal; text-overflow: clip; background: transparent; color: var(--accent); text-align: left; font-size: 15px; }
  .unknown-artist { margin:2px 0; color:var(--muted); font-size:13px; }
  .track-version { margin: 0 0 6px; color: var(--muted); font-size: 13px; overflow-wrap: anywhere; }
  .chapter { display:grid; gap:3px; margin:9px 0 0; font-size:11px; }.chapter span { color:var(--muted); }.chapter strong { overflow:hidden; text-overflow:ellipsis; white-space:nowrap; font-weight:550; }
  .album-link{display:block;width:100%;min-width:0;max-width:100%;overflow:visible;overflow-wrap:anywhere;white-space:normal;text-overflow:clip;text-align:left;color:var(--accent);font-size:13px}
  .album { margin: 5px 0 0; overflow-wrap: anywhere; color: var(--muted); font-size: 12px; }
  .downloaded-badge { display:flex;align-items:center;gap:6px;align-self:flex-start;margin:14px 0 0;padding:5px 9px;border:1px solid color-mix(in srgb,var(--accent) 55%,var(--line));border-radius:var(--preset-corner, 999px);color:var(--accent);font-size:11px;font-weight:650; }
  .downloaded-badge span { display:grid;place-items:center;width:16px;height:16px;border-radius:50%;background:color-mix(in srgb,var(--accent) 20%,transparent);font-size:11px; }
  .track-library-summary{display:grid;gap:8px;margin:12px 0;padding:10px 12px;border:1px solid var(--line);border-radius:var(--preset-corner, 10px);background:var(--raised)}
  .track-library-summary > dl{display:grid;grid-template-columns:minmax(0,1fr);gap:0;margin:0}
  .track-library-summary > dl>div{align-items:baseline;padding:5px 0}
  .track-library-summary dt,.track-library-summary dd{font-size:11px}
  .plays-disclosure-row{padding:0}
  .plays-disclosure{width:100%}
  .plays-disclosure summary{display:grid;grid-template-columns:minmax(0,1fr) auto auto;align-items:center;gap:9px;min-height:32px;cursor:pointer;list-style:none;color:var(--text);font-size:11px}
  .plays-disclosure summary::-webkit-details-marker{display:none}
  .plays-disclosure summary strong{font-size:11px;font-weight:650}
  .plays-chevron{display:inline-block;color:var(--muted);font-size:15px;line-height:1;transition:transform .15s ease}
  .plays-disclosure[open] .plays-chevron{transform:rotate(180deg)}
  .played-history-body{display:grid;gap:5px;margin:2px 0 6px}
  .track-history-hint{margin:0;color:var(--muted);font-size:10px;line-height:1.4}
  .played-dates-note{margin:3px 0 0;color:var(--muted);font-size:10px}
  .played-dates,.playlist-membership ul{display:grid;gap:5px;margin:4px 0 0;padding-left:20px;color:var(--text);font-size:11px}
  .played-dates{max-height:150px;overflow:auto}
  .played-dates time{color:var(--muted)}
  .playlist-membership strong{font-size:11px}
  .playlist-membership ul{padding-left:16px;overflow-wrap:anywhere}
  .history-occurrence,.playlist-membership-link{min-height:28px;padding:2px 4px;border:0;background:transparent;color:var(--accent);text-align:left;text-decoration:underline;cursor:pointer}
  .history-occurrence:focus-visible,.playlist-membership-link:focus-visible{outline:2px solid var(--accent);outline-offset:2px;border-radius:var(--preset-corner, 3px)}
  .track-library-loading{margin:12px 0 0;color:var(--muted);font-size:11px}
  .stream-loudness{margin:6px 0 0;color:var(--muted);font-size:11px}
  .loudness-details{display:grid;gap:5px;margin-top:12px;padding:9px;border:1px solid var(--line);border-radius:var(--preset-corner, 8px)}.loudness-details strong{font-size:12px}.loudness-details p{margin:0;color:var(--muted);font-size:11px;line-height:1.4}.loudness-details progress{width:100%}.loudness-details button{justify-self:start}
  dl { display: grid; grid-template-columns: 1fr 1fr; gap: 0 20px; margin: 18px 0 0; }
  dl > div { display: flex; justify-content: space-between; gap: 10px; min-width: 0; padding: 8px 0; border-bottom: 1px solid var(--line); }
  dt { flex: 0 0 auto; color: var(--muted); font-size: 11px; }
  dd { min-width: 0; margin: 0; overflow: hidden; text-align: right; text-overflow: ellipsis; white-space: nowrap; font-size: 11px; }
  dl > div:has(.tempo-pair) { grid-column: 1 / -1; align-items: center; }
  .tempo-pair button { font: inherit; padding: 7px 3px; color: var(--accent); text-decoration: underline; cursor: pointer; }
  dd:has(.copy-source){display:grid;grid-template-columns:minmax(0,1fr) auto;align-items:center;gap:5px;overflow:hidden}
  dd:has(.copy-source)>a{min-width:0;overflow:hidden;text-overflow:ellipsis;white-space:nowrap}
  .album-match dd,.album-match button { white-space: normal; overflow-wrap: anywhere; text-align: right; }
  .radio-source dd,.radio-source dd a { overflow: visible; overflow-wrap: anywhere; text-overflow: clip; white-space: normal; }
  .copy-source{display:inline-grid;place-items:center;color:var(--muted);vertical-align:middle;cursor:pointer}.copy-source:hover{color:var(--accent);border-color:var(--accent)}.copy-source :global(svg){width:15px;height:15px}.source-copy-status{display:block;margin-top:3px;color:var(--muted);font-size:10px}
  .last-measurement { display:block; color:var(--muted); font-size:9px; font-weight:400; white-space:normal; }
  .actions { display: flex; flex-wrap: wrap; align-items: center; gap: 6px; margin-top: 14px; container-type: inline-size; }
  .actions button { display: inline-flex; align-items: center; justify-content: center; gap: 6px; min-height: 44px; min-width: 0; max-width: 100%; padding: 8px 12px; touch-action: manipulation; white-space: normal; }
  .actions .favorite { flex: none; width: 44px; padding: 0; }
  .actions .favorite[aria-pressed="true"] { color: var(--accent); }
  .actions .playlist { flex: 1 1 auto; }
  .actions :global(svg) { flex-shrink: 0; }
  .identify-progress { min-height: 44px; margin-top: 8px; }
  @container (max-width: 290px) {
    .actions .playlist :global(svg), .actions .primary :global(svg) { display: none; }
    .actions button:not(.favorite) { padding-inline: 9px; }
  }
  .playing-info button:focus-visible { outline:2px solid var(--accent);outline-offset:2px; }
  @media (max-width: 1199px) {
    .playing-info-backdrop { padding: 8px 8px calc(var(--player-height, 100px) + 8px + var(--sai-bottom)); }
    .playing-info { width: 100%; padding: 14px; border-radius: var(--preset-corner, 15px); }
    .docked .playing-info { width:100%; }
    .track-hero { grid-template-columns: 96px minmax(0, 1fr); gap: 12px; }
    img, .cover-placeholder { width: 96px; }
    .cover-placeholder { font-size: 40px; }
    h2 { font-size: 19px; }
    .artist-link { font-size: 13px; }
    dl { grid-template-columns: 1fr; margin-top: 14px; }
  }
  @media (min-width:1200px) { .docked .playing-info { width:var(--info-panel-width,340px); padding:16px; }.docked .track-hero { grid-template-columns:minmax(72px,104px) minmax(0,1fr); gap:12px; }.docked img,.docked .cover-placeholder { width:100%; }.docked dl { grid-template-columns:1fr; }.docked .actions { margin-top:12px; } }
</style>
