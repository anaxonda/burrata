<script lang="ts">
  import { sectionKind } from "./lib/print-theme";
  import { parseReleaseWindow, releaseMatches } from "./lib/release-window";
  import { getScrollTop, setScrollTop } from "./lib/page-scroll";
  import EmptyState from "./EmptyState.svelte";
  import DiscoveryShortcuts from "./DiscoveryShortcuts.svelte";
  import type { DiscoveryTarget } from "./lib/discovery-shortcuts";
  import FilterWindow from "./FilterWindow.svelte";
  import PhoneSearchHeader from "./PhoneSearchHeader.svelte";
  import FilterPanel from "./FilterPanel.svelte";
  import Notice from "./Notice.svelte";
  import Tabs from "./Tabs.svelte";
  import { randomUuid } from "./lib/uuid";
  import { autoPage, roundRobinPages } from "./lib/auto-page";
  import ListHeader from "./ListHeader.svelte";
  import { escapeLayer } from "./lib/dismiss";
  import SearchMoreMenu from "./SearchMoreMenu.svelte";
  import { fromLegacy, toLegacy, trackListSpec } from "./lib/list-filter-bridge";
  import { defaultState, describe, durationRange, loadState, saveState, type ListFilterSpec, type ListFilterState } from "./lib/list-filters";
  import { buildActionGroups, type ActionEntry, type ActionGroup, type ItemType } from "./lib/track-actions";
  import type { MenuIconName } from "./lib/menu-icon";
  import { observeHeight } from "./lib/observe-height";
  import SelectionBar from "./SelectionBar.svelte";
  import type { TrackActionId } from "./lib/track-actions";
  import { webDevice } from "./lib/web-device.svelte";
  let downloadAvailability = $state<"all"|"downloaded"|"not-downloaded">("all");
  import { getContext, onDestroy, onMount, setContext, tick, untrack } from "svelte";
  import { SET_TRACKS, mergeEntryLists, mergeSetEntries, type SetEntry, type SetTracksContext } from "./lib/set-tracks";
  import { createOwnershipVisibility, observeOwnershipCard } from "./lib/ownership-visibility.svelte";
  import { albumOwnershipCounts } from "./lib/album-ownership.svelte";
  import { createOwnershipCache, ownedTrackIds, readOwnedLocalCopies, releaseRecordingIdentities } from "./lib/local-ownership";
  import type { ArtistRef, ArtistReleaseRef, ArtistSearchResult } from "./lib/artist-types";
  import { artistCatalogKey, artistCatalogUrl, nativeBandcampArtist } from "./lib/artist-catalog";
  import { identityProviders } from "./lib/artist-corroboration";
  import type { SearchArtistLinks } from "./lib/search-artist-links";
  import { territoryLabel } from "./lib/territory-label";
  import type { Candidate, Chapter, Track } from "./lib/types";
  import { isPlaceholderChapterTitle, validChapterRange } from "./lib/chapters";
  import { call as apiCall, desktop } from "./lib/api";
  import { isPhone } from "./lib/phone.svelte";
  import ListRow from "./ListRow.svelte";
  import { UPLOADED_FILTERS, trackUploadDate, uploadedRequestValue, type UploadedFilter } from "./lib/youtube-upload";
  import { MUSIC_DISCOVERY_TYPES, currentKind, discoveryTypeItems, isDiscoveryDestination, keepPlaces, orderResults, resultSections, resultType, searchDates, searchReleaseDate, sourceKindsOf, type DiscoveryDestination, type MusicDiscoveryType, type ResultType } from "./lib/search-results";
  import { filterTracks, normalizeTrackText, type SortDirection, type TrackSortField } from "./lib/track-sort";
  import { searchFold } from "./lib/search-fold";
  import { trackSortAvailabilityForSources, trackSortOptionLabelForSources } from "./lib/track-sort-availability";
  import { safeArtworkUrl, safeArtworkUrls } from "./lib/artwork-url";
  import { musicBrainzCover } from "./lib/catalog-artwork";
  import { artistApartKey, groupCatalogItems, searchCatalogIdentity, verifiedSearchPlaybackLinks } from "./lib/catalog-identity";
  import { canonicalMatchingText, searchFoldMatchingText as nominationName } from "./lib/matching-text";
  import { trackDisplayVersion } from "./lib/track-display";
  import { isLinkedAudioSearchCandidate } from "./lib/preview-source";
  import ArtworkImage from "./ArtworkImage.svelte";
  import TrackList from "./TrackList.svelte";
  import ActionSheet from "./ActionSheet.svelte";
  import MenuIcon from "./MenuIcon.svelte";
  import VirtualResults from "./VirtualResults.svelte";
  import { boundedDescription } from "./lib/youtube-description";
  import { isUndownloadedSoulseek } from "./lib/soulseek-result";

  import { ProviderReadCancellation } from "./lib/provider-read-cancellation";
  import { withDeadline } from "./lib/deadline";
  import { providerNavigationSnapshots } from "./lib/provider-navigation-snapshots";
  import { searchNavigationScopes, publicSearchNavigationScope, searchScopeChanged } from "./lib/search-navigation-scope";
  import { takeCollectionRows } from "./lib/search-collection";
  import { captureSearchUiControlSnapshot, extendSearchUiControlSnapshot, searchUiControlExpired } from "./lib/search-ui-control-revision";
  import { addSearchHistoryEntry, readSearchHistory, removeSearchHistoryEntry, writeSearchHistory, type SearchHistoryEntry } from "./lib/search-history";
  import { parseSpotifyLink, type SpotifyLink } from "./lib/spotify-link";
  import { parseYoutubePlaylistLink } from "./lib/youtube-playlist-link";
  import { classicalTrackDisplay, displayAlbum, isUpcomingYouTubeUpload } from "./lib/track-display";
  import { searchResultsToPrepare } from "./lib/search-result-preparation";
  import type { AutomationSearchErrorCode, AutomationSearchKind, AutomationSearchReport, AutomationSearchRequest, AutomationSearchSourceId } from "./lib/search-ui-automation";

  export type SearchKind = MusicDiscoveryType;
  export type SearchRow = { id: string; kind: string; sourceId: string; title: string; subtitle?: string | null; url?: string | null; artworkUrl?: string | null; track?: Track | null; data?: unknown; identityLinks?: string[] };
  export type SearchPage = { sourceId?: string; results?: SearchRow[]; nextCursor?: string | null; complete?: boolean; progress?: string | null; warnings?: string[] };
  export type Source = { id: string; name: string; kinds?: string[]; enabled?: boolean; detail?: string };
  export type SearchPlaybackChapters = { videoId: string; chapters: Pick<Chapter, "id" | "title" | "startTime" | "endTime">[] };
  export type SearchTrackActions = { catalogAlternatives?: { label: string; title: string; subtitle?: string | null; play: () => void }[]; trackForQueue: () => Track; checkChapters?: () => void; showRecordingCredits?: () => void; /** Starts the Search result multi-selection with this result selected. */ startSelection?: () => void };
  type RecordingCredits = { classicalWork: unknown; recordingRelations: unknown };

  const phone = $derived(isPhone());
  // The compact track plus its one-pixel divider is the estimated row.
  const searchTrackHeight = $derived(phone ? 56 : 63);

  const DEFAULT_SOURCES: Source[] = [
    { id: "library", name: "My library" }, { id: "musicbrainz", name: "MusicBrainz" }, { id: "discogs", name: "Discogs" }, { id: "monochrome", name: "Monochrome", kinds: ["track", "artist", "album"] },
    { id: "deezer", name: "Deezer", kinds: ["track"] }, { id: "itunes", name: "iTunes Search", kinds: ["track"] }, { id: "archive78", name: "78 rpm records", kinds: ["track"] },
    { id: "youtube", name: "YouTube" }, { id: "youtube-music", name: "YouTube Music", kinds: ["track", "artist", "album"] }, { id: "soundcloud", name: "SoundCloud" }, { id: "soulseek", name: "Soulseek" }, { id: "bandcamp", name: "Bandcamp", kinds: ["track", "artist", "album"] },
  ];
  const ONLINE_SOURCE_IDS = ["spotify", "musicbrainz", "discogs", "deezer", "itunes", "youtube", "youtube-music", "soundcloud", "soulseek", "monochrome", "bandcamp", "archive78"];
  // Old 78 rpm records come after every other source and, in All, as a few rows
  // that never hold anything up or report a failure there.
  const RECORDS_SOURCE = "archive78";
  const RECORDS_IN_ALL = 5;
  const RECORDS_ALL_DEADLINE_MS = 2500;
  const PREF_KEY = "burrata.discovery.search-scope.v2";
  const OLD_PREF_KEY = "burrata.discovery.sources.v1";
  const CONTINUE_PREF_KEY = "burrata.discovery.continue-search.v1";
  const AUTO_QUEUE_PREF_KEY = "burrata.discovery.auto-queue-search-results.v1";
  const kinds = MUSIC_DISCOVERY_TYPES;
  let {
    query: initialQuery = "", navigationSnapshotKey = null, initialSources, availableSources, sourceCapabilities = {}, searchSource, enrichSource, enrichTrack, searchPreset, startupReadStorage,
    onRemoteResult = () => {}, onAddRemotePlaylist, onOpenBandcampPlaylist, onOpenSpotifyLink, onOpenYoutubePlaylist, onPlaylistTracks, onQueueTracks, onDownloadTracks, onArtist = () => {}, loadArtistProfile, searchArtists, artistLinks, federatedArtistSuggestions, searchSuggestionsEnabled = true, onArtistTrack = () => {}, onAlbum = () => {}, onSearchAlbumYouTube, onDownloadAlbum, onSearchAlbumSoulseek, onTrackAlbum, onQueryChange = () => {}, onPlay = () => {}, onDownload = () => {}, onFavorite, onNext, onQueue, onContext,
    onPlayChapter = () => {}, onQueueChapter = () => {}, onDownloadChapter = () => {}, onInfoChapter = () => {}, onInspectedChapters,
    partyButton, discoveryDestinations = [], onOpenDiscovery, onNavigate, guest = false,
    hideLibrary = false,
    playingTrack = null, bufferingTrack = null, playingTrackId = "", bufferingTrackId = "", paused = false, showProviderCounts = true,
    automationSearch = null, automationSearchCancelled = null, onAutomationSearchComplete = () => {},
  }: {
    navigationSnapshotKey?: string | null;
    startupReadStorage?: Pick<Storage, "getItem">;
    query?: string; initialSources?: string[]; availableSources?: { id: string; name: string; kinds?: string[]; enabled?: boolean; detail?: string }[]; sourceCapabilities?: Record<string, boolean | string>;
    searchSource?: (request: { query: string; sourceIds: string[]; kinds: string[]; cursor?: string | null; limit: number; exactVideoUrl?: boolean; uploaded?: string }) => Promise<SearchPage>;
    enrichSource?: (url: string) => Promise<Candidate>;
    enrichTrack?: (track: Track) => Promise<Track>;
    onArtist?: (artist: ArtistRef, name?: string, linkedArtistRefs?: readonly ArtistRef[], artworkUrl?: string | null) => void; searchArtists?: (query: string) => Promise<ArtistSearchResult[]>; artistLinks?: SearchArtistLinks; federatedArtistSuggestions?: (query: string, signal: AbortSignal, publish: (rows: readonly FederatedArtistSuggestion[]) => void) => Promise<void>; searchSuggestionsEnabled?: boolean; onArtistTrack?: (track: Track) => void; onAlbum?: (album: ArtistReleaseRef) => void; onSearchAlbumYouTube?: (title: string, artist?: string | null) => void; onDownloadAlbum?: (release: ArtistReleaseRef) => void | Promise<void>; onSearchAlbumSoulseek?: (release: ArtistReleaseRef) => void; onTrackAlbum?: (track: Track, fromLibrary?: boolean) => void | Promise<void>;
    loadArtistProfile?: (artist: ArtistRef) => Promise<{ imageUrl?: string | null }>;
    onRemoteResult?: (row: SearchRow) => void;
    onOpenBandcampPlaylist?: (url: string) => void;
    onOpenSpotifyLink?: (link: SpotifyLink) => void;
    onOpenYoutubePlaylist?: (url: string) => void;
    onAddRemotePlaylist?: (row: SearchRow, options: { signal: AbortSignal; onProgress: (message: string) => void }) => Promise<{ partial?: boolean; cancelled?: boolean } | void> | void;
    onPlaylistTracks?: (tracks: Track[]) => Promise<void> | void;
    onDownloadTracks?: (tracks: Track[]) => Promise<void> | void;
    onQueueTracks?: (tracks: Track[], mode: "append" | "next") => void;
    onQueryChange?: (query: string) => void;
    discoveryDestinations?: readonly DiscoveryDestination[];
    onOpenDiscovery?: (destination: DiscoveryDestination, draft: string, target?: DiscoveryTarget) => void;
    /** Phone: another result type is a step Back returns from. */
    onNavigate?: () => void;
    onPlay?: (track: Track, displayedTracks?: Track[], index?: number) => void; onDownload?: (track: Track) => void; onFavorite?: (track: Track) => void; onNext?: (track: Track) => void; onQueue?: (track: Track) => void; onContext?: (track: Track, event: MouseEvent, actions?: SearchTrackActions) => void;
    onPlayChapter?: (parent: Track, candidate: Candidate, chapter: Chapter) => void;
    onQueueChapter?: (parent: Track, candidate: Candidate, chapter: Chapter, mode: "next" | "append") => void;
    onDownloadChapter?: (parent: Track, candidate: Candidate, chapter: Chapter) => void;
    onInfoChapter?: (parent: Track, candidate: Candidate, chapter: Chapter) => void;
    onInspectedChapters?: (hint: SearchPlaybackChapters) => void;
    playingTrack?: Track | null; bufferingTrack?: Track | null; playingTrackId?: string; bufferingTrackId?: string; paused?: boolean; showProviderCounts?: boolean;
    /** Party guest mode: tracks only, queue actions only, and only injected search and suggestion calls. */
    partyButton?: import("svelte").Snippet;
    guest?: boolean;
    /** A web guest the host has not let search their library: no "My library". */
    hideLibrary?: boolean;
    automationSearch?: AutomationSearchRequest | null;
    automationSearchCancelled?: string | null;
    onAutomationSearchComplete?: (report: AutomationSearchReport) => void | Promise<void>;
    searchPreset?: { sourceId: string; kind: SearchKind; requestId: number };
  } = $props();
  /** Guest mode reaches the backend only through `searchSource`; every other command is refused here. */
  const call = (<T,>(command: string, args?: Record<string, unknown>): Promise<T> =>
    guest ? Promise.reject(new Error("Not available to party guests")) : apiCall<T>(command, args)) as typeof apiCall;
  const providerReads = new ProviderReadCancellation(call);
  let preparedResultKey = "";
  // Background pre-resolution of the top visible MusicBrainz recordings. The
  // backend runs it only when background preparation is enabled, one at a
  // time, and a new call (including an empty one) cancels the previous batch.
  function prepareVisibleResults(rows: SearchRow[]) {
    if (guest) return;
    const tracks = searchResultsToPrepare(rows);
    const key = tracks.map(track => track.id).join("|");
    if (key === preparedResultKey) return;
    preparedResultKey = key;
    void call("prepare_search_result_sources", { tracks }).catch(() => {});
  }

  let navigationReady = $state(false);
  let albumSourceMenu = $state<{ row: SearchRow; anchor: { x: number; y: number } } | null>(null);
  function hasSourceMenu(row: SearchRow) {
    return Boolean(row.url || (row.kind === "album" && onSearchAlbumYouTube)
      || (mergedGroupByRow.get(identity(row))?.items.length ?? 0) > 1);
  }
  /** The shared menu of the item's kind, so a result offers what the same item offers elsewhere. */
  function resultMenuGroups(row: SearchRow): ActionGroup[] {
    const alternatives = mergedGroupByRow.get(identity(row))?.items ?? [];
    const release = row.kind === "album" ? rowAlbum(row) : null;
    const type: ItemType = row.track ? "track" : row.kind === "album" ? "album" : row.kind === "playlist" ? "playlist" : "artist";
    const url = row.url;
    return buildActionGroups(type, {
      open: !row.track && nonTrackAction(row) ? () => openNonTrackResult(row) : undefined,
      source: url ? { run: () => { window.open(url, "_blank", "noopener,noreferrer"); }, label: type === "album" ? "Open album source" : type === "playlist" ? "Open original" : "Open on source", className: "source-link" } : undefined,
      download: release && onDownloadAlbum && alternatives.length < 2 ? () => void onDownloadAlbum?.(release) : undefined,
      soulseek: release && onSearchAlbumSoulseek ? () => onSearchAlbumSoulseek?.(release) : undefined,
      searchYouTube: row.kind === "album" && onSearchAlbumYouTube ? () => onSearchAlbumYouTube?.(row.title, release?.credits.map(credit => credit.name).join(" ") || row.subtitle) : undefined,
    }, { hideDisabled: true });
  }
  function openAlbumSourceMenu(row: SearchRow, event: (MouseEvent | KeyboardEvent) & { currentTarget: HTMLElement }) {
    if (guest) return;
    if (!hasSourceMenu(row)) return;
    event.preventDefault();
    const trigger = event.currentTarget;
    const bounds = trigger.getBoundingClientRect();
    const anchor = event instanceof MouseEvent && (event.clientX !== 0 || event.clientY !== 0)
      ? { x: event.clientX, y: event.clientY }
      : { x: bounds.left, y: bounds.bottom };
    albumSourceMenu = { row, anchor };
  }
  let navigationDestroyed = false;
  let navigationRestoreEpoch = 0;
  let navigationAccountScopes: Record<string,string|null> = {};
  let navigationNotice = $state("");
  let artistOpenRequest = 0;
  let searchFormHeight = $state(0);
  let searchElement: HTMLDivElement | null = null;
  let text = $state("");
  let searchHistory = $state<SearchHistoryEntry[]>([]);
  let searchHistoryOpen = $state(false);
  // Phone layout: the sheet holds search options. The local text filter stays with the results.
  let filtersOpen = $state(false);
  let phoneSourceCoverageOpen = $state(false);
  let searchOptionsButton = $state<HTMLButtonElement>();
  let activeFilterBar = $state<HTMLElement>();
  const searchId = $props.id();
  const searchOptionsId = `${searchId}-options`;
  function openSearchOptions() { filtersOpen = true; }
  function closeSearchOptions() {
    closeSourcePicker();
    filtersOpen = false;
    searchOptionsButton?.focus({ preventScroll: true });
  }
  const PREVIEW_ROWS = 5;
  $effect(() => { if (!phone) filtersOpen = false; });
  let searchInputElement: HTMLInputElement | null = null;
  let searchHistoryIndex = $state(-1);
  import { foldedArtistName, groupArtistResults, type ArtistResultInput } from "./lib/artist-result-grouping";
  import ProviderLogo from "./ProviderLogo.svelte";
  import { mergeArtistSuggestions, type FederatedArtistSuggestion } from "./lib/federated-artist-suggestions";
  let artistSuggestions = $state<FederatedArtistSuggestion[]>([]);
  let artistSuggestionController: AbortController | undefined;
  let artistSuggestionIndex = $state(-1);
  let artistSuggestionTimer: ReturnType<typeof setTimeout> | undefined;
  let artistSuggestionRequest = 0;
  let submitted = $state("");
  // svelte-ignore state_referenced_locally
  let kind = $state<SearchKind>(guest ? "tracks" : "all");
  const sources = $derived(availableSources?.length ? availableSources : DEFAULT_SOURCES);
  let searchMode = $state<"online" | "library">("online");
  let sourceChoice = $state("all");
  let mergeCatalogs = $state(true);
  let customSourceIds = $state<string[]>([]);
  let rowsBySource = $state<Record<string, SearchRow[]>>({});
  let lazyArtistArtwork = $state<Record<string, string>>({});
  let lazyArtworkScope = 0;
  let lazyArtworkQueue: { artist: ArtistRef; scope: number }[] = [];
  let lazyArtworkActive = 0;
  let lazyArtworkScheduled = new Set<string>();
  let selectedTrackRows = $state<SearchRow[]>([]);
  let focusedMergedMember = $state<string | null>(null);
  let searchSelectionMode = $state(false);
  let playlistImportBusy = $state<string[]>([]);
  let playlistImportDone = $state<string[]>([]);
  let playlistImportErrors = $state<Record<string, string>>({});
  let playlistImportProgress = $state<Record<string, string>>({});
  const playlistImportControllers = new Map<string, AbortController>();
  let statuses = $state<Record<string, string>>({});
  let errors = $state<Record<string, string>>({});
  let cursors = $state<Record<string, string | null>>({});
  let incompleteSources = $state<Record<string, boolean>>({});
  let overflowRows = $state<Record<string, SearchRow[]>>({});
  let warnings = $state<Record<string, string[]>>({});
  let expanded = $state<Record<string, boolean>>({});
  let recordingCredits = $state<Partial<Record<string, Promise<RecordingCredits>>>>({});
  let collapsedSources = $state<Record<string, boolean>>({});
  let chapterExpanded = $state<Record<string, boolean>>({});
  let chaptersByRow = $state<Record<string, Candidate | "loading" | "none" | "unavailable" | "unknown">>({});
  type SoulseekFolder = { kind?: "peerFolder"; identity: string; peer: string; directory: string; folderName: string; inferredArtist?: string | null; observedFileCount?: number; completeness?: "unknown" };
  let soulseekFolderTracks = $state<Record<string, Track[]>>({});
  let soulseekFolderComplete = $state<Record<string, boolean>>({});
  let soulseekFolderBusy = $state<Record<string, boolean>>({});
  let soulseekFolderErrors = $state<Record<string, string>>({});
  let soulseekFolderRequests: Record<string, number> = {};
  let generation = 0;
  let loadingSourceRequests = $state.raw<Record<string, number>>({});
  let automationGeneration = -1;
  let soulseekSessions: Record<string, string> = {};
  let consumedPageCursors: Record<string, Set<string>> = {};
  let enrichmentQueue: { sourceId: string; row: SearchRow; request: number }[] = [];
  let enrichmentRunning = 0;
  let enrichmentStarted = new Set<string>();
  let lastQueryProp = "";
  let initialized = $state(false);
  let navigationRestorePending = $state(false);
  let lastPresetRequestId = 0;
  let presetRequestPending = $state(false);
  let continueSearch = $state(false);
  let continuePreferenceLoaded = $state(false);
  let autoQueueSearchResults = $state(false);
  let seenSearchRows = new Set<string>();
  let collectingSearch = $state(false);
  let collectionProgress = $state("");
  let collectionRequest = 0;
  let collectionDeadlineTimer: ReturnType<typeof setTimeout> | null = null;
  let collectionDeadlineOwner = 0;
  let collectionSoulseekSource: string | null = null;
  let lastAutomationSearchRequestId = "";
  let activeAutomationSearchId = $state<string | null>(null);
  let activeAutomationSearchRequest = $state<AutomationSearchRequest | null>(null);
  const collectionReads = new ProviderReadCancellation(call);
  const MAX_COLLECTION_RESULTS_PER_ACTION = 10_000;
  const COLLECTION_DEADLINE_MS = 120_000;
  let collectedSort = $state<TrackSortField>("sourceOrder");
  let collectedDirection = $state<SortDirection>("asc");
  let minimumDuration = $state("");
  let uploadedFilter = $state<UploadedFilter>("any");
  let maximumDuration = $state("");
  let releaseFrom = $state(""), releaseTo = $state("");
  const trackControlsApplicable = $derived(["all", "tracks", "videos"].includes(kind));
  const loadedReleaseWindow = $derived(parseReleaseWindow(trackControlsApplicable ? { releaseFrom, releaseTo } : {}));
  const filtersLoadedReleases = $derived(trackControlsApplicable && Boolean(releaseFrom || releaseTo));
  const effectiveSort = $derived(trackControlsApplicable ? collectedSort : "sourceOrder");
  const effectiveDirection = $derived(trackControlsApplicable ? collectedDirection : "asc");
  const uploadApplicable = $derived((kind === "videos" || kind === "tracks") && searchMode === "online" && activeSourceIds().includes("youtube"));

  $effect(() => {
    const initial = initialSources;
    if (!initialized) {
      initialized = true;
      text = initialQuery;
      lastQueryProp = initialQuery;
      const available = new Set(sources.map(source => source.id));
      const validOnline = (ids: unknown) => Array.isArray(ids) ? [...new Set(ids.filter((id): id is string => typeof id === "string" && ONLINE_SOURCE_IDS.includes(id) && available.has(id) && sourceEnabled(id)))] : [];
      let saved: { mode?: unknown; sourceId?: unknown; sourceIds?: unknown; merged?: unknown } | null = null;
      try { saved = JSON.parse((startupReadStorage ?? localStorage).getItem(PREF_KEY) ?? "null"); } catch { /* use defaults */ }
      mergeCatalogs = saved?.merged !== false;
      if (initial) {
        const initialOnline = validOnline(initial);
        if (initial.includes("library") && !initialOnline.length) searchMode = "library";
        else if (initialOnline.length > 1) { searchMode = "online"; sourceChoice = "custom"; customSourceIds = initialOnline; }
        else if (initialOnline.length) { searchMode = "online"; sourceChoice = initialOnline[0]!; }
      } else {
        let restored = false;
        if (saved) {
          if (saved.mode === "library" && available.has("library") && sourceEnabled("library")) { searchMode = "library"; restored = true; }
          else if (saved.mode === "online" && configuredSourceMode(saved.sourceId)) {
            customSourceIds = validOnline(saved.sourceIds);
            sourceChoice = "custom"; searchMode = "online"; restored = true;
          } else if (saved.mode === "online" && (saved.sourceId === "all" || (typeof saved.sourceId === "string" && validOnline([saved.sourceId]).length))) {
            searchMode = "online"; sourceChoice = saved.sourceId as string; restored = true;
          }
        }
        if (!restored) {
          let old: unknown = [];
          try { old = JSON.parse((startupReadStorage ?? localStorage).getItem(OLD_PREF_KEY) ?? "[]"); } catch { old = []; }
          const migratedOnline = validOnline(old);
          if (Array.isArray(old) && old.includes("library") && !migratedOnline.length) searchMode = "library";
          else { searchMode = "online"; sourceChoice = "all"; }
        }
      }
      if (searchMode === "library" && (!available.has("library") || !sourceEnabled("library"))) searchMode = "online";
      if (sourceChoice !== "all" && !configuredSourceMode(sourceChoice) && !validOnline([sourceChoice]).length) sourceChoice = "all";
    }
    if (initialQuery !== lastQueryProp) { lastQueryProp = initialQuery; text = initialQuery; }
  });
  $effect(() => {
    if (!navigationSnapshotKey && !navigationRestorePending) navigationReady = true;
  });
  $effect(() => {
    if (!initialized) return;
    try { localStorage.setItem(PREF_KEY, JSON.stringify({ mode: searchMode, sourceId: sourceChoice, merged: mergeCatalogs, ...(configuredSourceMode(sourceChoice) ? { sourceIds: customSourceIds } : {}) })); } catch { /* storage can be unavailable in private contexts */ }
  });
  $effect(() => {
    if (!continuePreferenceLoaded) return;
    try { localStorage.setItem(CONTINUE_PREF_KEY, String(continueSearch)); } catch { /* storage can be unavailable */ }
  });
  $effect(() => {
    const preset = searchPreset;
    if (!navigationReady || !initialized || !preset || preset.requestId === 0 || preset.requestId === lastPresetRequestId) return;
    lastPresetRequestId = preset.requestId;
    if (preset.sourceId !== "all" && !sourceEnabled(preset.sourceId)) return;
    presetRequestPending = true;
    if (preset.sourceId === "library") searchMode = "library";
    else { searchMode = "online"; sourceChoice = preset.sourceId; }
    kind = currentKind(preset.kind);
    void tick().then(() => {
      if (lastPresetRequestId !== preset.requestId) return;
      submitted = "";
      presetRequestPending = false;
      if (text.trim()) void runSearch();
    });
  });
  onDestroy(() => { navigationDestroyed = true; navigationRestoreEpoch++; lazyArtworkScope++;lazyArtworkQueue=[]; cancelArtistSuggestions(); cancelAutomationSearch(); generation++; collectionRequest++; clearCollectionDeadline(); providerReads.cancelAll(); collectionReads.cancelAll(); void cancelSoulseek(); artistMatchRequest?.abort(); for (const controller of playlistImportControllers.values()) controller.abort(); });

  let searchInputFocused = false;
  function fitSuggestions(list: HTMLElement) {
    const viewport = window.visualViewport;
    if (!viewport) return;
    const fit = () => {
      const anchor = list.parentElement?.getBoundingClientRect();
      if (!anchor) return;
      // Allow for the 4px gap and an 8px margin at the keyboard or screen edge.
      const below = viewport.offsetTop + viewport.height - anchor.bottom - 12;
      const above = anchor.top - viewport.offsetTop - 12;
      const flip = below < 88 && above > below;
      // A sticky form at the top of a scrolling pane clips an upward dropdown.
      if (flip) {
        if (typeof list.showPopover === "function" && !list.hasAttribute("popover")) {
          list.setAttribute("popover", "manual");
          list.showPopover();
        }
        list.style.position = "fixed";
        list.style.width = `${anchor.width}px`;
        list.style.inset = `auto auto ${window.innerHeight - anchor.top + 4}px ${anchor.left}px`;
      } else {
        list.removeAttribute("popover");
        list.style.position = "";
        list.style.width = "";
        list.style.inset = "";
      }
      list.style.maxHeight = `min(260px, 45vh, ${Math.max(0, flip ? above : below)}px)`;
    };
    fit();
    document.addEventListener("scroll", fit, true);
    viewport.addEventListener("resize", fit);
    viewport.addEventListener("scroll", fit);
    return { destroy() {
      document.removeEventListener("scroll", fit, true);
      viewport.removeEventListener("resize", fit);
      viewport.removeEventListener("scroll", fit);
    } };
  }
  function cancelArtistSuggestions() {
    clearTimeout(artistSuggestionTimer);
    artistSuggestionController?.abort();
    artistSuggestionController = undefined;
    artistSuggestionRequest++;
    artistSuggestions = [];
    artistSuggestionIndex = -1;
  }
  function scheduleArtistSuggestions(query: string) {
    cancelArtistSuggestions();
    const lookup = searchArtists;
    const term = query.trim();
    if (!artistSuggestionsAvailable || (!lookup && !federatedArtistSuggestions) || !searchInputFocused || term.length < 2 ||
        [...term].length > 120 || /^(?:[a-z][a-z\d+.-]*:\S|www\.|\S+\.[a-z]{2,}\/)/i.test(term)) return;
    const request = artistSuggestionRequest;
    artistSuggestionTimer = setTimeout(async () => {
      const controller = new AbortController();
      artistSuggestionController = controller;
      const publish = (rows: readonly FederatedArtistSuggestion[]) => {
        if (!controller.signal.aborted && request === artistSuggestionRequest && text.trim() === term && artistSuggestionsAvailable)
          artistSuggestions = mergeArtistSuggestions(artistSuggestions, rows);
      };
      try {
        if (federatedArtistSuggestions) await federatedArtistSuggestions(term, controller.signal, publish);
        else if (lookup) publish((await lookup(term)).slice(0, 6));
      } catch {
        // Suggestions can fail without interrupting an explicit search.
      }
    }, 300);
  }
  function chooseArtistSuggestion(result: FederatedArtistSuggestion) {
    cancelArtistSuggestions();
    if (guest || result.artist.provider === "deezer") {
      text = result.name;
      onQueryChange(text);
      if (phone) searchInputElement?.blur();
      submit();
      return;
    }
    if (result.verifiedLinks?.length) onArtist(result.artist, result.name, result.verifiedLinks);
    else onArtist(result.artist);
  }
  function updateSearchInput(event: Event & { currentTarget: HTMLInputElement }) {
    if (document.activeElement === event.currentTarget) searchInputFocused = true;
    text = event.currentTarget.value;
    searchHistoryIndex = -1;
    searchHistoryOpen = !text.trim() && searchInputFocused && searchHistory.length > 0;
    if ("isComposing" in event && event.isComposing) cancelArtistSuggestions();
    else scheduleArtistSuggestions(text);
    if (text.trim() !== submitted.trim()) {
      cancelSearchTrackSelection();
      cancelAutomationSearch();
      generation++;
      collectionRequest++;
      clearCollectionDeadline();
      collectingSearch = false;
      collectionProgress = "";
      providerReads.cancelAll();
      collectionReads.cancelAll();
      void cancelSoulseek();
      collectionSoulseekSource = null;
      statuses = Object.fromEntries(Object.entries(statuses).map(([id, status]) => [id, status === "Searching…" || status === "Loading more…" ? "Cancelled" : status]));
    }
    onQueryChange(text);
  }
  function rememberCompletedSearch(query: string) {
    searchHistory = addSearchHistoryEntry(searchHistory, { query, kind, mode: searchMode, sourceChoice, customSourceIds: [...customSourceIds], savedAt: Date.now() });
    writeSearchHistory(searchHistory);
  }
  /** A recent search runs at once, with the filters it had. */
  function restoreSearchHistory(entry: SearchHistoryEntry) {
    searchHistoryOpen = false;
    searchHistoryIndex = -1;
    text = entry.query;
    onQueryChange(text);
    kind = currentKind(entry.kind);
    if (entry.mode === "library") {
      if (sourceEnabled("library")) searchMode = "library";
    } else {
      const configured = validConfiguredSources(entry.customSourceIds);
      if (configuredSourceMode(entry.sourceChoice)) { searchMode = "online"; sourceChoice = entry.sourceChoice; customSourceIds = configured; }
      else if (entry.sourceChoice === "all") { searchMode = "online"; sourceChoice = "all"; }
      else if (sourceEnabled(entry.sourceChoice) && ONLINE_SOURCE_IDS.includes(entry.sourceChoice)) { searchMode = "online"; sourceChoice = entry.sourceChoice; }
    }
    if (phone) searchInputElement?.blur();
    submit();
  }
  function removeHistoryEntry(entry: SearchHistoryEntry) {
    searchHistory = removeSearchHistoryEntry(searchHistory, entry.query);
    writeSearchHistory(searchHistory);
    searchHistoryIndex = Math.min(searchHistoryIndex, searchHistory.length - 1);
  }
  function clearSearchHistory() {
    searchHistory = [];
    searchHistoryOpen = false;
    searchHistoryIndex = -1;
    writeSearchHistory(searchHistory);
  }
  /** The ✕ in the search box: the same as deleting the words by hand, with the box ready for the next ones. */
  function clearSearchInput() {
    const input = searchInputElement;
    if (!input) return;
    input.value = "";
    input.dispatchEvent(new Event("input", { bubbles: true }));
    input.focus();
  }

  function closeSearchPopupsOnBlur(event: FocusEvent) {
    const input = event.currentTarget as HTMLInputElement;
    setTimeout(() => {
      if (input.parentElement?.contains(document.activeElement)) return;
      searchInputFocused = false;
      searchHistoryOpen = false;
      cancelArtistSuggestions();
    }, 0);
  }

  /** Go/Enter on a soft keyboard submits the search itself, so it never depends on the form's default button. */
  function submitFromEnter(event: KeyboardEvent) {
    if (event.key !== "Enter" || event.isComposing || event.defaultPrevented) return;
    if (artistSuggestionIndex >= 0 && artistSuggestions.length) return;
    if (searchHistoryOpen && !text.trim() && !phoneStart && searchHistoryIndex >= 0) return;
    event.preventDefault();
    cancelArtistSuggestions();
    searchInputElement?.blur();
    submit();
  }
  function handleSearchInputKeys(event: KeyboardEvent) {
    if (event.isComposing) return;
    if (phone) { submitFromEnter(event); if (event.defaultPrevented) return; }
    if (artistSuggestions.length) {
      const count = artistSuggestions.length;
      if (event.key === "ArrowDown") {
        event.preventDefault();
        artistSuggestionIndex = (artistSuggestionIndex + 1) % count;
      } else if (event.key === "ArrowUp") {
        event.preventDefault();
        artistSuggestionIndex = artistSuggestionIndex < 0 ? count - 1 : (artistSuggestionIndex - 1 + count) % count;
      } else if (event.key === "Enter" && artistSuggestionIndex >= 0) {
        event.preventDefault();
        chooseArtistSuggestion(artistSuggestions[artistSuggestionIndex]!);
      }
    }
    if (event.key === "Escape") {
      if (artistSuggestions.length) event.preventDefault();
      cancelArtistSuggestions();
    }
    if (searchHistoryOpen && !text.trim() && !phoneStart && searchHistory.length) {
      if (event.key === "ArrowDown") { event.preventDefault(); searchHistoryIndex = (searchHistoryIndex + 1) % searchHistory.length; }
      else if (event.key === "ArrowUp") { event.preventDefault(); searchHistoryIndex = (searchHistoryIndex - 1 + searchHistory.length) % searchHistory.length; }
      else if (event.key === "Enter" && searchHistoryIndex >= 0) { event.preventDefault(); restoreSearchHistory(searchHistory[searchHistoryIndex]!); }
      else if (event.key === "Escape") { event.preventDefault(); searchHistoryOpen = false; }
    }
  }
  onMount(async () => {
    // Tapping the Search tab on a phone opens the keyboard straight away.
    if (phone && !initialQuery.trim()) void tick().then(() => searchInputElement?.focus({ preventScroll: true }));
    searchHistory = readSearchHistory(startupReadStorage ?? localStorage);
    try { autoQueueSearchResults = (startupReadStorage ?? localStorage).getItem(AUTO_QUEUE_PREF_KEY) === "true"; } catch { autoQueueSearchResults = false; }
    if (navigationSnapshotKey) return; // App owns the awaited history restoration.
    navigationReady = true;
    try { continueSearch = (startupReadStorage ?? localStorage).getItem(CONTINUE_PREF_KEY) === "true"; } catch { continueSearch = false; }
    continuePreferenceLoaded = true;
    if (automationSearch?.requestId) return;
    if (!initialQuery.trim()) return;
    await tick();
    if (!submitted && text.trim() && !presetRequestPending) void runSearch();
  });

  // Capture only on explicit route navigation, never on playback/scroll ticks.
  function searchNavigationSnapshot() {
    return { controls:{text,submitted,kind,uploadedFilter,searchMode,sourceChoice,mergeCatalogs,customSourceIds:[...customSourceIds],collectedSort,collectedDirection,minimumDuration,maximumDuration,releaseFrom,releaseTo,downloadAvailability,resultFilter,groupBySource,continueSearch,autoQueueSearchResults},
      rowsBySource:{...rowsBySource},overflowRows:{...overflowRows},cursors:{...cursors},
      seenSearchRows:[...seenSearchRows],
      consumed:Object.fromEntries(Object.entries(consumedPageCursors).map(([id,values])=>[id,[...values]])),
      statuses:{...statuses},errors:{...errors},warnings:{...warnings},incompleteSources:{...incompleteSources},
      rowPlaces:[...rowPlaces],expanded:{...expanded},collapsedSources:{...collapsedSources},chapterExpanded:{...chapterExpanded},chaptersByRow:Object.fromEntries(Object.entries(chaptersByRow).filter(([,value])=>value!=="loading")),
      selectedTrackRows:[...selectedTrackRows],searchSelectionMode,collectionProgress,navigationNotice,
      accountScopes:{...navigationAccountScopes},loadedCount:Object.values(rowsBySource).reduce((n,rows)=>n+rows.length,0),
      scroll:searchElement?getScrollTop(searchElement):0,chapterMetadataEvicted:false,needsRefetch:false };
  }
  type SearchNavigationSnapshot = ReturnType<typeof searchNavigationSnapshot>;
  function stripSearchNavigationRows(saved: SearchNavigationSnapshot): SearchNavigationSnapshot {
    return {...saved,rowsBySource:{},overflowRows:{},cursors:{},seenSearchRows:[],consumed:{},statuses:{},errors:{},warnings:{},incompleteSources:{},rowPlaces:[],expanded:{},collapsedSources:{},chapterExpanded:{},chaptersByRow:{},selectedTrackRows:[],searchSelectionMode:false,collectionProgress:"",needsRefetch:true};
  }
  function retainedSearchNavigationRows(saved: SearchNavigationSnapshot): number {
    return Object.values(saved.rowsBySource).reduce((n,rows)=>n+rows.length,0)
      +Object.values(saved.overflowRows).reduce((n,rows)=>n+rows.length,0)
      +Object.values(saved.chaptersByRow).reduce((n,value)=>n+1+(typeof value==="object"?(value.chapters?.length??0):0),0);
  }
  export function captureNavigationSnapshot(key:string):string {
    const wasCollecting=collectingSearch;
    cancelAutomationSearch();generation++;collectionRequest++;clearCollectionDeadline();
    providerReads.cancelAll();collectionReads.cancelAll();void cancelSoulseek();collectionSoulseekSource=null;
    collectingSearch=false;loadingSourceRequests={};enrichmentQueue=[];
    statuses=Object.fromEntries(Object.entries(statuses).map(([id,status])=>[id,["Searching…","Loading more…"].includes(status)?"Cancelled":status]));
    if(wasCollecting)collectionProgress="Collection paused while navigating. Collect more to continue.";
    let snapshot=searchNavigationSnapshot();
    const rowCount=Object.values(snapshot.rowsBySource).reduce((n,rows)=>n+rows.length,0)+Object.values(snapshot.overflowRows).reduce((n,rows)=>n+rows.length,0);
    //Never retain a cursor after truncating its preceding rows. Above the bounded
    //cache budget preserve controls and explicitly require a fresh search.
    if(rowCount>MAX_COLLECTION_RESULTS_PER_ACTION)snapshot=stripSearchNavigationRows(snapshot);
    else if(retainedSearchNavigationRows(snapshot)>MAX_COLLECTION_RESULTS_PER_ACTION){
      //Drop separately fetched heavy chapter metadata, not preceding search rows
      //or their continuation. Chapter details can be expanded again on return.
      snapshot={...snapshot,chaptersByRow:{},chapterExpanded:{},chapterMetadataEvicted:true};
    }
    providerNavigationSnapshots.put({kind:"search-panel",key,accountScope:"search-routes",snapshot,rows:retainedSearchNavigationRows(snapshot),stripRows:stripSearchNavigationRows});
    return key;
  }
  export async function restoreNavigationSnapshot(key:string):Promise<void> {
    const epoch=++navigationRestoreEpoch;navigationReady=false;navigationRestorePending=true;
    lazyArtworkScope++;lazyArtworkQueue=[];lazyArtworkScheduled=new Set();
    cancelAutomationSearch();generation++;collectionRequest++;clearCollectionDeadline();
    providerReads.cancelAll();collectionReads.cancelAll();void cancelSoulseek();
    collectingSearch=false;loadingSourceRequests={};enrichmentQueue=[];
    //Suppress current parent request IDs, not a future global preset left by a
    //different route. A genuinely new request arriving during restore still runs.
    lastPresetRequestId=searchPreset?.requestId??0;
    lastAutomationSearchRequestId=automationSearch?.requestId??"";
    const request=generation;
    const current=()=>!navigationDestroyed&&epoch===navigationRestoreEpoch&&request===generation;
    try {
      const saved=providerNavigationSnapshots.get<SearchNavigationSnapshot>("search-panel",key,"search-routes");
      if(!saved){navigationNotice="Previous search snapshot expired. Search again to reload it.";return;}
      const ids=[...new Set([...Object.keys(saved.rowsBySource),...Object.keys(saved.overflowRows),...Object.keys(saved.cursors)])];
      const scopes=await searchNavigationScopes(call,ids);
      if(!current())return;
      ({text,submitted,searchMode,sourceChoice,collectedSort,collectedDirection,minimumDuration,maximumDuration,continueSearch}=saved.controls);
      ({ releaseFrom = "", releaseTo = "" } = saved.controls);
      kind = currentKind(saved.controls.kind);
      uploadedFilter = saved.controls.uploadedFilter ?? "any";
      mergeCatalogs = saved.controls.mergeCatalogs ?? true;
      if (sourceChoice === "merged") sourceChoice = "custom";
      autoQueueSearchResults = saved.controls.autoQueueSearchResults ?? false;
      downloadAvailability = saved.controls.downloadAvailability ?? "all";
      resultFilter = saved.controls.resultFilter ?? "";
      groupBySource = saved.controls.groupBySource ?? false;
      customSourceIds = validConfiguredSources(saved.controls.customSourceIds);
      lastQueryProp=initialQuery;continuePreferenceLoaded=true;
      //Only a really changed account invalidates rows. A stopped session or unknown scope keeps the public catalog rows.
      const invalid=new Set(ids.filter(id=>searchScopeChanged(saved.accountScopes[id],scopes[id])));
      const retained=<T,>(values:Record<string,T>)=>Object.fromEntries(Object.entries(values).filter(([id])=>!invalid.has(id)));
      rowPlaces=new Map(saved.rowPlaces);holdPlaces=rowPlaces.size>0;
      rowsBySource=retained(saved.rowsBySource);overflowRows=retained(saved.overflowRows);cursors=retained(saved.cursors);
      supplementalArtistLinks = {};
      forgetArtistLinks();
      supplementalReleaseLinks = {};
      catalogLinkRequests = new Set();
      requestCatalogIdentityLinks(request);
      const restoredSeenRows=saved.seenSearchRows??Object.values(saved.rowsBySource).flat().map(identity);
      seenSearchRows=new Set(restoredSeenRows.filter(key=>!invalid.has(key.split(":",1)[0]!)));
      consumedPageCursors=Object.fromEntries(Object.entries(retained(saved.consumed)).map(([id,values])=>[id,new Set(values)]));
      statuses=retained(saved.statuses);errors=retained(saved.errors);warnings=retained(saved.warnings);incompleteSources=retained(saved.incompleteSources);
      //Per-row metadata/selection may reference account-owned results. Clear it
      //as a unit on account uncertainty rather than guessing row ownership.
      expanded=invalid.size?{}:saved.expanded;chapterExpanded=invalid.size?{}:saved.chapterExpanded;chaptersByRow=invalid.size?{}:saved.chaptersByRow;
      collapsedSources=invalid.size?{}:(saved.collapsedSources??{});
      selectedTrackRows=invalid.size?[]:saved.selectedTrackRows;searchSelectionMode=!invalid.size&&saved.searchSelectionMode;
      collectionProgress=invalid.size?"":saved.collectionProgress;navigationAccountScopes=scopes;
      navigationNotice=saved.needsRefetch?"Previous search rows were evicted from memory. Search again to reload them.":invalid.size?"Some search results were cleared because their account changed. Search again to reload them.":saved.chapterMetadataEvicted?"Some cached chapter details were dropped to bound memory. Expand chapters to inspect them again.":saved.navigationNotice;
      if(invalid.size){
        const cleared={...searchNavigationSnapshot(),scroll:saved.scroll,needsRefetch:saved.needsRefetch};
        const rows=retainedSearchNavigationRows(cleared);
        providerNavigationSnapshots.put({kind:"search-panel",key,accountScope:"search-routes",snapshot:cleared,rows,stripRows:stripSearchNavigationRows});
      }
      for(const id of Object.keys(rowsBySource))scheduleInitialMusicBrainzArtwork(id,lazyArtworkScope);
      await tick();if(!current())return;
      requestAnimationFrame(()=>{if(current()&&searchElement)setScrollTop(searchElement,saved.scroll);});
    } finally {if(epoch===navigationRestoreEpoch){navigationRestorePending=false;navigationReady=true;}}
  }

  function sourceEnabled(id: string) { if (id === "library" && hideLibrary) return false; const source = sources.find(item => item.id === id); return Boolean(source) && (id !== "spotify" || source?.enabled === true) && source?.enabled !== false && sourceCapabilities[id] !== false && sourceCapabilities[id] !== "disconnected"; }
  function configuredSourceMode(value: unknown): value is "custom" | "merged" { return value === "custom" || value === "merged"; }
  function validConfiguredSources(ids: unknown) { return Array.isArray(ids) ? [...new Set(ids.filter((id): id is string => typeof id === "string" && ONLINE_SOURCE_IDS.includes(id) && sourceEnabled(id)))] : []; }
  function sourceSupportsKind(sourceId: string, value: SearchKind) {
    const supported = sources.find(item => item.id === sourceId)?.kinds;
    return !supported?.length || sourceKindsOf(value).some(item => supported.includes(item));
  }
  function sourceSupports(id: string) {
    const supported = sources.find(item => item.id === id)?.kinds;
    return !supported?.length || requestedKinds().some(value => supported.includes(value));
  }
  const enabledOnlineSources = $derived(sources.filter(source => ONLINE_SOURCE_IDS.includes(source.id) && sourceEnabled(source.id)));
  const selectedSource = $derived(searchMode === "library" || sourceChoice === "all" || configuredSourceMode(sourceChoice) ? null : enabledOnlineSources.find(source => source.id === sourceChoice) ?? null);
  const visibleKinds = $derived(webDevice.partyPage ?
    kinds.filter(item => item.id === "tracks" || webDevice.partyPage?.catalogPages &&
      (item.id === "all" || searchMode !== "library" && (item.id === "artists" || item.id === "albums"))) : guest ? kinds.filter(item => item.id === "tracks") : searchMode === "library" ? kinds.filter(item => item.id === "all" || item.id === "tracks") : selectedSource ? kinds.filter(item => item.id === kind || sourceSupportsKind(selectedSource.id, item.id)) : kinds);
  const availableDestinations = $derived(onOpenDiscovery && !guest && !webDevice.partyPage ? discoveryDestinations : []);
  const discoveryTypes = $derived(discoveryTypeItems(visibleKinds.map(item => {
    const unsupported = Boolean(selectedSource && !sourceSupportsKind(selectedSource.id, item.id));
    return {
      id: item.id, label: item.label, disabled: unsupported,
      describedby: unsupported ? "unsupported-result-kinds" : undefined,
      title: unsupported ? `${item.label} search is not supported by ${selectedSource?.name}` : undefined,
    };
  }), availableDestinations).map(item => ({ ...item, kind: sectionKind(item.id) })));
  const selectedSourceUnsupportedKinds = $derived(searchMode === "online" && sourceChoice !== "all" && !configuredSourceMode(sourceChoice) && selectedSource
    ? visibleKinds.filter(item => item.id === kind && !sourceSupportsKind(selectedSource.id, item.id))
    : []);
  const selectedSourceUnsupported = $derived(searchMode === "online" && sourceChoice !== "all" && !configuredSourceMode(sourceChoice) && selectedSource && !sourceSupports(selectedSource.id) ? selectedSource : null);
  // This changes only provider section order. Each provider keeps its own relevance order;
  // Playback continuation also follows this same displayed order for continuation playback.
  const displayedSources = $derived.by(() => {
    const available = searchMode === "library"
      ? sources.filter(source => source.id === "library" && sourceEnabled(source.id))
      : (sourceChoice === "all" ? enabledOnlineSources : enabledOnlineSources.filter(source => configuredSourceMode(sourceChoice) ? customSourceIds.includes(source.id) : source.id === sourceChoice)).filter(source => sourceSupports(source.id));
    const place = (id: string) => id === RECORDS_SOURCE ? 2 : Number(id === "musicbrainz");
    return [...available].sort((left, right) => place(left.id) - place(right.id));
  });
  function activeSourceIds() {
    if (searchMode === "library") return sourceEnabled("library") ? ["library"] : [];
    return (sourceChoice === "all" ? enabledOnlineSources.map(source => source.id) : configuredSourceMode(sourceChoice) ? customSourceIds : [sourceChoice]).filter(id => sourceEnabled(id));
  }
  const automationSourceIds = new Set<AutomationSearchSourceId>(["all", "merged", "library", ...ONLINE_SOURCE_IDS as AutomationSearchSourceId[]]);
  const automationKinds = new Set<AutomationSearchKind>(["all", "tracks", "artists", "albums", "videos", "playlists", "profiles", "channels"]);
  function finishAutomationSearch(report: AutomationSearchReport) {
    if (activeAutomationSearchId !== report.requestId) return;
    activeAutomationSearchId = null;
    activeAutomationSearchRequest = null;
    void Promise.resolve(onAutomationSearchComplete(report)).catch(() => {});
  }
  function cancelAutomationSearch() {
    const requestId = activeAutomationSearchId;
    if (!requestId) return;
    const request = activeAutomationSearchRequest;
    finishAutomationSearch({
      requestId,
      status: "cancelled",
      sourceId: request?.requestId === requestId && automationSourceIds.has(request.sourceId) ? request.sourceId : "all",
      kind: request?.requestId === requestId && automationKinds.has(request.kind) ? request.kind : "all",
      resultCounts: {},
      errorCode: "cancelled",
    });
  }
  function automationReport(request: AutomationSearchRequest, status: AutomationSearchReport["status"], resultCounts: Record<string, number>, errorCode?: AutomationSearchErrorCode, sourceCoverage?: AutomationSearchReport["sourceCoverage"]): AutomationSearchReport {
    return { requestId: request.requestId, status, sourceId: request.sourceId, kind: request.kind, resultCounts, ...(errorCode ? { errorCode } : {}), ...(sourceCoverage ? { sourceCoverage } : {}) };
  }
  async function startAutomationSearch(request: AutomationSearchRequest) {
    if (activeAutomationSearchId) cancelAutomationSearch();
    activeAutomationSearchId = request.requestId;
    activeAutomationSearchRequest = request;
    const sourceId = automationSourceIds.has(request.sourceId) ? request.sourceId : "all";
    const kindValue = automationKinds.has(request.kind) ? request.kind : "all";
    const safeRequest = { ...request, sourceId, kind: kindValue } as AutomationSearchRequest;
    const query = typeof request.query === "string" ? request.query.trim() : "";
    if (!request.requestId || request.requestId.length > 128 || !automationSourceIds.has(request.sourceId) || !automationKinds.has(request.kind) || !query || Array.from(query).length > 500) {
      finishAutomationSearch(automationReport(safeRequest, "failed", {}, "invalid_request"));
      return;
    }
    text = query; submitted = query; kind = currentKind(kindValue);
    if (sourceId === "library") searchMode = "library";
    else {
      searchMode = "online";
      if (sourceId === "merged") { groupBySource = false; mergeCatalogs = true; sourceChoice = "custom"; customSourceIds = defaultMergedSourceIds(); }
      else { if (sourceId === "all") mergeCatalogs = false; sourceChoice = sourceId; }
    }
    await tick();
    if (activeAutomationSearchId !== request.requestId) return;
    const multiSource = sourceId === "all" || sourceId === "merged";
    const sourceIds = multiSource
      ? activeSourceIds().filter(id => sourceSupports(id))
      : activeSourceIds().filter(id => id === sourceId && sourceSupports(id));
    if (!sourceIds.length) {
      const hasAny = multiSource ? activeSourceIds().length > 0 : sourceEnabled(sourceId);
      finishAutomationSearch(automationReport(safeRequest, "failed", {}, hasAny ? "source_unavailable" : "no_sources"));
      return;
    }
    await runSearch(undefined, false, collectionRequest, request.requestId);
    if (activeAutomationSearchId !== request.requestId) return;
    const resultCounts = Object.fromEntries(sourceIds.map(id => [id, Math.min(10_000, Math.max(0, Math.floor(rowsBySource[id]?.length ?? 0)))]));
    const failures = sourceIds.filter(id => statuses[id] === "Unavailable");
    const status = failures.length ? "failed" : "complete";
    const sourceCoverage = Object.fromEntries(sourceIds.map(id => {
      const hasMore = Boolean(cursors[id] || overflowRows[id]?.length);
      return [id, { hasMore, incomplete: hasMore || Boolean(incompleteSources[id]) || statuses[id] === "Unavailable" }];
    }));
    finishAutomationSearch(automationReport(safeRequest, status, resultCounts, failures.length ? "request_failed" : undefined, sourceCoverage));
  }
  $effect(() => {
    const request = automationSearch;
    if (!navigationReady || !initialized || !request || !request.requestId || request.requestId === lastAutomationSearchRequestId) return;
    lastAutomationSearchRequestId = request.requestId;
    void startAutomationSearch(request);
  });
  $effect(() => {
    const cancelled = automationSearchCancelled;
    if (cancelled && activeAutomationSearchId === cancelled) {
      const request = activeAutomationSearchRequest;
      const sourceId = request?.requestId === cancelled && automationSourceIds.has(request.sourceId) ? request.sourceId : "all";
      const requestKind = request?.requestId === cancelled && automationKinds.has(request.kind) ? request.kind : "all";
      finishAutomationSearch({ requestId: cancelled, status: "cancelled", sourceId, kind: requestKind, resultCounts: {}, errorCode: "cancelled" });
      generation++; providerReads.cancelAll(); collectionReads.cancelAll();
      statuses = Object.fromEntries(Object.keys(statuses).map(id => [id, "Cancelled"]));
    }
  });
  function changeMode(mode: "online" | "library") {
    if (searchMode === mode) return;
    closeSourcePicker();
    searchMode = mode;
    if (mode === "library" && !["all", "tracks"].includes(kind)) kind = "tracks";
    if (mode === "online" && !enabledOnlineSources.length) return;
    void restartSearch();
  }
  let sourcePickerOpen = $state(false);
  let sourceButton = $state<HTMLButtonElement>();
  let sourcePicker = $state<HTMLDivElement>();
  let pickerLeft = $state(8);
  let pickerTop = $state(8);
  let pickerMaxHeight = $state(300);
  const sourcePickerId = `${searchId}-sources`;
  const selectedSourceIds = $derived(activeSourceIds());
  const artistSuggestionsAvailable = $derived(searchSuggestionsEnabled && !!(searchArtists || federatedArtistSuggestions) && searchMode === "online" && selectedSourceIds.length > 0);
  $effect(() => {
    if (!artistSuggestionsAvailable) cancelArtistSuggestions();
  });
  const selectedSourceNames = $derived(enabledOnlineSources
    .filter(source => selectedSourceIds.includes(source.id))
    .map(source => source.name));
  const sourceSummary = $derived(!selectedSourceNames.length ? "No sources" : sourceChoice === "all" ? "All sources"
    : selectedSourceNames.length > 1 ? `${selectedSourceNames[0]} + ${selectedSourceNames.length - 1}`
    : selectedSourceNames[0]);
  function portalSourcePicker(node: HTMLDivElement) {
    // Inside the phone's modal window it stays put: a list moved to the body would be behind it.
    if (phone) return {};
    const theme = sourceButton && getComputedStyle(sourceButton);
    for (const property of ["--line", "--edge", "--preset-corner", "--surface", "--raised", "--base", "--text", "--muted", "--accent", "--accent-ink",
      "--button-min-height", "--button-radius", "--button-fill", "--button-edge", "--button-hover", "--button-down"]) {
      const value = theme?.getPropertyValue(property);
      if (value) node.style.setProperty(property, value);
    }
    if (theme?.colorScheme) node.style.colorScheme = theme.colorScheme;
    // outside the app shell, so the chosen font is carried over too
    if (theme) node.style.fontFamily = theme.fontFamily;
    document.body.appendChild(node);
    const dismissOnScroll = (event: Event) => {
      if (!(event.target instanceof Node && node.contains(event.target))) closeSourcePicker();
    };
    window.addEventListener("scroll", dismissOnScroll, true);
    return {
      destroy() {
        window.removeEventListener("scroll", dismissOnScroll, true);
        node.remove();
      },
    };
  }
  function closeSourcePicker(restoreFocus = false) {
    sourcePickerOpen = false;
    if (restoreFocus) sourceButton?.focus();
  }
  $effect(() => sourcePickerOpen ? escapeLayer(() => sourcePicker, () => closeSourcePicker(true)) : undefined);
  function dismissSourcePickerOutside(event: Event) {
    if (!sourcePickerOpen || !(event.target instanceof Node)) return;
    if (!sourcePicker?.contains(event.target) && !sourceButton?.contains(event.target)) closeSourcePicker();
  }
  async function toggleSourcePicker() {
    if (sourcePickerOpen) { closeSourcePicker(true); return; }
    if (!sourceButton) return;
    const anchor = sourceButton.getBoundingClientRect();
    pickerLeft = Math.max(8, Math.min(anchor.left, window.innerWidth - 328));
    const below = window.innerHeight - anchor.bottom - 16;
    const above = anchor.top - 16;
    const openBelow = below >= 270 || below >= above;
    pickerMaxHeight = Math.max(40, openBelow ? below : above);
    pickerTop = openBelow ? Math.max(8, anchor.bottom + 6) : 8;
    sourcePickerOpen = true;
    await tick();
    if (!sourcePickerOpen || !sourcePicker) return;
    if (!openBelow) pickerTop = Math.max(8, anchor.top - sourcePicker.getBoundingClientRect().height - 6);
    const firstSource = sourcePicker.querySelector<HTMLInputElement>("input:checked") ??
      sourcePicker.querySelector<HTMLInputElement>("input");
    firstSource?.focus();
  }
  function defaultMergedSourceIds() {
    return enabledOnlineSources.filter(source => !["spotify", "soulseek"].includes(source.id)).map(source => source.id);
  }
  function toggleMergedSources() { mergeCatalogs = !mergeCatalogs; void restartSearch(); }
  function selectSources(requestedIds: string[], restart = true) {
    const ids = enabledOnlineSources.map(source => source.id).filter(id => requestedIds.includes(id));
    const choice = ids.length === enabledOnlineSources.length && ids.length > 1 ? "all" : ids.length === 1 ? ids[0]! : "custom";
    if (sourceChoice === choice && (!configuredSourceMode(choice) ||
      (ids.length === customSourceIds.length && ids.every(id => customSourceIds.includes(id))))) return;
    sourceChoice = choice;
    customSourceIds = configuredSourceMode(choice) ? ids : [];
    if (restart) void restartSearch();
  }
  async function restartSearch() {
    providerReads.cancelAll();
    collectionReads.cancelAll();
    void cancelSoulseek(); collectionSoulseekSource = null;
    if (submitted.trim()) await runSearch();
    else { generation++; collectionRequest++; collectingSearch = false; collectionProgress = ""; cancelSearchTrackSelection(); rowsBySource = {}; statuses = {}; errors = {}; cursors = {}; incompleteSources = {}; warnings = {}; overflowRows = {}; }
  }
  function requestedKinds(): string[] {
    if (guest) return ["track"];
    const requested = sourceKindsOf(kind);
    if (!webDevice.partyPage) return requested;
    const allowed = requested.filter(item => item === "track" || webDevice.partyPage?.catalogPages && (item === "album" || item === "artist"));
    return allowed.length ? allowed : ["track"];
  }
  function identity(row: SearchRow) { return `${row.sourceId}:${row.kind}:${row.id}`; }
  function toggleSelectedSearchTrack(row: SearchRow) {
    const group = mergedMode ? mergedGroupByRow.get(identity(row)) : undefined;
    const memberIds = new Set((group?.items ?? [row]).map(identity));
    if (selectedTrackRows.some(item => memberIds.has(identity(item)))) {
      selectedTrackRows = selectedTrackRows.filter(item => !memberIds.has(identity(item)));
      return;
    }
    const index = loadedSearchTrackRows.indexOf(row);
    const next = [...selectedTrackRows];
    const insertBefore = next.findIndex(item => { const existing = loadedSearchTrackRows.indexOf(item); return existing >= 0 && index >= 0 && existing > index; });
    next.splice(insertBefore < 0 ? next.length : insertBefore, 0, row);
    selectedTrackRows = next;
  }
  function cancelSearchTrackSelection() {
    selectedTrackRows = [];
    searchSelectionMode = false;
  }
  async function addPlaylistResult(row: SearchRow) {
    const key = identity(row);
    if (!onAddRemotePlaylist || playlistImportBusy.includes(key) || playlistImportDone.includes(key)) return;
    const controller = new AbortController(); playlistImportControllers.set(key, controller);
    playlistImportBusy = [...playlistImportBusy, key]; playlistImportErrors = { ...playlistImportErrors, [key]: "" };
    playlistImportProgress = { ...playlistImportProgress, [key]: "Starting playlist import…" };
    try {
      const outcome = await onAddRemotePlaylist(row, { signal: controller.signal, onProgress: message => { playlistImportProgress = { ...playlistImportProgress, [key]: message }; } });
      if (outcome?.cancelled) playlistImportProgress = { ...playlistImportProgress, [key]: "Import canceled. You can retry." };
      else { playlistImportDone = [...playlistImportDone, key]; playlistImportProgress = { ...playlistImportProgress, [key]: outcome?.partial ? "Added with missing items." : "Added to library." }; }
    }
    catch (cause) { playlistImportErrors = { ...playlistImportErrors, [key]: cause instanceof Error ? cause.message : String(cause) }; }
    finally { playlistImportControllers.delete(key); playlistImportBusy = playlistImportBusy.filter(item => item !== key); }
  }
  function cancelPlaylistImport(row: SearchRow) { playlistImportControllers.get(identity(row))?.abort(); }
  function mergeRows(sourceId: string, incoming: SearchRow[], append: boolean) {
    const merged = append ? [...(rowsBySource[sourceId] ?? []), ...incoming] : incoming;
    const unique = new Map<string, SearchRow>();
    for (const row of merged) {
      const artworkUrl = safeArtworkUrl(row.artworkUrl);
      const item = row.track && !safeArtworkUrl(row.track.artworkUrl) && artworkUrl
        ? { ...row, track: { ...row.track, artworkUrl } } : row;
      unique.set(identity(row), item);
    }
    rowsBySource = { ...rowsBySource, [sourceId]: [...unique.values()].filter(row => !guest || (row.kind === "track" && row.track)) };
  }
  // One small probe makes date sorting available even on an undated page.
  // When sorting, refine approximate ties and missing dates in bounded batches.
  function fieldsForUpload(value: unknown) {
    return value && typeof value === "object" ? value : {};
  }
  let dateOwner = -1;
  let attemptedDates = new Set<string>();
  let dateBusy = $state(false);
  $effect(() => {
    const rows = rowsBySource.youtube ?? [];
    const sorting = effectiveSort === "releaseDate";
    if (dateBusy || searchMode !== "online" || !rows.length || navigationDestroyed) return;
    const request = generation;
    if (dateOwner !== request) {
      dateOwner = request;
      attemptedDates = new Set();
    }
    const remaining = (sorting ? 40 : 8) - attemptedDates.size;
    if (remaining <= 0) return;
    const ids = new Set<string>();
    for (const { track } of rows) {
      if (!track || track.provider !== "youtube" || !/^[A-Za-z0-9_-]{11}$/.test(track.providerId)) continue;
      const upload = trackUploadDate(track);
      if (upload && (!upload.approximate || !sorting)) continue;
      if (!attemptedDates.has(track.providerId)) ids.add(track.providerId);
      if (ids.size === remaining) break;
    }
    if (!ids.size) return;
    for (const id of ids) attemptedDates.add(id);
    dateBusy = true;
    void tick().then(async () => {
      if (navigationDestroyed || request !== generation) return;
      const dates = await call<Record<string, string>>("youtube_upload_dates", { videoIds: [...ids] });
      if (navigationDestroyed || request !== generation || !dates) return;
      const current = rowsBySource.youtube ?? [];
      const updated = current.map(row => {
        const track = row.track;
        if (!track || !ids.has(track.providerId)) return row;
        const iso = dates[track.providerId];
        if (!iso || !/^\d{4}-\d{2}-\d{2}$/.test(iso)) return row;
        return { ...row, track: { ...track, provenance: { ...fieldsForUpload(track.provenance), uploadDateIso: iso, uploadDateApproximate: false } } };
      });
      rowsBySource = { ...rowsBySource, youtube: updated };
    }).catch(() => { /* Keep any supplied age if the best-effort lookup fails. */ })
      .finally(() => { dateBusy = false; });
  });

  function queueNewSearchRows(incoming: SearchRow[], request: number) {
    if (!onQueueTracks || request !== generation || navigationDestroyed) return;
    const fresh: Track[] = [];
    for (const row of incoming) {
      if (!row.track || !matchesLoadedRelease(row) || upcomingOnlineResult(row.sourceId, row.track)) continue;
      const key = identity(row);
      if (seenSearchRows.has(key)) continue;
      const group = mergedMode && autoQueueSearchResults ? mergedGroupByRow.get(key) : undefined;
      const queuedGroup = group?.items.some(item => seenSearchRows.has(identity(item)));
      seenSearchRows.add(key);
      if (autoQueueSearchResults && !queuedGroup) {
        const chosen = group ? preferredPlaybackRow(group.items) : row;
        if (chosen.track && matchesLoadedRelease(chosen) && !upcomingOnlineResult(chosen.sourceId, chosen.track)) {
          fresh.push(trackWithSearchChapters(chosen.track, chosen));
        }
      }
    }
    if (fresh.length) onQueueTracks(fresh, "append");
  }
  function setAutoQueueSearchResults(enabled: boolean) {
    autoQueueSearchResults = enabled;
    try { localStorage.setItem(AUTO_QUEUE_PREF_KEY, String(enabled)); } catch { /* preference remains active for this session */ }
  }
  // A source that never answers must not leave the whole search "Searching…" with a Cancel button for good.
  const SOURCE_DEADLINE_MS = 90_000;
  // Above the longest search time the Soulseek server is given (120 s).
  const SOULSEEK_DEADLINE_MS = 150_000;
  const SOURCE_TIMED_OUT = "This source did not answer in time. Retry to ask it again.";
  async function requestSource(query: string, sourceId: string, cursor?: string | null, reads = providerReads, limit = 30): Promise<SearchPage> {
    const activeSources = activeSourceIds();
    const exactVideoUrl = !cursor && kind === "videos" && sourceId === "youtube"
      && activeSources.length === 1 && activeSources[0] === "youtube";
    const uploaded = uploadApplicable && sourceId === "youtube" ? uploadedRequestValue(uploadedFilter) : undefined;
    const policy = { ...(exactVideoUrl ? { exactVideoUrl } : {}), ...(uploaded ? { uploaded } : {}) };
    if (sourceId === RECORDS_SOURCE && sourceChoice === "all") {
      const args = { query, sourceIds: [sourceId], kinds: requestedKinds(), cursor: null, limit: RECORDS_IN_ALL };
      const expired = new AbortController();
      const asked = searchSource ? searchSource(args) : reads.read<SearchPage>("search_source", args, expired.signal);
      return withDeadline(asked, RECORDS_ALL_DEADLINE_MS, SOURCE_TIMED_OUT, () => expired.abort()).then(
        page => ({ ...page, results: page.results?.slice(0, RECORDS_IN_ALL), nextCursor: null, complete: true, warnings: [] }),
        () => ({ sourceId, results: [], complete: true }),
      );
    }
    if (searchSource) return withDeadline(searchSource({ query, sourceIds: [sourceId], kinds: requestedKinds(), cursor, limit, ...policy }), SOURCE_DEADLINE_MS, SOURCE_TIMED_OUT);
    const args = { query, sourceIds: [sourceId], kinds: requestedKinds(), cursor: cursor ?? null, limit, ...policy };
    // Soulseek creates a separately polled job; its dedicated cancellation command owns that lifecycle.
    if (sourceId === "soulseek") return withDeadline(call<SearchPage>("search_source", args), SOURCE_DEADLINE_MS, SOURCE_TIMED_OUT);
    // Collecting more has its own two-minute limit, which cancels its reads.
    if (reads === collectionReads) return reads.read<SearchPage>("search_source", args);
    const expired = new AbortController();
    return withDeadline(reads.read<SearchPage>("search_source", args, expired.signal), SOURCE_DEADLINE_MS, SOURCE_TIMED_OUT, () => expired.abort());
  }
  async function pollSource(sourceId: string, searchId: string): Promise<SearchPage> {
    return withDeadline(call<SearchPage>("poll_search_source", { searchId, sourceId }), SOURCE_DEADLINE_MS, SOURCE_TIMED_OUT);
  }
  async function cancelSoulseek(sourceId = "soulseek") {
    const id = soulseekSessions[sourceId];
    if (!id) return;
    soulseekSessions = { ...soulseekSessions, [sourceId]: "" };
    if (cursors[sourceId] === id) cursors = { ...cursors, [sourceId]: null };
    if (statuses[sourceId] === "Searching Soulseek…") statuses = { ...statuses, [sourceId]: "Cancelled" };
    await call("cancel_slskd_search", { searchId: id }).catch(() => {});
  }
  async function runSearch(appendSource?: string, collection = false, collectionRun = collectionRequest, automationRequestId: string | null = null, collectionBudget?: { used: number }, expand = false, queryOverride?: string) {
    if (!appendSource) cancelSearchTrackSelection();
    if (activeAutomationSearchId && activeAutomationSearchId !== automationRequestId) cancelAutomationSearch();
    const term = (queryOverride ?? (appendSource || expand ? submitted : text)).trim();
    if (!term) return;
    if (appendSource && loadingSourceRequests[appendSource] === generation) return;
    if (!appendSource) {
      lazyArtworkScope++;
      lazyArtworkQueue = [];
      lazyArtworkScheduled = new Set();
      providerReads.cancelAll();
      collectionReads.cancelAll();
      clearCollectionDeadline();
      collectionRequest++;
      collectingSearch = false; collectionProgress = "";
      void cancelSoulseek(); collectionSoulseekSource = null;
      generation++;
      automationGeneration = automationRequestId ? generation : -1;
      prepareVisibleResults([]);
      if (!expand) seenSearchRows = new Set();
      mergedAnchors = new Map(); nextMergedAnchor = 0;
      mergedRowKeysByMember = new Map();
      focusedMergedMember = null;
      supplementalArtistLinks = {};
      forgetArtistLinks();
      supplementalReleaseLinks = {};
      catalogLinkRequests = new Set();
      rowPlaces = new Map(); holdPlaces = false;
      submitted = term;
      rowsBySource = {}; statuses = {}; errors = {}; cursors = {}; incompleteSources = {}; warnings = {}; overflowRows = {}; expanded = {}; collapsedSources = {}; chaptersByRow = {};
      loadingSourceRequests = {}; consumedPageCursors = {};
      enrichmentQueue = []; enrichmentStarted = new Set();
    }
    // More rows of a list that is being read go to its end.
    if (appendSource) holdPlaces = true;
    const request = generation;
    if (collection && appendSource === "soulseek") collectionSoulseekSource = "soulseek";
    const activeIds = activeSourceIds();
    const sourceIds = appendSource ? [appendSource] : activeIds.filter(id => sourceSupports(id));
    for (const sourceId of activeIds.filter(id => !sourceSupports(id))) statuses = { ...statuses, [sourceId]: "Not available for this result type" };
    if (!sourceIds.length) return;
    let scopesPending: Promise<Record<string, string | null>> | null = null;
    if (!appendSource) {
      // Read the account scope concurrently: only the Spotify/YouTube searches wait for it, so public sources
      // are not delayed by a status round trip.
      scopesPending=!guest&&sourceIds.some(id=>id==="spotify"||id==="youtube")?searchNavigationScopes(call,sourceIds):null;
      navigationAccountScopes=Object.fromEntries(sourceIds.map(id=>[id,publicSearchNavigationScope(id)]));navigationNotice="";
      if(scopesPending)void scopesPending.then(scopes=>{if(request===generation&&!navigationDestroyed)navigationAccountScopes=scopes;});
    }
    await Promise.all(sourceIds.map(async sourceId => {
      if(scopesPending&&(sourceId==="spotify"||sourceId==="youtube")){await scopesPending;if(request!==generation||navigationDestroyed)return;}
      loadingSourceRequests = { ...loadingSourceRequests, [sourceId]: request };
      statuses = { ...statuses, [sourceId]: appendSource ? "Loading more…" : "Searching…" };
      errors = { ...errors, [sourceId]: "" };
      try {
        let page: SearchPage;
        const requestedCursor = appendSource ? cursors[sourceId] : null;
        const buffered = appendSource ? overflowRows[sourceId] ?? [] : [];
        if (buffered.length) {
          const actionAllowance = collection ? Math.max(0, MAX_COLLECTION_RESULTS_PER_ACTION - (collectionBudget?.used ?? 0)) : 30;
          const batch = buffered.slice(0, Math.min(30, actionAllowance));
          const left = buffered.slice(batch.length);
          overflowRows = { ...overflowRows, [sourceId]: left };
          if (collectionBudget) collectionBudget.used += batch.length;
          if (batch.length) { mergeRows(sourceId, batch, true); requestCatalogIdentityLinks(request); queueNewSearchRows(batch, request); queueVisibleEnrichment(sourceId, request); scheduleInitialMusicBrainzArtwork(sourceId, lazyArtworkScope); }
          if (collection && (collectionBudget?.used ?? 0) >= MAX_COLLECTION_RESULTS_PER_ACTION) {
            statuses = { ...statuses, [sourceId]: "Collection action limit reached; collect more to continue" };
            return;
          }
          if (left.length) {
            statuses = { ...statuses, [sourceId]: "More results available" };
            return;
          }
          if (!cursors[sourceId]) {
            statuses = { ...statuses, [sourceId]: incompleteSources[sourceId] ? "Incomplete results; no continuation is available" : "Complete" };
            return;
          }
          page = await requestSource(term, sourceId, cursors[sourceId], collection ? collectionReads : providerReads, collection ? Math.max(1, Math.min(30, MAX_COLLECTION_RESULTS_PER_ACTION - (collectionBudget?.used ?? 0))) : 30);
        } else {
          const remaining = collection ? Math.max(1, Math.min(30, MAX_COLLECTION_RESULTS_PER_ACTION - (collectionBudget?.used ?? 0))) : 30;
          page = await requestSource(term, sourceId, appendSource ? cursors[sourceId] : null, collection ? collectionReads : providerReads, remaining);
        }
        if (request !== generation || (collection && collectionRun !== collectionRequest)) {
          // Soulseek's start request creates a server-side job before it returns its id,
          // so an earlier query change may have had nothing to cancel yet.
          if (sourceId === "soulseek" && page.complete === false && page.nextCursor) {
            void call("cancel_slskd_search", { searchId: page.nextCursor }).catch(() => {});
          }
          return;
        }
        // Soulseek polls one active session cursor until completion; it is not a page token.
        if (sourceId !== "soulseek") {
          const consumed = consumedPageCursors[sourceId] ?? new Set<string>();
          if (requestedCursor) consumed.add(requestedCursor);
          consumedPageCursors[sourceId] = consumed;
          if (page.nextCursor && consumed.has(page.nextCursor)) {
            page = { ...page, nextCursor: null, complete: false,
              progress: "Pagination stopped; loaded results kept.",
              warnings: [...(page.warnings ?? []), "The source repeated a page cursor. Loaded results are incomplete; start a new search to retry."] };
          }
        }
        // Rows kept by "See all" stay, unless a date filter now decides what the source returns.
        let append = Boolean(appendSource) || expand && !(uploadApplicable && sourceId === "youtube" && uploadedRequestValue(uploadedFilter));
        const pollUntil = Date.now() + SOULSEEK_DEADLINE_MS;
        while (true) {
          incompleteSources = { ...incompleteSources, [sourceId]: page.complete === false };
          const pageResults = page.results ?? [];
          const actionRemaining = collection ? Math.max(0, MAX_COLLECTION_RESULTS_PER_ACTION - (collectionBudget?.used ?? 0)) : pageResults.length;
          const { accepted: actionRows, overflow: actionOverflow } = takeCollectionRows(pageResults, actionRemaining);
          if (collectionBudget) collectionBudget.used += actionRows.length;
          if (actionOverflow.length) overflowRows = { ...overflowRows, [sourceId]: [...actionOverflow, ...(overflowRows[sourceId] ?? [])] };
          mergeRows(sourceId, actionRows, append);
          requestCatalogIdentityLinks(request);
          queueNewSearchRows(actionRows, request);
          queueVisibleEnrichment(sourceId, request);
          scheduleInitialMusicBrainzArtwork(sourceId, lazyArtworkScope);
          append = true;
          cursors = { ...cursors, [sourceId]: page.nextCursor ?? null };
          warnings = { ...warnings, [sourceId]: page.warnings ?? [] };
          if (collection && (collectionBudget?.used ?? 0) >= MAX_COLLECTION_RESULTS_PER_ACTION) break;
          if (sourceId !== "soulseek" || page.complete !== false || !page.nextCursor) break;
          if (Date.now() >= pollUntil) {
            void call("cancel_slskd_search", { searchId: page.nextCursor }).catch(() => {});
            cursors = { ...cursors, [sourceId]: null };
            page = { ...page, nextCursor: null, progress: "Soulseek did not finish in time; loaded results kept." };
            break;
          }
          soulseekSessions = { ...soulseekSessions, [sourceId]: page.nextCursor };
          statuses = { ...statuses, [sourceId]: "Searching Soulseek…" };
          await new Promise(resolve => setTimeout(resolve, 900));
          if (request !== generation || (collection && collectionRun !== collectionRequest)) return;
          page = await pollSource(sourceId, page.nextCursor);
          if (request !== generation || (collection && collectionRun !== collectionRequest)) return;
        }
        if (sourceId === "soulseek") soulseekSessions = { ...soulseekSessions, [sourceId]: "" };
        if (sourceId === "musicbrainz" && !appendSource && !collection) prepareVisibleResults(rowsBySource[sourceId] ?? []);
        statuses = { ...statuses, [sourceId]: collection && (overflowRows[sourceId]?.length ?? 0) > 0
          ? "Collection limit reached; load more to continue"
          : page.complete === false ? (page.progress || (page.nextCursor ? "More results available" : "Incomplete results; no continuation is available"))
          : page.nextCursor ? "More results available" : "Complete" };
      } catch (error) {
        if (request !== generation || (collection && collectionRun !== collectionRequest)) return;
        const message = error instanceof Error ? error.message : String(error);
        if (sourceId === "soulseek" && /unknown or expired slskd search/i.test(message)) {
          // Keep already loaded rows, but discard the unusable native cursor.
          // Retry then starts a fresh Soulseek search and appends its results.
          cursors = { ...cursors, [sourceId]: null };
          soulseekSessions = { ...soulseekSessions, [sourceId]: "" };
          errors = { ...errors, [sourceId]: "This Soulseek search expired. Loaded results are kept; Retry starts a fresh search." };
          statuses = { ...statuses, [sourceId]: "Search expired" };
          return;
        }
        if (sourceId === "soulseek") void cancelSoulseek(sourceId);
        errors = { ...errors, [sourceId]: message };
        statuses = { ...statuses, [sourceId]: "Unavailable" };
      } finally {
        if (collection && collectionRun === collectionRequest && collectionSoulseekSource === sourceId) collectionSoulseekSource = null;
        if (loadingSourceRequests[sourceId] === request) {
          const next = { ...loadingSourceRequests }; delete next[sourceId]; loadingSourceRequests = next;
        }
      }
    }));
    if (!appendSource && !collection && !automationRequestId && request === generation && sourceIds.some(id => !errors[id] && statuses[id] !== "Unavailable")) rememberCompletedSearch(term);
  }
  function cancel() {
    cancelAutomationSearch();
    generation++; collectionRequest++; clearCollectionDeadline(); collectingSearch = false; collectionProgress = "";
    providerReads.cancelAll(); collectionReads.cancelAll(); void cancelSoulseek(); collectionSoulseekSource = null;
    statuses = Object.fromEntries(Object.keys(statuses).map(id => [id, "Cancelled"]));
  }
  let resultFilter = $state("");
  const durationFilter = $derived({
    ...(resultFilter.trim() ? { query: resultFilter } : {}),
    availability: downloadAvailability,
    ...durationRange(minimumDuration, maximumDuration),
  });
  function matchesLoadedRelease(row: SearchRow): boolean {
    return !filtersLoadedReleases || releaseMatches(searchReleaseDate(row), loadedReleaseWindow);
  }
  const matchingRows = $derived.by(() => displayedSources.flatMap(source => {
    const rows = rowsBySource[source.id] ?? [];
    const candidates = rows.filter((row): row is SearchRow & { track: Track } => Boolean(row.track));
    const matching = new Set(filterTracks(candidates.map(row => row.track), durationFilter));
    return candidates.filter(row => matching.has(row.track) && matchesLoadedRelease(row));
  }));
  // Playback continuation follows the visible provider groups while the loaded
  // dataset remains intact for collection, sorting, selection, and snapshots.
  function upcomingOnlineResult(sourceId: string, track: Track): boolean {
    return searchMode === "online" && sourceId === "youtube" && isUpcomingYouTubeUpload(track);
  }
  // Handles bind to a provider row's position within its group. Another provider
  // can finish loading without invalidating an already inspected occurrence.
  let searchControlRevision = randomUuid();
  let searchControlSnapshot: ReturnType<typeof captureSearchUiControlSnapshot> | undefined;
  const searchControlRows = new Map<string, { groupId: string; groupIndex: number }>();
  function automationSearchScope() {
    if (searchMode === "library") return "library";
    if (mergedMode) return "merged";
    return configuredSourceMode(sourceChoice) ? "all" : sourceChoice;
  }
  // Within one type a source only adds rows after the ones it has.
  function occurrenceGroup(item: { sourceId: string; row: SearchRow }) { return `${mergedMode ? "merged" : item.sourceId}:${resultType(item.row)}`; }
  function syncSearchControlRevision() {
    const snapshot = captureSearchUiControlSnapshot({
      text, submitted, mode: searchMode, source: automationSearchScope(), kind, sort: effectiveSort,
      direction: effectiveDirection, minimumDuration, maximumDuration,
      ...(filtersLoadedReleases ? { releaseFrom, releaseTo } : {}), downloadAvailability, generation,
      collectionRequest, continueSearch,
      visibleSources: [...displayedSources.map(source => source.id), ...(groupedBySource ? Object.keys(collapsedSources).filter(id => collapsedSources[id]) : [])],
      occurrences: playableOccurrences.map(item => ({ groupId: occurrenceGroup(item), rowId: identity(item.row), rowKind: item.row.kind, track: item.track })),
    });
    if (searchControlSnapshot) {
      const extended = extendSearchUiControlSnapshot(searchControlSnapshot, snapshot);
      if (extended) {
        searchControlSnapshot = extended;
        return extended;
      }
      searchControlRevision = randomUuid();
      searchControlRows.clear();
    }
    searchControlSnapshot = snapshot;
    return snapshot;
  }
  function boundedAutomationText(value: unknown, max = 300) {
    if (typeof value !== "string") return "";
    const encoder = new TextEncoder();
    let output = "";
    let bytes = 0;
    for (const character of value) {
      const size = encoder.encode(character).byteLength;
      if (bytes + size > max) break;
      output += character;
      bytes += size;
    }
    return output;
  }
  export function inspectAutomationSearchUi(offset = 0, limit = 100, expiresAtMs = Date.now() + 5_000) {
    if (searchUiControlExpired(expiresAtMs, Date.now())) return { status: "expired" };
    const snapshot = syncSearchControlRevision();
    if (searchUiControlExpired(expiresAtMs, Date.now())) return { status: "expired" };
    const start = Math.max(0, Math.min(1_000_000, Math.floor(offset)));
    const count = Math.max(1, Math.min(200, Math.floor(limit)));
    const end = Math.min(playableOccurrences.length, start + count);
    const rows = playableOccurrences.slice(start, end).map((item, index) => {
      const token = randomUuid();
      const groupId = occurrenceGroup(item);
      const groupIndex = snapshot.groups.get(groupId)!.positions.indexOf(start + index);
      searchControlRows.set(token, { groupId, groupIndex });
      return {
        occurrenceToken: token,
        sourceId: item.sourceId,
        title: boundedAutomationText(item.track.title),
        artist: boundedAutomationText(item.track.artist),
        durationSeconds: (() => { const value = item.track.playbackRange ? item.track.playbackRange.endTime - item.track.playbackRange.startTime : item.track.durationSeconds; return Number.isFinite(value) && Number(value) > 0 ? value : null; })(),
      };
    });
    // Keep the in-memory token table bounded even after repeated inspection.
    while (searchControlRows.size > 1000) searchControlRows.delete(searchControlRows.keys().next().value!);
    const observedAtMs = Date.now();
    if (searchUiControlExpired(expiresAtMs, observedAtMs)) return { status: "expired" };
    return {
      status: "ready", revision: searchControlRevision, observedAtMs, query: boundedAutomationText(submitted, 500),
      mode: searchMode, sourceId: automationSearchScope(),
      queryInputPending: text.trim() !== submitted.trim(),
      kind, continueSearch, total: playableOccurrences.length, offset: start,
      hasMore: displayedSources.some(source => Boolean(cursors[source.id] || overflowRows[source.id]?.length)),
      unavailableSourceIds: displayedSources.filter(source => statuses[source.id] === "Unavailable").map(source => source.id),
      collecting: collectingSearch, rows,
    };
  }
  export async function setAutomationContinueSearch(expectedRevision: string, enabled: boolean, expiresAtMs: number) {
    if (searchUiControlExpired(expiresAtMs, Date.now())) return { status: "expired" };
    syncSearchControlRevision();
    if (searchUiControlExpired(expiresAtMs, Date.now())) return { status: "expired" };
    if (searchControlRevision !== expectedRevision) return { status: "stale", revision: searchControlRevision };
    const appliedAtMs = Date.now();
    if (searchUiControlExpired(expiresAtMs, appliedAtMs)) return { status: "expired" };
    continueSearch = enabled;
    try { localStorage.setItem(CONTINUE_PREF_KEY, String(enabled)); } catch { /* preference remains active for this session */ }
    await tick();
    syncSearchControlRevision();
    return { status: "complete", revision: searchControlRevision, enabled: continueSearch, appliedAtMs };
  }
  export function playAutomationSearchResult(expectedRevision: string, occurrenceToken: string, expiresAtMs: number) {
    if (searchUiControlExpired(expiresAtMs, Date.now())) return { status: "expired" };
    const snapshot = syncSearchControlRevision();
    const revision = searchControlRevision;
    if (searchUiControlExpired(expiresAtMs, Date.now())) return { status: "expired" };
    if (revision !== expectedRevision) return { status: "stale", revision };
    const target = searchControlRows.get(occurrenceToken);
    if (!target) return { status: "stale", revision };
    const position = snapshot.groups.get(target.groupId)?.positions[target.groupIndex];
    const item = position === undefined ? undefined : playableOccurrences[position];
    if (!item || occurrenceGroup(item) !== target.groupId) return { status: "stale", revision };
    const dispatchedAtMs = Date.now();
    if (searchUiControlExpired(expiresAtMs, dispatchedAtMs)) return { status: "expired" };
    // Reuse the exact UI handler so the existing continuation/snapshot rules
    // and duplicate occurrence identity are preserved.
    void playSearchResult(item.track, item.sourceId, item.row, true);
    return { status: "dispatched", revision, sourceId: item.sourceId, dispatchedAtMs };
  }
  const visibleTracks = $derived(new Set<SearchRow>(matchingRows));
  const foldedResultFilter = $derived(searchFold(normalizeTrackText(resultFilter.trim())));
  function matchesLoadedResult(row: SearchRow): boolean {
    if (row.track) return visibleTracks.has(row);
    return !foldedResultFilter || searchFold(`${row.title} ${row.subtitle ?? ""}`).includes(foldedResultFilter);
  }
  const loadedDatasetTracks = $derived(displayedSources.flatMap(source =>
    (rowsBySource[source.id] ?? []).flatMap(row => row.track ? [row.track] : [])));
  const loadedSortSources = $derived(displayedSources.map(source => source.id));
  const loadedSortIncomplete = $derived(Object.values(cursors).some(Boolean) || Object.values(overflowRows).some(rows => rows.length > 0));
  const loadedSortAvailability = $derived(trackSortAvailabilityForSources(loadedDatasetTracks, loadedSortSources, loadedSortIncomplete));
  // A video/set tab can only sort by date when at least one loaded row carries one, even while more pages may load.
  const hasResultDate = $derived(searchMode === "online" && displayedSources.some(source =>
    rowsBySource[source.id]?.some(row => (row.track || row.data) && searchDates(row).date)));
  const releaseDateSortAvailable = $derived(hasResultDate || (loadedSortAvailability.releaseDate && !(kind === "videos" && loadedDatasetTracks.length)));
  const collectedTrackCount = $derived(displayedSources.reduce((total, source) => total + (rowsBySource[source.id] ?? []).filter(row => Boolean(row.track)).length, 0));
  const displayedRowsBySource = $derived(Object.fromEntries(displayedSources.map(source =>
    [source.id, (rowsBySource[source.id] ?? []).filter(matchesLoadedResult)])));
  const shownTrackCount = $derived(Object.values(displayedRowsBySource).reduce((total, rows) => total + rows.filter(row => Boolean(row.track)).length, 0));
  // "Group by source" in the Sort & filter panel; remembered with the other list settings of this device.
  let groupBySource = $state(loadState({ id: "search", groups: ["none", "source"] }).group === "source");
  // The shared Sort & filter controls, reading and writing the panel's own variables (navigation and automation use them).
  const SEARCH_SORTS = [["title", "Title"], ["artist", "Artist"], ["album", "Album"], ["duration", "Duration"], ["releaseDate", "Release date"], ["dateAdded", "Date added"], ["bpm", "BPM"], ["key", "Key"], ["plays", "Plays on service"], ["views", "Views"]] as const;
  const groupSpec: { groups?: ListFilterSpec["groups"] } = $derived(phone || guest || displayedSources.length < 2 ? {} : { groups: ["none", "source"] });
  const searchSpec: ListFilterSpec = $derived(!trackControlsApplicable ? { id: "search", ...groupSpec,  } : {
    ...groupSpec,
    ...trackListSpec({ id: "search", defaultSort: "sourceOrder", downloads: !guest, length: true, release: true,
      sorts: [{ id: "sourceOrder", label: "Best match" }, ...SEARCH_SORTS.map(([id, label]) => id === "releaseDate"
        ? { id, label: hasResultDate && searchMode === "online" ? "Release / upload date" : trackSortOptionLabelForSources(loadedSortAvailability, id, label, loadedSortSources), disabled: !releaseDateSortAvailable }
        : { id, label: trackSortOptionLabelForSources(loadedSortAvailability, id, label, loadedSortSources), disabled: !loadedSortAvailability[id] })] }),
    ...(uploadApplicable ? { extras: [{ id: "uploaded", label: "Uploaded", section: "show" as const, none: "any", choices: UPLOADED_FILTERS.map(({ id, label }) => ({ id, label })) }] } : {}),
  });
  const groupedBySource = $derived(groupBySource && Boolean(searchSpec.groups));
  const mergedMode = $derived(searchMode === "online" && mergeCatalogs && !groupedBySource && (sourceChoice === "all" || configuredSourceMode(sourceChoice)));
  const searchView: ListFilterState = $derived(!trackControlsApplicable ? { ...defaultState(searchSpec), group: groupBySource ? "source" : "none" } : {
    ...fromLegacy(searchSpec, { sort: collectedSort, dir: collectedDirection, availability: downloadAvailability, minDuration: minimumDuration, maxDuration: maximumDuration, releaseFrom, releaseTo }),
    group: groupBySource ? "source" : "none",
    extras: (uploadApplicable ? { uploaded: uploadedFilter } : {}) as Record<string, string>,
  });
  function setSearchView(next: ListFilterState, refreshUploads = true) {
    if (searchSpec.groups && groupBySource !== (next.group === "source")) {
      groupBySource = next.group === "source";
      if (!groupBySource) requestCatalogIdentityLinks(generation);
    }
    if (next.sort !== searchView.sort || next.dir !== searchView.dir) holdPlaces = false;
    if (!trackControlsApplicable) return;
    const vars = toLegacy(next);
    collectedSort = vars.sort as TrackSortField; collectedDirection = vars.dir; downloadAvailability = vars.availability;
    minimumDuration = vars.minDuration; maximumDuration = vars.maxDuration;
    releaseFrom = vars.releaseFrom; releaseTo = vars.releaseTo;
    // "Uploaded" is applied by the source, so a change asks it again.
    const uploaded = next.extras.uploaded as UploadedFilter | undefined;
    if (uploaded && uploaded !== uploadedFilter) { uploadedFilter = uploaded; if (refreshUploads && submitted) void runSearch(); }
  }
  const baseKind: SearchKind = $derived(guest ? "tracks" : "all");
  type SearchFilterChip = { id: string; label: string; clear: () => void; rerunsSearch?: boolean };
  const activeSearchFilters = $derived.by(() => {
    const filters: SearchFilterChip[] = [];
    if (searchMode === "library" && enabledOnlineSources.length) {
      filters.push({ id: "scope", label: "My library", clear: () => { searchMode = "online"; }, rerunsSearch: true });
    }
    if (searchMode === "online" && selectedSourceIds.length < enabledOnlineSources.length) {
      filters.push({ id: "sources", label: `Sources: ${sourceSummary}`, clear: () => { sourceChoice = "all"; customSourceIds = []; }, rerunsSearch: true });
    }
    // On a phone the type button shows the type, so it is not a filter there.
    if (!phone && kind !== baseKind) {
      filters.push({ id: "result-type", label: `Type: ${kinds.find(item => item.id === kind)?.label ?? kind}`, clear: () => { kind = guest ? "tracks" : "all"; }, rerunsSearch: true });
    }
    if (searchMode === "online" && !guest && !mergeCatalogs && !groupedBySource && !selectedSource && selectedSourceIds.length) {
      filters.push({ id: "catalogs", label: "Separate catalogs", clear: () => { mergeCatalogs = true; }, rerunsSearch: true });
    }
    for (const chip of describe(searchSpec, searchView)) {
      if (chip.id === "sort" || chip.id === "group") continue;
      filters.push({
        id: chip.id, label: chip.id === "length" ? `Duration: ${chip.label}` : chip.label,
        clear: () => {
          const next = chip.clear(searchView);
          setSearchView(next, false);
          saveState(searchSpec, next);
        },
        rerunsSearch: chip.id === "extra:uploaded",
      });
    }
    if (resultFilter.trim()) {
      filters.push({ id: "result-text", label: `Results matching “${resultFilter.trim()}”`, clear: () => { resultFilter = ""; } });
    }
    return filters;
  });
  // A wide page shows the source, scope, type and catalog choices in its search row: only list filters get a chip there.
  const ROW_CHOICES = ["scope", "sources", "result-type", "catalogs"];
  const filterChips = $derived(phone ? activeSearchFilters : activeSearchFilters.filter(chip => !ROW_CHOICES.includes(chip.id)));
  const searchOptionsLabel = $derived(activeSearchFilters.length
    ? `Search options, ${activeSearchFilters.length} active filter${activeSearchFilters.length === 1 ? "" : "s"}`
    : "Search options");

  function refreshAfterFilterRemoval() {
    // Editing filters for the visible results does not submit new text in the box.
    if (submitted.trim()) void runSearch(undefined, false, undefined, null, undefined, false, submitted);
  }
  async function removeSearchFilter(chip: SearchFilterChip, button: HTMLButtonElement) {
    const focused = document.activeElement === button;
    const index = filterChips.indexOf(chip);
    chip.clear();
    if (chip.rerunsSearch) refreshAfterFilterRemoval();
    if (!focused) return;
    await tick();
    const remaining = activeFilterBar?.querySelectorAll<HTMLButtonElement>(".search-filter-chip");
    const next = remaining?.[Math.min(Math.max(0, index), remaining.length - 1)];
    (next ?? (phone ? searchOptionsButton : searchInputElement))?.focus({ preventScroll: true });
  }
  // The window's Reset also covers what has no chip: the result text and a changed sort.
  const searchResettable = $derived(activeSearchFilters.length > 0 || Boolean(resultFilter.trim())
    || Boolean(searchSpec.sorts) && (searchView.sort !== defaultState(searchSpec).sort || searchView.dir !== defaultState(searchSpec).dir));
  async function resetSearchOptions() {
    if (searchSpec.sorts) { const next = defaultState(searchSpec); setSearchView(next, false); saveState(searchSpec, next); }
    await resetSearchFilters();
  }
  /** The phone window resets its choices too; a wide page's Reset leaves the search row as it is. */
  async function resetSearchFilters() {
    const restart = filterChips.some(filter => filter.rerunsSearch);
    if (phone) {
      searchMode = enabledOnlineSources.length || !sourceEnabled("library") ? "online" : "library";
      sourceChoice = "all";
      customSourceIds = [];
      mergeCatalogs = true;
    }
    minimumDuration = maximumDuration = "";
    releaseFrom = releaseTo = "";
    downloadAvailability = "all";
    uploadedFilter = "any";
    resultFilter = "";
    saveState(searchSpec, searchView);
    if (restart) refreshAfterFilterRemoval();
    await tick();
    const done = filtersOpen ? document.getElementById(searchOptionsId)?.closest("dialog")?.querySelector<HTMLElement>(".sheet-cancel") : null;
    (done ?? (phone ? searchOptionsButton : searchInputElement))?.focus({ preventScroll: true });
  }

  const searchPages = roundRobinPages();
  const automaticSearchPage = $derived.by(() => {
    const candidates = displayedSources.flatMap(({ id }) => {
      const overflow = overflowRows[id]?.length ?? 0;
      if (id === "soulseek" || groupedBySource && collapsedSources[`${kind}:${id}`] || errors[id] || statuses[id] === "Cancelled"
        || (!cursors[id] && !overflow)) return [];
      return [{ id, progress: `${rowsBySource[id]?.length ?? 0}:${overflow}`, load: () => runSearch(id) }];
    });
    return searchPages(generation, candidates, Boolean(submitted) && navigationReady && !navigationRestorePending
      // A block cut short at five rows does not grow, so the end of the page would stay in view and load without end.
      && !sections.some(previewed)
      && !activeAutomationSearchId && automationGeneration !== generation && !collectingSearch
      && !Object.entries(loadingSourceRequests).some(([id, request]) => id !== "soulseek" && request === generation));
  });
  const sourcesWithMore = $derived(displayedSources.filter(({ id }) => !errors[id] && statuses[id] !== "Cancelled"
    && !statuses[id]?.includes("Searching") && (cursors[id] || overflowRows[id]?.length)));
  const loadingResults = $derived(Object.values(loadingSourceRequests).includes(generation));

  let supplementalArtistLinks = $state<Record<string, string[]>>({});
  // Links the artist page (or this search's own check) has stored, and what the person unlinked, by artist.
  let storedArtistLinks = $state.raw<Record<string, { links: string[]; apart: string[] }>>({});
  let storedArtistReads = new Set<string>();
  let storedReadsPending = $state(0);
  let artistMatchRequest: AbortController | null = null;
  function forgetArtistLinks() {
    artistMatchRequest?.abort(); artistMatchRequest = null;
    storedArtistLinks = {}; storedArtistReads = new Set(); storedReadsPending = 0;
  }
  function readStoredArtistLinks(request: number) {
    if (!artistLinks) return;
    for (const row of Object.values(rowsBySource).flat()) {
      const ref = row.kind === "artist" ? rowArtist(row) : null;
      if (!ref || storedArtistReads.size >= 48 || storedArtistReads.has(artistCatalogKey(ref))) continue;
      storedArtistReads.add(artistCatalogKey(ref));
      storedReadsPending++;
      void artistLinks.stored(ref).then(found => {
        if (request !== generation || navigationDestroyed || !found) return;
        const apart = found.unlinks.flatMap(peer => artistApartKey(artistCatalogUrl(peer)) ?? []);
        const peers = [...found.links, ...(found.autoLinks ?? []).map(link => link.artist)];
        if (!apart.length && !peers.length) return;
        const known = storedArtistLinks[artistCatalogKey(ref)]?.links ?? [];
        storedArtistLinks = { ...storedArtistLinks, [artistCatalogKey(ref)]: { links: [...new Set([...known, artistCatalogUrl(ref), ...peers.map(artistCatalogUrl)])], apart } };
      }).catch(() => undefined).finally(() => { if (request === generation) storedReadsPending--; });
    }
  }
  let supplementalReleaseLinks = $state<Record<string, string[]>>({});
  let catalogLinkRequests = new Set<string>();
  const catalogLinkQueue: { generation: number; run: () => Promise<void> }[] = [];
  let activeCatalogLookups = 0;
  function drainCatalogLookups() {
    while (mergedMode && activeCatalogLookups < 4 && catalogLinkQueue.length) {
      const next = catalogLinkQueue.shift()!;
      if (next.generation !== generation || navigationDestroyed) continue;
      activeCatalogLookups++;
      void next.run().finally(() => {
        activeCatalogLookups--;
        drainCatalogLookups();
      });
    }
  }
  const artistNameTokens = (value: string, fold: (name: string) => string = nominationName) => {
    const name = fold(value);
    return name.replace(/[^\p{L}\p{M}\p{N}]+/gu, " ").trim() || name;
  };
  function artistQueryRelevance(row: SearchRow, term: string) {
    if (!term) return 0;
    const name = artistNameTokens(row.title);
    if (name === term) return 3;
    const withoutArticle = (value: string) => value.replace(/^the /, "");
    if (withoutArticle(name) === withoutArticle(term)) return 2.75;
    const data = row.data as { aliases?: unknown; sortName?: unknown } | null;
    const knownNames = [data?.sortName, ...(Array.isArray(data?.aliases) ? data.aliases : [])];
    if (knownNames.some(value => typeof value === "string" && artistNameTokens(value) === term)) return 2.5;
    if (name.startsWith(`${term} `)) return 2;
    if (` ${name} `.includes(` ${term} `)) return 1;
    return name.startsWith(term) ? 0.5 : 0;
  }
  function requestCatalogIdentityLinks(request: number) {
    if (guest) return;
    if (!mergedMode || !desktop()) return;
    readStoredArtistLinks(request);
    const musicBrainz = rowsBySource.musicbrainz ?? [];
    const others = new Map<string, Set<string>>();
    for (const [id, rows] of Object.entries(rowsBySource)) {
      if (id === "musicbrainz" || id === "soulseek") continue;
      for (const row of rows) {
        if (row.kind !== "artist" && row.kind !== "album") continue;
        const key = `${row.kind}:${nominationName(row.title)}`;
        const providers = others.get(key) ?? new Set<string>();
        providers.add(id);
        others.set(key, providers);
      }
    }
    const matchingCandidates = (resultKind: "artist" | "album") => musicBrainz.filter(row =>
      row.kind === resultKind && others.has(`${row.kind}:${nominationName(row.title)}`));
    const artistTerm = artistNameTokens(submitted);
    const remainingArtists = 4 - [...catalogLinkRequests].filter(key => key.startsWith("artist:")).length;
    const artists = matchingCandidates("artist").sort((a, b) => artistQueryRelevance(b, artistTerm) - artistQueryRelevance(a, artistTerm)).flatMap(row => {
      // Discovery includes cached Lidarr/MusicBrainz relations in data.identityLinks.
      const items = mergedGroupByRow.get(identity(row))?.items;
      const providers = others.get(`artist:${nominationName(row.title)}`)!;
      if (items && [...providers].every(id => items.some(item => item.sourceId === id))) return [];
      const ref = rowArtist(row);
      return ref?.provider === "musicbrainz" ? [{ ...ref, name: row.title }] : [];
    }).filter(ref => !catalogLinkRequests.has(`artist:${ref.id}`)).slice(0, remainingArtists);
    const releases = matchingCandidates("album").flatMap(row => {
      const album = rowAlbum(row);
      return album?.release.provider === "musicbrainz" ? [{ ...album.release, sourceUrl: album.sourceUrl }] : [];
    }).filter(ref => !catalogLinkRequests.has(`album:${ref.id}`)).slice(0, 4);
    for (const ref of artists) catalogLinkRequests.add(`artist:${ref.id}`);
    for (const ref of releases) catalogLinkRequests.add(`album:${ref.id}`);
    async function fetchLinks(command: string, args: Record<string, unknown>): Promise<Record<string, string[]> | undefined> {
      for (let attempt = 0; attempt < 2 && request === generation && !navigationDestroyed && mergedMode; attempt++) {
        try {
          const result = await call<Record<string, string[]>>(command, args);
          return request === generation && !navigationDestroyed ? result : undefined;
        } catch { /* Retry a transient command failure once for this candidate. */ }
      }
    }
    for (const artist of artists) catalogLinkQueue.push({ generation: request, run: async () => {
      const args = { artists: [artist], expandYoutube: false };
      const result = await fetchLinks("catalog_search_identity_links", args);
      if (!result) return;
      supplementalArtistLinks = { ...supplementalArtistLinks, ...result };
      const links = result[`artist:musicbrainz:${artist.id}`] ?? [];
      // Expansion verifies an explicit YouTube channel through the provider's
      // artist header. Keep the already verified direct links visible while it runs.
      if (links.some(link => /^https:\/\/(?:www\.|music\.)?youtube\.com\/channel\//i.test(link))) {
        catalogLinkQueue.push({ generation: request, run: async () => {
          const expanded = await fetchLinks("catalog_search_identity_links", { ...args, expandYoutube: true });
          if (expanded) supplementalArtistLinks = { ...supplementalArtistLinks, ...expanded };
        } });
      }
    } });
    for (const release of releases) {
      catalogLinkQueue.push({ generation: request, run: async () => {
        const result = await fetchLinks("catalog_search_release_links", { releases: [release] });
        if (result) supplementalReleaseLinks = { ...supplementalReleaseLinks, ...result };
      } });
    }
    drainCatalogLookups();
  }
  let playbackMappings = $state<Record<string, string>>({});
  let playbackMappingEpoch = 0;
  let playbackMappingQuery = "";
  let playbackMappingInputs = new Map<string, Track>();
  let checkedPlaybackInputs = new Map<string, Track>();
  let playbackMappingRevision = -1;
  $effect(() => {
    // Source grouping only changes presentation. Reconcile inputs when merging resumes.
    if (groupedBySource) return;
    const revision = searchLibraryRevision;
    const rows = Object.values(rowsBySource).flat();
    const hasYouTubeMusicTracks = rows.some(row => row.kind === "track" && row.sourceId === "youtube-music");
    const candidates = !guest && mergedMode && hasYouTubeMusicTracks
      ? rows.flatMap(row => row.kind === "track" && row.sourceId !== "youtube-music" && row.track
          ? [{ key: identity(row), track: row.track }] : [])
      : [];
    const inputs = new Map(candidates.map(item => [item.key, item.track]));
    const sameSearch = revision === playbackMappingRevision && submitted === playbackMappingQuery;
    if (sameSearch && inputs.size === playbackMappingInputs.size
      && [...inputs].every(([key, track]) => playbackMappingInputs.get(key) === track)) return;
    const epoch = ++playbackMappingEpoch;
    playbackMappings = sameSearch
      ? untrack(() => Object.fromEntries(Object.entries(playbackMappings)
          .filter(([key]) => inputs.has(key) && inputs.get(key) === playbackMappingInputs.get(key))))
      : {};
    checkedPlaybackInputs = sameSearch
      ? new Map([...checkedPlaybackInputs].filter(([key, track]) => inputs.get(key) === track))
      : new Map();
    playbackMappingInputs = inputs;
    playbackMappingQuery = submitted;
    playbackMappingRevision = revision;
    if (!desktop() || !mergedMode || !candidates.length) return;
    const pending = candidates.filter(({ key, track }) => checkedPlaybackInputs.get(key) !== track);
    const current = () => playbackMappingEpoch === epoch && !navigationDestroyed;
    void (async () => {
      for (let offset = 0; offset < pending.length && current(); offset += 64) {
        try {
          const batch = pending.slice(offset, offset + 64);
          const found = await call<(string | null)[]>("catalog_search_verified_playback_links", { tracks: batch.map(item => item.track) });
          if (!current()) return;
          const next = { ...playbackMappings };
          for (const [index, item] of batch.entries()) {
            checkedPlaybackInputs.set(item.key, item.track);
            const video = found[index];
            if (video) next[item.key] = video;
            else delete next[item.key];
          }
          playbackMappings = next;
        } catch { /* Search remains usable without local mapping evidence. */ }
      }
    })();
  });
  const verifiedPlaybackLinks = $derived(verifiedSearchPlaybackLinks(Object.values(rowsBySource).flat(), playbackMappings));
  const catalogIdentities = new WeakMap<SearchRow, { extra?: readonly string[]; stored?: object; playback?: string; value: ReturnType<typeof searchCatalogIdentity> }>();
  function catalogIdentity(row: SearchRow) {
    const ref = row.kind === "artist" ? rowArtist(row) : null;
    const albumRef = row.kind === "album" ? rowAlbum(row)?.release : null;
    const stored = ref ? storedArtistLinks[artistCatalogKey(ref)] : undefined;
    const extra = ref ? supplementalArtistLinks[`artist:${ref.provider}:${ref.id}`]
      : albumRef ? supplementalReleaseLinks[`${albumRef.provider}:${albumRef.id}`] : undefined;
    const cached = catalogIdentities.get(row);
    const playback = verifiedPlaybackLinks[identity(row)];
    if (cached && cached.extra === extra && cached.playback === playback && cached.stored === stored) return cached.value;
    const result = searchCatalogIdentity(row);
    if (isBandcampLabelRow(row)) {
      result.links = [];
      result.canonicalEntityKey = undefined;
    } else {
      if (extra) result.links = [...(result.links ?? []), ...extra];
      if (stored) { result.links = [...(result.links ?? []), ...stored.links]; result.apart = stored.apart; }
    }
    if (playback) result.links = [...(result.links ?? []), playback];
    catalogIdentities.set(row, { extra, playback, stored, value: result });
    return result;
  }
  function preferredPlaybackRow(rows: SearchRow[]) {
    return rows.find(row => row.track?.localAvailability === "available" && !upcomingOnlineResult(row.sourceId, row.track))
      ?? rows.find(row => row.sourceId === "youtube-music" && row.track)
      ?? rows.find(row => row.sourceId === "monochrome" && row.track)
      ?? rows.find(row => row.track && !upcomingOnlineResult(row.sourceId, row.track))
      ?? rows[0]!;
  }
  function representative(rows: SearchRow[]) {
    return rows.find(row => row.track && row.sourceId === "musicbrainz")
      ?? rows.find(row => row.kind === "artist" && rowArtist(row) !== null)
      ?? preferredPlaybackRow(rows);
  }
  const mergedGroups = $derived.by(() => {
    if (!mergedMode) return [];
    if (filtersLoadedReleases) {
      // An identity can appear more than once with different release dates.
      return groupCatalogItems(Object.values(displayedRowsBySource).flat(), catalogIdentity);
    }
    const allowedBySource = new Map(displayedSources.map(source => [
      source.id, new Set((displayedRowsBySource[source.id] ?? []).map(identity)),
    ]));
    return groupCatalogItems(Object.entries(rowsBySource).flatMap(([id, rows]) => {
      const allowed = allowedBySource.get(id);
      return allowed ? rows.filter(row => allowed.has(identity(row))) : [];
    }), catalogIdentity);
  });
  let mergedAnchors = new Map<string, number>();
  let mergedRowKeysByMember = new Map<string, string>();
  let nextMergedAnchor = 0;
  const rankedMergedRows = $derived.by(() => {
    const representatives = new Map<string, SearchRow>();
    const claimedKeys = new Set<string>();
    const orderedGroups = mergedGroups.map(group => {
      let focused = false, anchor = Number.MAX_SAFE_INTEGER;
      for (const item of group.items) {
        const key = identity(item);
        focused ||= key === focusedMergedMember;
        anchor = Math.min(anchor, mergedAnchors.get(key) ?? Number.MAX_SAFE_INTEGER);
      }
      return { group, focused, anchor };
    }).sort((left, right) => Number(right.focused) - Number(left.focused) || left.anchor - right.anchor);
    for (const { group } of orderedGroups) {
      const known = group.items.filter(item => mergedAnchors.has(identity(item)) || rowPlaces.has(identity(item)));
      // A late bridge keeps the first displayed card, even if it arrived second.
      const place = (item: SearchRow) => rowPlaces.get(identity(item)) ?? Number.MAX_SAFE_INTEGER;
      known.sort((a, b) => place(a) - place(b) || (mergedAnchors.get(identity(a)) ?? Infinity) - (mergedAnchors.get(identity(b)) ?? Infinity));
      const row = known[0] ?? representative(group.items);
      const focused = group.items.find(item => identity(item) === focusedMergedMember);
      let stableId = focused
        ? mergedRowKeysByMember.get(identity(focused)) ?? identity(focused)
        : known.length
          ? mergedRowKeysByMember.get(identity(known[0]!)) ?? identity(known[0]!)
          : identity(row);
      if (claimedKeys.has(stableId)) {
        stableId = identity(focused ?? row);
        let collision = 1;
        while (claimedKeys.has(stableId)) stableId = `${identity(row)}:merged:${collision++}`;
      }
      claimedKeys.add(stableId);
      representatives.set(group.key, row);
      for (const item of group.items) mergedRowKeysByMember.set(identity(item), stableId);
    }
    const term = nominationName(submitted);
    const artistTerm = artistNameTokens(submitted);
    const exactArtistTerm = artistNameTokens(submitted, canonicalMatchingText);
    const ordered = activeSourceIds();
    // A transfer never outranks another source's match of the same relevance.
    const sourceOrder = new Map(ordered.map((id, index) => [id, id === RECORDS_SOURCE ? ordered.length : index]));
    const sourcePositions = new Map(Object.values(rowsBySource).flatMap(rows =>
      rows.map((row, index) => [identity(row), index] as const)));
    const unranked = Number.MAX_SAFE_INTEGER;
    const rankExactTracks = kind === "tracks" && collectedSort === "sourceOrder" && collectedDirection === "asc";
    const ranked = mergedGroups.map(group => {
      const row = representatives.get(group.key)!;
      const key = identity(row);
      if (!mergedAnchors.has(key)) mergedAnchors.set(key, nextMergedAnchor++);
      let relevance = 0;
      let artistEvidence = 0;
      let exactArtistSpelling = false;
      let source = unranked;
      let position = unranked;
      if (row.kind === "artist") {
        // A row can keep its display title and key after a late identity link.
        // Rank using every verified member so that title does not hide a better match.
        for (const item of group.items) {
          const match = artistQueryRelevance(item, artistTerm);
          exactArtistSpelling ||= match >= 3 && artistNameTokens(item.title, canonicalMatchingText) === exactArtistTerm;
          const itemSource = sourceOrder.get(item.sourceId) ?? unranked;
          const itemPosition = sourcePositions.get(identity(item)) ?? unranked;
          if (match > relevance || (match === relevance && (itemSource < source || (itemSource === source && itemPosition < position)))) {
            relevance = match;
            source = itemSource;
            position = itemPosition;
          }
        }
        const providers = new Set(group.items.map(item => item.sourceId));
        artistEvidence = providers.size > 1 ? 3
          : group.items.some(item => rowArtist(item)?.provider === "musicbrainz") ? 2
          : group.items.some(item => rowArtist(item)) ? 1 : 0;
        if (relevance >= 2.75 && artistEvidence === 3) relevance += 0.25;
      } else if (term) {
        const values = [row.title, row.subtitle ?? "", row.track?.artist ?? ""];
        const data = row.data as { aliases?: unknown } | null;
        if (Array.isArray(data?.aliases)) values.push(...data.aliases.filter((value): value is string => typeof value === "string"));
        relevance = Math.max(...values.map(value => {
          const name = nominationName(value);
          return name === term ? 3 : name.startsWith(term) ? 2 : name.includes(term) ? 1 : 0;
        }));
        if (rankExactTracks && row.kind === "track" && row.track?.artist.trim() && row.track.title.trim()) {
          const { artist, title } = row.track;
          const version = trackDisplayVersion(row.track);
          // Match the whole credit and version-bearing title as one query.
          if (artistNameTokens(`${artist} ${title} ${version}`) === artistTerm) relevance = 4;
        }
      }
      return { row, relevance, artistEvidence, exactArtistSpelling, source, position, anchor: mergedAnchors.get(key)! };
    });
    const rows = ranked.sort((a, b) => b.relevance - a.relevance
      || b.artistEvidence - a.artistEvidence
      || Number(b.exactArtistSpelling) - Number(a.exactArtistSpelling)
      || a.source - b.source
      || a.position - b.position
      || a.anchor - b.anchor).map(item => item.row);
    return phone ? rows : orderResults(rows, effectiveSort, effectiveDirection);
  });
  const mergedGroupByRow = $derived.by(() => new Map(mergedGroups.flatMap(group =>
    group.items.map(row => [identity(row), group] as const))));
  // Unproven same-name artist cards sit together under a label; they are never merged.
  const artistGrouping = $derived.by(() => {
    const artists = rankedMergedRows.filter(row => row.kind === "artist");
    const placed = keepPlaces(phone ? orderResults(artists, effectiveSort, effectiveDirection) : artists, rowPlaces, holdPlaces, identity);
    const rowByMember = new Map<string, SearchRow>();
    const inputs: ArtistResultInput[] = [];
    const proof: [string, string][] = [];
    for (const row of placed) {
      const items = mergedGroupByRow.get(identity(row))?.items ?? [row];
      items.forEach((item, position) => {
        const id = identity(item);
        rowByMember.set(id, row);
        inputs.push({ id, name: item.title, sourceId: item.sourceId });
        if (position) proof.push([identity(items[0]!), id]);
      });
    }
    const entries = groupArtistResults(inputs, proof);
    const entryByMember = new Map(entries.flatMap(entry => entry.ids.map(id => [id, entry] as const)));
    // Preserve active targets. Once safe, restore adjacency and remember the grouped positions.
    const ordered = interacting ? placed
      : keepPlaces(entries.map(entry => rowByMember.get(entry.ids[0]!)!), rowPlaces, false, identity);
    return { ordered, entryByMember };
  });
  // The first "Possibly the same artist" group of the searched name gets the artist page's check, once per
  // search and for at most two other sources. A proven link merges in place; a name alone never does.
  $effect(() => {
    const { entryByMember, ordered } = artistGrouping;
    if (!artistLinks || guest || !mergedMode || searching || storedReadsPending || !submitted) return;
    untrack(() => {
      if (artistMatchRequest) return;
      const wanted = foldedArtistName(submitted);
      const entry = (row: SearchRow) => entryByMember.get(identity(row));
      const first = ordered.find(row => entry(row)?.possibleGroup != null && foldedArtistName(row.title) === wanted);
      if (!first) return;
      const cards = ordered.filter(row => entry(row)?.possibleGroup === entry(first)!.possibleGroup)
        .sort((a, b) => Number(entry(b)!.leadsPossibleGroup) - Number(entry(a)!.leadsPossibleGroup))
        .map(row => (mergedGroupByRow.get(identity(row))?.items ?? [row]).flatMap(item => rowArtist(item) ?? [])
          .sort((a, b) => Number(b.provider === "musicbrainz") - Number(a.provider === "musicbrainz")));
      const anchor = cards[0]?.[0];
      if (!anchor || !identityProviders.includes(anchor.provider)) return;
      const candidates = cards.slice(1).flatMap(refs => refs.find(ref => identityProviders.includes(ref.provider)
        && !cards[0]!.some(own => own.provider === ref.provider)) ?? []).slice(0, 2);
      if (!candidates.length) return;
      const request = artistMatchRequest = new AbortController();
      const links = artistLinks;
      void (async () => {
        for (const candidate of candidates) {
          const proven = await links.match(anchor, candidate, request.signal).catch(() => false);
          if (request.signal.aborted) return;
          if (!proven) continue;
          const key = artistCatalogKey(anchor);
          const known = storedArtistLinks[key];
          storedArtistLinks = { ...storedArtistLinks, [key]: { apart: known?.apart ?? [],
            links: [...new Set([...(known?.links ?? []), artistCatalogUrl(anchor), artistCatalogUrl(candidate)])] } };
        }
      })();
    });
  });
  // Where every row stands (per type). Answers that come in while the person is in the list go after the rows it has.
  let rowPlaces = new Map<string, number>();
  let interacting = $state(false);
  let holdPlaces = $state(false);
  const sections = $derived.by(() => {
    const places = rowPlaces, hold = holdPlaces;
    // In All, records stay under the other sources' rows, whichever answered first.
    const recordsLast = (rows: SearchRow[]) => sourceChoice !== "all" || effectiveSort !== "sourceOrder" ? rows
      : [...rows.filter(row => row.sourceId !== RECORDS_SOURCE), ...rows.filter(row => row.sourceId === RECORDS_SOURCE)];
    if (mergedMode) return resultSections([{ id: "merged", name: "Merged catalogs", rows: rankedMergedRows }],
      { arrange: rows => rows[0]?.kind === "artist" ? artistGrouping.ordered
        : recordsLast(keepPlaces(phone ? orderResults(rows, effectiveSort, effectiveDirection) : rows, places, hold, identity)) });
    return resultSections(displayedSources.map(source => ({ ...source, rows: rowsBySource[source.id] ?? [] })),
      { shown: matchesLoadedResult, field: effectiveSort, direction: effectiveDirection, bySource: groupedBySource, arrange: rows => recordsLast(keepPlaces(rows, places, hold, identity)) });
  });
  // Names that more than one shown artist row carries: a phone row then says which is which.
  const namesakes = $derived.by(() => {
    const seen = new Set<string>(), twice = new Set<string>();
    if (phone) for (const row of sections.flatMap(section => section.rows)) {
      if (row.kind !== "artist") continue;
      const name = foldedArtistName(row.title);
      (seen.has(name) ? twice : seen).add(name);
    }
    return twice;
  });
  function namesakeLine(row: SearchRow, alternatives: readonly SearchRow[]) {
    if (row.kind !== "artist" || !namesakes.has(foldedArtistName(row.title))) return row.subtitle ?? "";
    const names = [...new Set((alternatives.length ? alternatives : [row]).map(item => sourceName(item.sourceId)))].join(", ");
    return [row.subtitle, names].filter(Boolean).join(" · ");
  }
  function holdRows() {
    if (!holdPlaces && sections.length) holdPlaces = true;
    interacting = true;
  }
  async function releaseRows(event: Event & { currentTarget: HTMLElement }) {
    const container = event.currentTarget;
    await tick();
    interacting = container.matches(":hover, :focus-within");
  }
  function possibleGroup(row?: SearchRow) {
    return mergedMode && row?.kind === "artist" ? artistGrouping.entryByMember.get(identity(row))?.possibleGroup : null;
  }
  function leadsArtistGroup(rows: SearchRow[], index: number) {
    const group = possibleGroup(rows[index]);
    return group != null && possibleGroup(rows[index - 1]) !== group && possibleGroup(rows[index + 1]) === group;
  }
  const searching = $derived(Object.values(statuses).some(status => status.endsWith("…")));
  /** Under "All" a block shows its first rows; a page with nothing but tracks shows them all. */
  function previewed(section: { id: ResultType; rows: SearchRow[] }) {
    return kind === "all" && section.rows.length > PREVIEW_ROWS && (sections.length > 1 || section.id !== "tracks" || searching && searchMode === "online");
  }
  /** "See all" on a wide screen: the tab of that type, starting with the rows that are already here. */
  function openType(type: ResultType) {
    const known = Object.fromEntries(Object.entries(rowsBySource).map(([id, rows]) => [id, rows.filter(row => resultType(row) === type)]));
    const places = rowPlaces;
    if (phone) onNavigate?.();
    chooseKind(type, true);
    rowsBySource = known; rowPlaces = places; holdPlaces = true;
    if (searchElement) setScrollTop(searchElement, 0);
    void tick().then(() => focusType(type));
  }
  function focusType(type: SearchKind) {
    (phone ? typeButton : searchElement?.querySelector<HTMLElement>(`.filters [data-tab-id="${type}"]`))?.focus({ preventScroll: true });
  }
  export function discoveryKinds(): SearchKind[] {
    return visibleKinds.filter(item => !selectedSource || sourceSupportsKind(selectedSource.id, item.id)).map(item => item.id);
  }
  export async function selectDiscoveryKind(next: SearchKind) {
    const item = discoveryTypes.find(type => type.id === next);
    if (!item || ("disabled" in item && item.disabled)) return;
    if (next !== kind) chooseKind(next);
    await tick();
    focusType(next);
  }
  /** What was typed on another discovery page comes along; nothing is searched until it is submitted. */
  export function setDiscoveryDraft(value: string) {
    if (!value.trim() || value === text) return;
    text = value;
    onQueryChange(text);
  }
  function selectType(id: string) {
    if (isDiscoveryDestination(id)) onOpenDiscovery?.(id, text);
    else if (id !== kind) {
      if (phone) onNavigate?.();
      chooseKind(id as SearchKind);
    }
  }
  let typeButton = $state<HTMLButtonElement>();
  /** Before a search the phone page is the box with recent searches, types and the other places to look. */
  const phoneStart = $derived(phone && !submitted && !text.trim());
  const startTypes = $derived(discoveryTypes.filter(item => item.id !== "all" && !isDiscoveryDestination(item.id) && !("disabled" in item && item.disabled)));
  const showRecent = $derived(!text.trim() && !submitted && !searchHistoryOpen && searchHistory.length > 0 && !guest && !webDevice.partyPage);
  // Counts are the loaded rows of a type that this search asked for; no totals are guessed.
  const phoneTypeChoices = $derived(discoveryTypes.map(item => ({ id: item.id, label: item.label, disabled: "disabled" in item ? Boolean(item.disabled) : false,
    title: "title" in item ? item.title as string | undefined : undefined, describedby: "describedby" in item ? item.describedby as string | undefined : undefined,
    count: submitted && (kind === "all" || kind === item.id) ? sections.find(section => section.id === item.id)?.rows.length : undefined })));
  const sourceFailed = $derived(submitted !== "" && displayedSources.some(({ id }) => Boolean(errors[id])));
  function chooseKind(next: SearchKind, expand = false) {
    if (kind !== next) cancelSearchTrackSelection();
    kind = next;
    if (submitted) void runSearch(undefined, false, undefined, null, undefined, expand);
  }
  function isSearchTrackSelected(row: SearchRow) {
    if (selectedTrackRows.includes(row)) return true;
    if (!mergedMode) return false;
    const group = mergedGroupByRow.get(identity(row));
    return Boolean(group?.items.some(item => selectedTrackRows.some(selected => identity(selected) === identity(item))));
  }
  function noteMergedFocus(row: SearchRow) {
    if (mergedMode) focusedMergedMember = identity(row);
  }
  function resolvePlaybackRow(row: SearchRow): SearchRow {
    const group = mergedGroupByRow.get(identity(row));
    return group ? preferredPlaybackRow(group.items) : row;
  }
  const ownershipVisibility = createOwnershipVisibility();
  const albumOwnership = albumOwnershipCounts(() => displayedSources.flatMap(source =>
    (rowsBySource[source.id] ?? []).flatMap(row => {
      const release = row.kind === "album" ? rowAlbum(row) : null;
      if (!release || !ownershipVisibility.has(release.sourceUrl)) return [];
      const tracks = releaseRecordingIdentities(release);
      return tracks.length ? [{ key: release.sourceUrl, tracks, total: release.trackCount }] : [];
    })), 150);
  const searchOwnership = createOwnershipCache(call);
  let searchLibraryMembership = $state<Set<string>>(new Set());
  let ownedLocalCopies = $state<Track[]>([]);
  const visibleLocalCopies = $derived(filtersLoadedReleases
    ? ownedLocalCopies.filter(track => releaseMatches(track.releaseDate, loadedReleaseWindow))
    : ownedLocalCopies);
  let preferredLocalByTrack = $state(new Map<string, Track>());
  let searchLibraryRevision = $state(0);
  $effect(() => {
    void searchLibraryRevision;
    const mode = searchMode;
    const tracks = displayedSources.flatMap(source =>
      (rowsBySource[source.id] ?? []).flatMap(row => row.track ? [row.track] : []));
    let current = true;
    if (!tracks.length) {
      searchLibraryMembership = new Set();
      ownedLocalCopies = [];
      preferredLocalByTrack = new Map();
    } else if (desktop() && !guest) {
      void searchOwnership.read(tracks).then(async decisions => {
        if (!current) return;
        searchLibraryMembership = ownedTrackIds(tracks, decisions);
        const copies = mode === "online" ? await readOwnedLocalCopies(call, decisions) : [];
        if (!current) return;
        ownedLocalCopies = copies;
        const byAsset = new Map(copies.map(copy => [copy.assetId, copy]));
        preferredLocalByTrack = new Map(decisions.flatMap((decision, index) => {
          const local = decision?.status === "owned" ? byAsset.get(decision.localAssetId) : null;
          return local ? [[tracks[index].id, local] as const] : [];
        }));
      }).catch(() => {
        if (current) {
          ownedLocalCopies = [];
          preferredLocalByTrack = new Map();
        }
      });
    }
    return () => { current = false; };
  });
  $effect(() => {
    const refresh = () => { searchOwnership.clear(); searchLibraryRevision++; };
    window.addEventListener("library-changed", refresh);
    window.addEventListener("ownership-changed", refresh);
    return () => {
      window.removeEventListener("library-changed", refresh);
      window.removeEventListener("ownership-changed", refresh);
    };
  });
  const orderedRows = $derived(sections.flatMap(section => section.groups
    ? section.groups.flatMap(group => collapsedSources[`${section.id}:${group.id}`] ? [] : group.rows) : section.rows));
  const playableOccurrences = $derived(orderedRows.map(row => mergedMode ? resolvePlaybackRow(row) : row)
    .flatMap(row => row.track && !upcomingOnlineResult(row.sourceId, row.track)
      ? [{ sourceId: row.sourceId, row, track: row.track }] : []));
  const canQueueResults = $derived(Boolean(trackControlsApplicable && onQueueTracks && playableOccurrences.length));
  function queueResults() { onQueueTracks?.(playableOccurrences.map(({ track, row }) => trackWithSearchChapters(track, row)), "append"); }
  // The ⋯ menu at the end of the results bar. Switches live in the menu component.
  let coverageAsked = $state(false);
  const searchMoreGroups: ActionGroup[] = $derived.by(() => {
    const entries: ActionEntry[] = [];
    const entry = (id: string, label: string, icon: MenuIconName, disabled: boolean, run: () => void): ActionEntry => ({ id, label, icon, disabled, run, destructive: false, primary: false });
    if (phone && canQueueResults) entries.push(entry("queue-results", "Queue results", "queue", false, queueResults));
    if (onPlaylistTracks && loadedSearchTrackRows.length && !searchSelectionMode) entries.push(entry("select-search-tracks", "Select tracks", "select", false, () => searchSelectionMode = true));
    if (!phone && (Object.values(cursors).some(Boolean) || Object.values(overflowRows).some(rows => rows.length > 0))) entries.push(entry("collect-more", "Collect more tracks", "plus", collectingSearch, () => void collectMoreSearchResults()));
    if (!phone && submitted && displayedSources.length) entries.push(entry("source-status", coverageAsked ? "Hide source status" : "Source status", "info", false, () => coverageAsked = !coverageAsked));
    return entries.length ? [{ id: "info", title: "Results", entries }] : [];
  });
  const searchMoreItems = $derived(trackControlsApplicable && (searchMoreGroups.length > 0 || !guest || Boolean(onQueueTracks)));
  function queueSearchTrack(track: Track, row: SearchRow): Track {
    const playback = resolvePlaybackRow(row);
    return trackWithSearchChapters(playback.track ?? track, playback);
  }
  function playbackDisplayTrack(current: Track | null, currentId: string, display: Track, variants: SearchRow[]): Track | null {
    return variants.some(item => item.track?.id === (current?.id || currentId)) ? display : current;
  }
  function resultKey(row: SearchRow) {
    return mergedMode ? mergedRowKeysByMember.get(identity(row)) ?? identity(row) : identity(row);
  }
  function sourceName(sourceId: string) { return sources.find(source => source.id === sourceId)?.name ?? sourceId; }

  const navigableSearchCards = $derived(orderedRows.filter(row =>
      !row.track && ((row.kind === "playlist" && ["spotify", "youtube"].includes(row.sourceId)) ||
        (row.kind === "channel" && row.sourceId === "youtube"))));
  const SEARCH_CARD_TOKEN_TTL_MS = 30_000;
  let searchCardSnapshot: { signature: string; revision: string } | undefined;
  const searchCardTokens = new Map<string, { index: number; expiresAtMs: number }>();

  function syncSearchCardRevision() {
    const signature = JSON.stringify([text, submitted, searchMode, sourceChoice, kind, generation,
      navigableSearchCards.map(row => [row.sourceId, row.kind, row.id, row.title, row.url])]);
    if (searchCardSnapshot?.signature !== signature) {
      searchCardSnapshot = { signature, revision: randomUuid() };
      searchCardTokens.clear();
    }
    return searchCardSnapshot.revision;
  }

  export function inspectAutomationSearchCards(offset = 0, limit = 100, expiresAtMs = Date.now() + 5_000) {
    if (searchUiControlExpired(expiresAtMs, Date.now())) return { status: "expired" };
    const revision = syncSearchCardRevision();
    const start = Math.max(0, Math.min(1_000_000, Math.floor(offset)));
    const count = Math.max(1, Math.min(200, Math.floor(limit)));
    const observedAtMs = Date.now();
    if (searchUiControlExpired(expiresAtMs, observedAtMs)) return { status: "expired" };
    for (const [token, entry] of searchCardTokens) {
      if (searchUiControlExpired(entry.expiresAtMs, observedAtMs)) searchCardTokens.delete(token);
    }
    const cards = navigableSearchCards.slice(start, start + count).map((row, index) => {
      const cardToken = randomUuid();
      searchCardTokens.set(cardToken, { index: start + index, expiresAtMs: observedAtMs + SEARCH_CARD_TOKEN_TTL_MS });
      return { cardToken, sourceId: row.sourceId, kind: row.kind, title: boundedAutomationText(row.title) };
    });
    while (searchCardTokens.size > 1000) searchCardTokens.delete(searchCardTokens.keys().next().value!);
    const groups = mergedMode ? orderedRows.slice(start, start + Math.min(40, count)).map(row => {
      const items = mergedGroupByRow.get(identity(row))?.items ?? [row];
      return {
        kind: row.kind,
        title: boundedAutomationText(row.title),
        memberCount: items.length,
        members: items.slice(0, 24).map(item => ({
          sourceId: item.sourceId,
          title: boundedAutomationText(item.title, 160),
          subtitle: boundedAutomationText(item.subtitle ?? "", 160),
        })),
      };
    }) : [];
    return { status: "ready", revision, observedAtMs, total: navigableSearchCards.length, offset: start, cards,
      ...(mergedMode ? { groups, groupTotal: orderedRows.length } : {}) };
  }

  export function openAutomationSearchCard(expectedRevision: string, cardToken: string, expiresAtMs: number) {
    if (searchUiControlExpired(expiresAtMs, Date.now())) return { status: "expired" };
    const revision = syncSearchCardRevision();
    const dispatchedAtMs = Date.now();
    if (searchUiControlExpired(expiresAtMs, dispatchedAtMs)) return { status: "expired" };
    if (revision !== expectedRevision) return { status: "stale", revision };
    const target = searchCardTokens.get(cardToken);
    if (!target) return { status: "stale", revision };
    searchCardTokens.delete(cardToken);
    if (searchUiControlExpired(target.expiresAtMs, dispatchedAtMs)) return { status: "expired" };
    const row = navigableSearchCards[target.index];
    if (!row) return { status: "stale", revision };
    openNonTrackResult(row);
    return { status: "dispatched", revision, sourceId: row.sourceId, kind: row.kind, dispatchedAtMs };
  }
  const loadedSearchTrackRows = $derived(sections.flatMap(section => section.rows).filter(row => row.track));
  const selectedLoadedSearchRows = $derived(loadedSearchTrackRows.filter(isSearchTrackSelected));
  const selectedSearchTracks = $derived(selectedLoadedSearchRows
    .flatMap(row => row.track ? [row.track] : []));
  const selectedDownloadTracks = $derived(selectedLoadedSearchRows.map(row => resolvePlaybackRow(row).track ?? row.track!));
  /** The same action list as every other track list: only what Search can do. */
  const searchSelectionActions = $derived.by(() => {
    const actions: Partial<Record<TrackActionId, () => void | Promise<void>>> = {};
    if (onQueueTracks) actions.queue = () => onQueueTracks(selectedLoadedSearchRows.flatMap(row => row.track ? [queueSearchTrack(row.track, row)] : []), "append");
    if (onPlaylistTracks) actions.playlist = () => onPlaylistTracks(selectedSearchTracks);
    if (!webDevice.party && onDownloadTracks) actions.download = () => onDownloadTracks(selectedDownloadTracks);
    if (webDevice.canZip && !webDevice.active?.guest) actions.zip = () => void webDevice.downloadSelection(selectedDownloadTracks);
    actions.selectAll = () => { selectedTrackRows = loadedSearchTrackRows; };
    actions.invert = () => { selectedTrackRows = loadedSearchTrackRows.filter(row => !isSearchTrackSelected(row)); };
    return actions;
  });
  function searchPlaybackChapters(track: Track, row: SearchRow, candidate = chapterState(row)): SearchPlaybackChapters | undefined {
    if (row.sourceId !== "youtube" || track.provider !== "youtube" || track.playbackRange) return;
    if (typeof candidate !== "object" || candidate.provider !== "youtube"
      || candidate.id !== `youtube:${track.providerId}` || !/^[\w-]{11}$/.test(track.providerId)) return;
    const chapters = usableChapters(candidate)
      .filter(chapter => !isPlaceholderChapterTitle(chapter.title))
      .slice(0, 200)
      .map(({ id, title, startTime, endTime }) => ({ id, title, startTime, endTime }));
    if (chapters.length) return { videoId: track.providerId, chapters };
  }
  function trackWithSearchChapters(track: Track, row: SearchRow): Track {
    const hint = searchPlaybackChapters(track, row);
    if (!hint) return track;
    const provenance = track.provenance && typeof track.provenance === "object" ? track.provenance : {};
    return { ...track, provenance: { ...provenance, searchPlaybackChapters: hint } };
  }
  function selectMonochromeSearchSource(track: Track, sourceId?: string): Track {
    if (sourceId !== "monochrome" || track.provider !== sourceId) return track;
    const provenance = track.provenance && typeof track.provenance === "object"
      ? track.provenance as Record<string, unknown> : {};
    if (provenance.sourceKind !== "audioSearch" || !provenance.audioCandidate || typeof provenance.audioCandidate !== "object") return track;
    const candidate = provenance.audioCandidate as Candidate;
    const url = `https://tracks.monochrome.st/track/${track.providerId}`;
    if (track.sourceUrl !== url || track.id !== `monochrome:${track.providerId}` ||
        candidate.provider !== sourceId || candidate.url !== url || !isLinkedAudioSearchCandidate(track, candidate)) return track;
    // Playing this result selects its exact audio source for this queue entry.
    return { ...track, provenance: { ...provenance, userSelectedSource: true } };
  }
  function publishInspectedChapters(row: SearchRow, track: Track, candidate?: Candidate) {
    if (!onInspectedChapters || (playingTrack?.id ?? playingTrackId) !== track.id) return;
    const hint = searchPlaybackChapters(track, row, candidate);
    if (hint) onInspectedChapters(hint);
  }
  async function playSearchResult(track: Track, sourceId?: string, row?: SearchRow, explicitSource = false) {
    if (row && !explicitSource && mergedMode) {
      row = resolvePlaybackRow(row);
      sourceId = row.sourceId;
      track = row.track ?? track;
    }
    if (sourceId && upcomingOnlineResult(sourceId, track)) return;
    let playing = selectMonochromeSearchSource(row ? trackWithSearchChapters(track, row) : track, sourceId);
    if (explicitSource && sourceId === "youtube-music" && playing.provider === "youtube") {
      playing = { ...playing, provenance: { ...(playing.provenance ?? {}), userSelectedSource: true } };
    }
    const selection = playing.provenance as { userSelectedSource?: boolean } | null;
    if (!explicitSource && !selection?.userSelectedSource) playing = preferredLocalByTrack.get(track.id) ?? playing;
    if (!continueSearch) { onPlay?.(playing); return; }
    let index = sourceId && row ? playableOccurrences.findIndex(item => item.sourceId === sourceId && item.row === row) : -1;
    if (index < 0 && row && mergedMode) { const group = mergedGroupByRow.get(identity(row)); index = playableOccurrences.findIndex(item => group?.items.includes(item.row)); }
    if (index < 0) index = playableOccurrences.findIndex(item => item.track === track);
    let queue = playableOccurrences.map(item => trackWithSearchChapters(item.track, item.row));
    if (index < 0) { queue = [playing, ...queue]; index = 0; }
    else queue[index] = playing;
    onPlay?.(playing, queue, index);
  }
  async function collectMoreSearchResults() {
    const request = ++collectionRequest;
    const started = Date.now();
    collectingSearch = true;
    collectionProgress = "Collecting more search results…";
    clearCollectionDeadline();
    collectionDeadlineOwner = request;
    collectionDeadlineTimer = setTimeout(() => {
      if (collectionDeadlineOwner === request) {
        collectionDeadlineTimer = null;
        collectionDeadlineOwner = 0;
        stopCollection(request, "Collection stopped at the two-minute limit; loaded results kept.");
      }
    }, COLLECTION_DEADLINE_MS);
    try {
      const budget = { used: 0 };
      let total = collectedTrackCount;
      while (request === collectionRequest && budget.used < MAX_COLLECTION_RESULTS_PER_ACTION && Date.now() - started < COLLECTION_DEADLINE_MS) {
        const pending = displayedSources.filter(source => (cursors[source.id] || overflowRows[source.id]?.length) && statuses[source.id] !== "Searching…" && statuses[source.id] !== "Loading more…");
        if (!pending.length) break;
        let advanced = false;
        for (const source of pending) {
          if (request !== collectionRequest || budget.used >= MAX_COLLECTION_RESULTS_PER_ACTION || Date.now() - started >= COLLECTION_DEADLINE_MS) break;
          const before = cursors[source.id];
          const beforeOverflow = overflowRows[source.id]?.length ?? 0;
          await runSearch(source.id, true, request, null, budget);
          if (request !== collectionRequest) break;
          if (cursors[source.id] !== before || (overflowRows[source.id]?.length ?? 0) < beforeOverflow) advanced = true;
          total = collectedTrackCount;
          collectionProgress = `Collected ${total.toLocaleString()} tracks…`;
        }
        if (!advanced) break;
      }
    } finally {
      if (collectionDeadlineOwner === request) clearCollectionDeadline();
      if (request === collectionRequest) { collectingSearch = false; collectionProgress = ""; }
    }
  }
  function clearCollectionDeadline() {
    if (collectionDeadlineTimer !== null) clearTimeout(collectionDeadlineTimer);
    collectionDeadlineTimer = null; collectionDeadlineOwner = 0;
  }
  function stopCollection(request: number, message: string) {
    if (request !== collectionRequest) return;
    collectionRequest++;
    clearCollectionDeadline();
    collectionReads.cancelAll();
    if (collectionSoulseekSource) { void cancelSoulseek(collectionSoulseekSource); collectionSoulseekSource = null; }
    collectingSearch = false;
    collectionProgress = message;
    statuses = Object.fromEntries(Object.entries(statuses).map(([id, status]) => [id, status === "Loading more…" ? "Collection stopped; loaded results kept" : status]));
  }
  function cancelCollection() { stopCollection(collectionRequest, "Collection cancelled; loaded results kept."); }
  function rowArtist(row: SearchRow): ArtistRef | null {
    const data = row.data as Record<string, unknown> | null;
    if (row.kind === "artist" && row.sourceId === "bandcamp") return row.url ? nativeBandcampArtist(row.url) : null;
    if (row.kind === "artist" && row.sourceId === "spotify") {
      const id = row.id.replace(/^spotify:(?:artist:)?/, "");
      if (/^[A-Za-z0-9]{22}$/.test(id)) return { provider: "spotify", id };
    }
    const ref = (data?.artist ?? data?.ref ?? data) as ArtistRef | undefined;
    return ref && ["musicbrainz", "discogs", "monochrome", "youtube-music", "spotify"].includes(ref.provider) && typeof ref.id === "string" ? ref : null;
  }
  function isBandcampLabelRow(row: SearchRow): boolean {
    return row.kind === "artist" && row.sourceId === "bandcamp"
      && (row.data as { isLabel?: unknown } | null)?.isLabel === true;
  }
  function bandcampAliasUrl(row: SearchRow): string | null {
    if (row.kind !== "artist" || row.sourceId !== "bandcamp" || !row.url
      || (row.data as { customArtistAlias?: unknown } | null)?.customArtistAlias !== true) return null;
    try {
      const url = new URL(row.url);
      return url.protocol === "https:" && !url.username && !url.password && !url.port
        && url.pathname === "/" && !url.search && !url.hash ? url.href : null;
    } catch { return null; }
  }
  function scheduleMusicBrainzArtwork(row: SearchRow, scope: number) {
    if (!loadArtistProfile || scope !== lazyArtworkScope || row.sourceId !== "musicbrainz" || row.kind !== "artist" || row.artworkUrl) return;
    const artist = rowArtist(row);
    if (!artist || artist.provider !== "musicbrainz") return;
    const key = `${scope}:${artist.id}`;
    if (lazyArtistArtwork[artist.id] || lazyArtworkScheduled.has(key)) return;
    lazyArtworkScheduled.add(key);
    lazyArtworkQueue.push({ artist, scope });
    void pumpMusicBrainzArtworkQueue();
  }
  async function pumpMusicBrainzArtworkQueue() {
    while (lazyArtworkActive < 2 && lazyArtworkQueue.length) {
      const job = lazyArtworkQueue.shift()!;
      if (job.scope !== lazyArtworkScope) { lazyArtworkScheduled.delete(`${job.scope}:${job.artist.id}`); continue; }
      lazyArtworkActive++;
      void loadArtistProfile!(job.artist).then(profile => {
        if (job.scope === lazyArtworkScope && profile.imageUrl) lazyArtistArtwork = { ...lazyArtistArtwork, [job.artist.id]: profile.imageUrl };
      }).catch(() => {}).finally(() => {
        lazyArtworkActive--;
        // Keep the attempted ID until the next search, including missing images.
        // Pagination and visibility changes must not repeat a portrait request.
        void pumpMusicBrainzArtworkQueue();
      });
    }
  }
  function observeMusicBrainzArtwork(node: HTMLElement, row: SearchRow) {
    if (!loadArtistProfile || row.sourceId !== "musicbrainz" || row.kind !== "artist" || row.artworkUrl) return { destroy() {} };
    const scope = lazyArtworkScope;
    const schedule = () => scheduleMusicBrainzArtwork(row, scope);
    if (typeof IntersectionObserver === "undefined") return { destroy() {} };
    const observer = new IntersectionObserver(entries => {
      if (entries.some(entry => entry.isIntersecting)) { schedule(); observer.disconnect(); }
    });
    observer.observe(node);
    return { destroy() { observer.disconnect(); } };
  }
  function scheduleInitialMusicBrainzArtwork(sourceId: string, scope: number) {
    if (guest) return;
    if (sourceId !== "musicbrainz" || scope !== lazyArtworkScope) return;
    for (const row of (rowsBySource[sourceId] ?? []).filter(row => row.kind === "artist").slice(0, 8)) {
      if (row.artworkUrl) continue;
      const artist = rowArtist(row);
      scheduleMusicBrainzArtwork(row, scope);
    }
  }
  async function openArtistByName(name: string) {
    const found = await searchArtists?.(name).catch(() => []);
    if (found?.length) onArtist(found[0]!.artist, found[0]!.name);
  }
  function rowAlbum(row: SearchRow): ArtistReleaseRef | null {
    const data = row.data as ArtistReleaseRef | null;
    return data && data.release && data.sourceUrl ? data : null;
  }
  const bandcampPlaylistLink = $derived.by(() => {
    if (searchMode !== "online" || !onOpenBandcampPlaylist) return null;
    try {
      const url = new URL(text.trim());
      if (url.protocol !== "https:" || url.hostname !== "bandcamp.com" || url.port || url.username || url.password
        || !/^\/[a-zA-Z0-9_.-]{1,100}\/playlist\/[a-zA-Z0-9_.-]{1,2048}\/?$/.test(url.pathname)) return null;
      return url.origin + url.pathname.replace(/\/$/, "");
    } catch {
      return null;
    }
  });
  const spotifyLink = $derived(onOpenSpotifyLink ? parseSpotifyLink(text) : null);
  const youtubePlaylistLink = $derived(onOpenYoutubePlaylist ? parseYoutubePlaylistLink(text) : null);
  const pastedLink = $derived(Boolean(spotifyLink || bandcampPlaylistLink || youtubePlaylistLink));
  /** An address typed into the open tab names a search: run it, as a fresh page load of that address would. */
  export function searchAddress(value: string) {
    if (!value.trim() || value.trim() === submitted) return;
    text = value;
    submit();
  }

  function submitSearch(event: SubmitEvent) {
    event.preventDefault();
    submit();
  }
  function submit() {
    cancelArtistSuggestions();
    if (spotifyLink) onOpenSpotifyLink?.(spotifyLink);
    else if (bandcampPlaylistLink) onOpenBandcampPlaylist?.(bandcampPlaylistLink);
    else if (youtubePlaylistLink) onOpenYoutubePlaylist?.(youtubePlaylistLink);
    else if (selectedSourceIds.length) void runSearch();
  }
  function soulseekFolder(row: SearchRow): SoulseekFolder | null {
    if (row.sourceId !== "soulseek" || !row.data || typeof row.data !== "object") return null;
    const data = row.data as { soulseekGroup?: unknown };
    const group = data.soulseekGroup;
    if (!group || typeof group !== "object") return null;
    const value = group as Partial<SoulseekFolder>;
    return value.kind === "peerFolder" && typeof value.identity === "string" && typeof value.peer === "string" && typeof value.directory === "string" && typeof value.folderName === "string"
      ? value as SoulseekFolder : null;
  }
  function soulseekArtistFolders(row: SearchRow): SoulseekFolder[] {
    if (row.sourceId !== "soulseek" || !row.data || typeof row.data !== "object") return [];
    const group = (row.data as { soulseekArtistGroup?: unknown }).soulseekArtistGroup;
    if (!group || typeof group !== "object") return [];
    const value = group as { kind?: unknown; folders?: unknown };
    if (value.kind !== "peerArtist" || !Array.isArray(value.folders)) return [];
    return value.folders.filter((folder): folder is SoulseekFolder => Boolean(folder && typeof folder === "object" && (folder as SoulseekFolder).identity && (folder as SoulseekFolder).peer && (folder as SoulseekFolder).directory && (folder as SoulseekFolder).folderName));
  }
  async function browseSoulseekFolder(folder: SoulseekFolder) {
    if (soulseekFolderBusy[folder.identity]) return;
    const owner = generation;
    const request = (soulseekFolderRequests[folder.identity] ?? 0) + 1;
    soulseekFolderRequests = { ...soulseekFolderRequests, [folder.identity]: request };
    soulseekFolderBusy = { ...soulseekFolderBusy, [folder.identity]: true };
    soulseekFolderErrors = { ...soulseekFolderErrors, [folder.identity]: "" };
    try {
      const result = await providerReads.read<{ tracks?: Track[]; complete?: boolean }>("browse_soulseek_directory", { username: folder.peer, directory: folder.directory });
      if (navigationDestroyed || generation !== owner) return;
      soulseekFolderTracks = { ...soulseekFolderTracks, [folder.identity]: Array.isArray(result.tracks) ? result.tracks : [] };
      soulseekFolderComplete = { ...soulseekFolderComplete, [folder.identity]: result.complete === true };
      expanded = { ...expanded, [folder.identity]: true };
    } catch (failure) {
      if (!navigationDestroyed && generation === owner) soulseekFolderErrors = { ...soulseekFolderErrors, [folder.identity]: failure instanceof Error ? failure.message : String(failure) };
    } finally {
      if (!navigationDestroyed && soulseekFolderRequests[folder.identity] === request) soulseekFolderBusy = { ...soulseekFolderBusy, [folder.identity]: false };
    }
  }
  function sourceReportedFolder(folder: SoulseekFolder) {
    const evidence = folder.inferredArtist ? ` · inferred artist ${folder.inferredArtist}` : "";
    const count = Number.isFinite(folder.observedFileCount) ? ` · ${folder.observedFileCount} observed search hit${folder.observedFileCount === 1 ? "" : "s"}` : "";
    return `Unverified peer folder${evidence}${count}`;
  }
  let downloadingFolder = $state("");
  async function downloadPeerFolder(folder: SoulseekFolder, tracks: Track[]) {
    if (!onDownloadTracks || downloadingFolder || !tracks.length) return;
    downloadingFolder = folder.identity;
    try {
      await onDownloadTracks(tracks);
    } catch (failure) {
      soulseekFolderErrors[folder.identity] = String(failure);
    } finally {
      downloadingFolder = "";
    }
  }
  async function toggleSoulseekFolder(folder: SoulseekFolder) {
    if (expanded[folder.identity]) { expanded = { ...expanded, [folder.identity]: false }; return; }
    if (Object.prototype.hasOwnProperty.call(soulseekFolderTracks, folder.identity)) { expanded = { ...expanded, [folder.identity]: true }; return; }
    await browseSoulseekFolder(folder);
  }
  function nonTrackAction(row: SearchRow): string | null {
    if (bandcampAliasUrl(row) && desktop()) return isBandcampLabelRow(row) ? "Open label" : "Open artist";
    if (isBandcampLabelRow(row) && rowArtist(row)) return "Open label";
    if (row.sourceId === "spotify") {
      if (row.kind === "artist") return "Explore artist";
      if (row.kind === "album") return "Open album";
      if (row.kind === "playlist") return "Open playlist";
      if (row.kind === "profile") return "Open profile";
    }
    if (row.kind === "artist") return (mergedMode ? (mergedGroupByRow.get(identity(row))?.items ?? [row]).some(item => rowArtist(item)) : rowArtist(row)) ? "Open artist" : null;
    if (row.kind === "album") return rowAlbum(row) ? "Open album" : null;
    if (row.kind === "playlist") return "Open playlist";
    if (row.kind === "profile") return "Open profile";
    if (row.kind === "channel") return "Open channel";
    return null;
  }
  function openNonTrackResult(row: SearchRow, openSharedArtist = true) {
    const openRequest = ++artistOpenRequest;
    const searchGeneration = generation;
    const alias = bandcampAliasUrl(row);
    if (alias && desktop()) {
      const isCurrent = () => !navigationDestroyed && openRequest === artistOpenRequest && searchGeneration === generation;
      navigationNotice = "Verifying Bandcamp artist…";
      void providerReads.read<ArtistRef>("resolve_bandcamp_artist_alias", { url: alias }).then(ref => {
        if (!isCurrent()) return;
        const artist = ref?.provider === "bandcamp" ? nativeBandcampArtist(ref.id) : null;
        if (!artist) throw new Error("Missing verified Bandcamp artist");
        navigationNotice = "";
        onArtist(artist);
      }).catch(() => {
        if (isCurrent()) navigationNotice = "Burrata couldn’t verify this Bandcamp artist. You can still open the source.";
      });
      return;
    }
    if (openSharedArtist && row.kind === "artist") {
      if (isBandcampLabelRow(row)) {
        const label = rowArtist(row);
        if (label) onArtist(label);
        return;
      }
      const groupItems = mergedMode ? (mergedGroupByRow.get(identity(row))?.items ?? [row]) : [row];
      const artistRow = groupItems.find(item => rowArtist(item)?.provider === "youtube-music")
        ?? groupItems.find(item => rowArtist(item)?.provider === "musicbrainz")
        ?? groupItems.find(item => rowArtist(item));
      const artist = artistRow ? rowArtist(artistRow) : null;
      if (artist) {
        const linked = groupItems
          .flatMap(item => {
            const ref = rowArtist(item);
            return ref && ref.provider !== "bandcamp" && (ref.provider !== artist.provider || ref.id !== artist.id) ? [ref] : [];
          });
        const data = artistRow?.data as { id?: string; artworkUrl?: string } | null;
        const artworkUrl = artistRow?.artworkUrl ?? (data?.id === artist.id ? data.artworkUrl : null);
        if (artist.provider === "spotify" && artworkUrl) onArtist(artist, row.title, linked, artworkUrl);
        else if (mergedMode) onArtist(artist, row.title, linked);
        else onArtist(artist);
        return;
      }
    }
    if (row.sourceId === "spotify" || ["playlist", "profile", "channel"].includes(row.kind)) {
      onRemoteResult(row);
    } else if (row.kind === "artist") {
      const artist = rowArtist(row);
      if (artist) onArtist(artist);
    } else if (row.kind === "album") {
      const album = rowAlbum(row);
      if (album) onAlbum(album);
    }
  }
  function detailLines(track: Track) {
    const provenance = track.provenance && typeof track.provenance === "object" ? track.provenance as Record<string, unknown> : {};
    const metadata = provenance.sourceMetadata && typeof provenance.sourceMetadata === "object" ? provenance.sourceMetadata as Record<string, unknown> : {};
    const genreValues = metadata.sourceGenres ?? metadata.genres;
    const genres = Array.isArray(genreValues) ? genreValues.filter(Boolean).join(", ") : genreValues;
    const releaseDate = track.releaseDate ? `Released ${track.releaseDate}` : null;
    const uploadDate = metadata.uploadDate ? `Uploaded ${metadata.uploadDate}` : null;
    return [displayAlbum(track.album), track.label, track.genre ?? (typeof genres === "string" ? genres : null), releaseDate, metadata.description, metadata.creator ?? metadata.channel, uploadDate, track.durationSeconds ? `${Math.floor(track.durationSeconds / 60)}:${String(Math.floor(track.durationSeconds % 60)).padStart(2, "0")}` : null].filter(Boolean);
  }
  function mergedEnrichment(original: Track, updated: Track): Track {
    const merged = { ...original, ...updated } as Track;
    for (const key of ["artist", "title", "version", "album", "label", "genre", "normalizedGenre", "releaseDate", "durationSeconds", "bpm", "key", "artworkUrl", "isrc", "catalogNumber"] as const) {
      const value = updated[key];
      if (value == null || value === "") (merged as unknown as Record<string, unknown>)[key] = original[key];
    }
    merged.provenance = { ...(original.provenance && typeof original.provenance === "object" ? original.provenance as Record<string, unknown> : {}), ...(updated.provenance && typeof updated.provenance === "object" ? updated.provenance as Record<string, unknown> : {}) };
    return merged;
  }
  function queueVisibleEnrichment(sourceId: string, request: number) {
    if (guest) return;
    for (const row of (rowsBySource[sourceId] ?? []).slice(0, 20)) {
      if (!row.track) continue;
      const key = `${request}:${identity(row)}`;
      if (enrichmentStarted.has(key)) continue;
      enrichmentStarted.add(key);
      enrichmentQueue.push({ sourceId, row, request });
    }
    void pumpEnrichment();
  }
  async function pumpEnrichment() {
    if (enrichmentRunning >= 2) return;
    const task = enrichmentQueue.shift();
    if (!task) return;
    enrichmentRunning++;
    try {
      const enriched = enrichTrack ? await enrichTrack(task.row.track!) : await call<Track>("enrich_search_result", { track: task.row.track });
      if (task.request === generation && enriched) {
        const rows = rowsBySource[task.sourceId] ?? [];
        const key = identity(task.row);
        const row = rows.find(item => identity(item) === key);
        if (row?.track) {
          const track = mergedEnrichment(row.track, enriched);
          const enrichedRow = { ...row, track };
          rowsBySource = { ...rowsBySource, [task.sourceId]: rows.map(item => item === row ? enrichedRow : item) };
          publishInspectedChapters(enrichedRow, track);
        }
      }
    } catch { /* enrichment is supplemental; search results stay usable */ }
    finally { enrichmentRunning--; void pumpEnrichment(); }
  }
  function knownCandidate(track: Track): Candidate | null {
    const provenance = track.provenance && typeof track.provenance === "object" ? track.provenance as Record<string, unknown> : {};
    const audioCandidate = provenance.audioCandidate ?? provenance.candidate;
    if (!audioCandidate || typeof audioCandidate !== "object" || !Array.isArray((audioCandidate as Candidate).chapters)) return null;
    const candidate = audioCandidate as Candidate;
    const chapters = usableChapters(candidate);
    return chapters.length ? { ...candidate, chapters } : { ...candidate, chapters: [] };
  }
  // "Tracks in this set": chapters this panel already inspected join the app's saved detections in the shared row badge.
  const appSetTracks = getContext<SetTracksContext | undefined>(SET_TRACKS);
  const rowByTrackId = $derived(new Map(Object.values(rowsBySource).flat().filter(row => row.track).map(row => [row.track!.id, row] as const)));
  const searchSetMemo = new Map<string, { source: unknown; entries: readonly SetEntry[] }>();
  function searchChapterCandidate(track: Track): Candidate | null {
    const row = rowByTrackId.get(track.id);
    const state = row ? chapterState(row) : undefined;
    return state && typeof state === "object" ? state : null;
  }
  setContext<SetTracksContext>(SET_TRACKS, {
    entries(track) {
      const own = appSetTracks?.entries(track) ?? [];
      const candidate = searchChapterCandidate(track);
      if (!candidate?.chapters?.length) return own;
      let memo = searchSetMemo.get(track.id);
      if (!memo || memo.source !== candidate) { memo = { source: candidate, entries: mergeSetEntries(candidate.chapters) }; searchSetMemo.set(track.id, memo); }
      return mergeEntryLists(own, memo.entries);
    },
    request: track => appSetTracks?.request(track),
    play(track, entry) {
      const candidate = searchChapterCandidate(track);
      if (entry.chapter && candidate) onPlayChapter(track, candidate, entry.chapter);
      else appSetTracks?.play(track, entry);
    },
  });
  function usableChapters(candidate: Candidate): Chapter[] {
    return (Array.isArray(candidate.chapters) ? candidate.chapters : []).filter((chapter) =>
      Boolean(chapter && typeof chapter === "object" && typeof chapter.id === "string" && chapter.id.trim()
        && typeof chapter.title === "string" && chapter.title.trim() && validChapterRange(chapter, candidate.durationSeconds)));
  }
  function chapterState(row: SearchRow): Candidate | "loading" | "none" | "unavailable" | "unknown" | undefined {
    const state = chaptersByRow[identity(row)];
    if (state) return state;
    if (!row.track) return undefined;
    const candidate = knownCandidate(row.track);
    return candidate ? candidate.chapters?.length ? candidate : "none" : undefined;
  }
  function canLookUpChapters(row: SearchRow) {
    return Boolean(row.url) && (row.kind === "video" || row.kind === "set" || row.sourceId === "youtube" || row.sourceId === "soundcloud");
  }
  function openResultActions(track: Track, row: SearchRow, event: MouseEvent) {
    const state = chapterState(row);
    const checkChapters = canLookUpChapters(row) && (!state || state === "unknown" || state === "unavailable") ? () => {
      expanded = { ...expanded, [identity(row)]: true };
      void inspectChapters(row);
    } : undefined;
    const recordingId = row.sourceId === "musicbrainz" && track.provider === "musicbrainz"
      && /^[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}$/.test(track.providerId) ? track.providerId : null;
    const showRecordingCredits = recordingId && desktop() ? () => {
      expanded = { ...expanded, [identity(row)]: true };
      if (!recordingCredits[recordingId]) loadRecordingCredits(recordingId);
    } : undefined;
    const alternatives = mergedGroupByRow.get(identity(row))?.items ?? [];
    const catalogAlternatives = alternatives.length > 1 ? alternatives.filter(item => item.track && !upcomingOnlineResult(item.sourceId, item.track)).map(item => ({ label: sourceName(item.sourceId), title: item.title, subtitle: item.subtitle, play: () => void playSearchResult(item.track!, item.sourceId, item, true) })) : undefined;
    onContext?.(resolvePlaybackRow(row).track ?? track, event, { catalogAlternatives, trackForQueue: () => queueSearchTrack(track, row), checkChapters, showRecordingCredits, startSelection: onPlaylistTracks ? () => { searchSelectionMode = true; if (!isSearchTrackSelected(row)) toggleSelectedSearchTrack(row); } : undefined });
  }
  function loadRecordingCredits(recordingId: string) {
    recordingCredits = {
      ...Object.fromEntries(Object.entries(recordingCredits).slice(-63)),
      [recordingId]: call<RecordingCredits>("get_musicbrainz_recording_credits", { recordingId }),
    };
  }
  function recordingCreditDisplay(track: Track, credits: RecordingCredits) {
    const provenance = typeof track.provenance === "object" && track.provenance !== null ? track.provenance : {};
    return classicalTrackDisplay({ ...track, provenance: { ...provenance, ...credits } });
  }
  async function inspectChapters(row: SearchRow) {
    const id = identity(row);
    if (chaptersByRow[id] === "loading" || !row.url || !enrichSource && !desktop()) return;
    const request = generation;
    chaptersByRow = { ...chaptersByRow, [id]: "loading" };
    try {
      const candidate = enrichSource ? await enrichSource(row.url) : await call<Candidate>("inspect_youtube_source", { url: row.url });
      if (request !== generation) return;
      const chapters = usableChapters(candidate);
      chaptersByRow = { ...chaptersByRow, [id]: Array.isArray(candidate.chapters) ? (chapters.length ? { ...candidate, chapters } : "none") : "unknown" };
      if (row.track && chapters.length) publishInspectedChapters(row, row.track, candidate);
    } catch { if (request === generation) chaptersByRow = { ...chaptersByRow, [id]: "unavailable" }; }
  }
  const coverageNeedsAttention = $derived(displayedSources.some(({ id }) =>
    errors[id] || warnings[id]?.length || cursors[id] || overflowRows[id]?.length || statuses[id]?.endsWith("…")));
  $effect(() => {
    if (!phone || !submitted || !displayedSources.length || coverageNeedsAttention) phoneSourceCoverageOpen = false;
  });
</script>

{#snippet peerFolderFiles(folder: SoulseekFolder)}
<button type="button" class="soulseek-browse" aria-expanded={Boolean(expanded[folder.identity])} disabled={soulseekFolderBusy[folder.identity]} onclick={() => void toggleSoulseekFolder(folder)}>{soulseekFolderBusy[folder.identity] ? "Browsing peer folder…" : expanded[folder.identity] ? "Hide folder files" : Object.prototype.hasOwnProperty.call(soulseekFolderTracks, folder.identity) ? "Show folder files" : "Browse peer folder"}</button>
{#if soulseekFolderErrors[folder.identity]}<Notice kind="error">{soulseekFolderErrors[folder.identity]}</Notice>{/if}
{#if expanded[folder.identity]}
  {@const folderTracks = soulseekFolderTracks[folder.identity] ?? []}
  {@const count = folderTracks.length}
  {@const unit = count === 1 ? "track" : "tracks"}
  <div class="folder-file-toolbar">
    <span class="soulseek-folder-status" role="status">{soulseekFolderComplete[folder.identity] ? "Folder listing complete" : "Partial folder listing"} · {count} audio {count === 1 ? "file" : "files"}</span>
    {#if count && (onDownloadTracks || onQueueTracks)}
      <div class="folder-file-actions" role="group" aria-label={`Actions for ${folder.folderName}`}>
        {#if onDownloadTracks}
          <button type="button" class="primary soulseek-download-folder" disabled={Boolean(downloadingFolder)} aria-busy={downloadingFolder === folder.identity} onclick={() => void downloadPeerFolder(folder, folderTracks)}>
            <MenuIcon name="download" />
            {downloadingFolder === folder.identity ? "Queuing downloads…" : `Download ${count} ${soulseekFolderComplete[folder.identity] ? "" : "listed "}${unit}`}
          </button>
        {/if}
        {#if onQueueTracks}<button type="button" class="secondary soulseek-queue-folder" onclick={() => onQueueTracks?.(folderTracks, "append")}>Add to playback queue</button>{/if}
      </div>
    {/if}
  </div>
  {#if folderTracks.length}<div class="soulseek-folder-track-list"><TrackList {showProviderCounts} tracks={folderTracks} presentation="playlist" listLabel={`${folder.folderName} peer folder files`} onPlay={(track, tracks, index) => onPlay(track, tracks, index)} onDownload={onDownload} onFavorite={onFavorite} onNext={onNext} onQueue={onQueue} onArtist={onArtistTrack} onAlbum={onTrackAlbum} onContext={onContext} meta={track => track.localAvailability === "available" ? "On this device" : "Soulseek peer file · Download to play"} {playingTrack} {bufferingTrack} {playingTrackId} {bufferingTrackId} {paused} /></div>
  {:else if !soulseekFolderBusy[folder.identity]}<p class="search-empty">No audio files were returned for this peer folder.</p>{/if}
{/if}
{/snippet}

<svelte:window
  onscroll={holdRows}
  onpointerdown={dismissSourcePickerOutside}
  onfocusin={dismissSourcePickerOutside}
  onresize={() => closeSourcePicker()} />
<section class="search-panel" class:phone-idle={!submitted && !text.trim()} aria-label="Discovery search">
  <div class="search-content" onscroll={holdRows} bind:this={searchElement} style:--search-form-height={`${searchFormHeight}px`}>
  {#snippet searchField()}
    <div class="search-input-wrap" class:has-text={Boolean(text)}>
      <input bind:this={searchInputElement} aria-label="Search music" role="combobox" type={phone ? "search" : undefined} inputmode="search" enterkeyhint="search" autocomplete="off" autocapitalize="off" spellcheck="false" aria-autocomplete={artistSuggestionsAvailable ? "list" : "none"}
        aria-expanded={artistSuggestions.length > 0 || (searchHistoryOpen && !text.trim() && !phoneStart)}
        aria-controls={artistSuggestions.length ? "artist-search-suggestions" : searchHistoryOpen && !text.trim() && !phoneStart ? "search-history-menu" : undefined}
        aria-activedescendant={artistSuggestionIndex >= 0 ? `artist-search-suggestion-${artistSuggestionIndex}` : searchHistoryOpen && !text.trim() && searchHistoryIndex >= 0 ? `search-history-item-${searchHistoryIndex}` : undefined}
        onfocus={() => { searchInputFocused = true; if (!text.trim() && searchHistory.length) searchHistoryOpen = true; }}
        onblur={closeSearchPopupsOnBlur} onkeydown={handleSearchInputKeys} bind:value={text} oninput={updateSearchInput}
        oncompositionend={(event) => scheduleArtistSuggestions(event.currentTarget.value)}
        placeholder={phone ? "Songs, artists, albums" : "Track, artist, album, video or set"} />
      {#if text}<button type="button" class="search-input-clear" aria-label="Clear search text" title="Clear" onmousedown={event => event.preventDefault()} onclick={clearSearchInput}>✕</button>{/if}
      {#if artistSuggestions.length}
        <ul use:fitSuggestions id="artist-search-suggestions" class="artist-search-suggestions dropdown-menu" role="listbox" aria-label="Artist suggestions">
          {#each artistSuggestions as result, index}
            <li id={`artist-search-suggestion-${index}`} role="option" aria-selected={artistSuggestionIndex === index}>
              <button type="button" class="dropdown-option" data-active={artistSuggestionIndex === index ? "" : undefined}
                tabindex="-1" onmousedown={(event) => event.preventDefault()} onclick={() => chooseArtistSuggestion(result)}>
                <span>{result.name}</span>
                {#if result.disambiguation}<small>{result.disambiguation}</small>
                {:else if result.country}<small>{territoryLabel(result.country)}</small>{/if}
              </button>
            </li>
          {/each}
        </ul>
      {:else if searchHistoryOpen && !text.trim() && !phoneStart && searchHistory.length}<div id="search-history-menu" class="search-history-menu" role="listbox" aria-label="Recent searches">
        <div class="search-history-heading"><strong>Recent searches</strong><button type="button" class="clear-search-history" onclick={clearSearchHistory}>Clear history</button></div>
        {#each searchHistory as entry, index (entry.query.toLocaleLowerCase())}<div class="search-history-row" role="option" aria-selected={searchHistoryIndex === index}><button id={`search-history-item-${index}`} class="history-query" type="button" tabindex="-1" onclick={() => restoreSearchHistory(entry)}>{entry.query}<small>{entry.mode === "library" ? "My library" : entry.sourceChoice === "merged" ? "Merged catalogs" : entry.sourceChoice === "custom" ? "Selected sources" : entry.sourceChoice === "all" ? "All online sources" : sources.find(source => source.id === entry.sourceChoice)?.name ?? "Online"} · {kinds.find(option => option.id === entry.kind)?.label ?? "All"}</small></button><button class="remove-search-history" type="button" aria-label={`Remove ${entry.query} from search history`} title="Remove recent search" onclick={() => removeHistoryEntry(entry)}>×</button></div>{/each}
      </div>{/if}
    </div>
    <!-- On a phone the keyboard's search key submits; the button stays for screen readers, and shows for a pasted link. -->
    <button class="primary" type="submit" class:sr-only={phone && !pastedLink} disabled={!pastedLink && (!text.trim() || !activeSourceIds().length)}>{pastedLink ? spotifyLink ? `Open Spotify ${spotifyLink.kind}` : bandcampPlaylistLink ? "Open Bandcamp playlist" : youtubePlaylistLink ? "Open YouTube playlist" : "Search" : "Search"}</button>
    {#if phone && Object.values(statuses).some(status => status.endsWith("…"))}<button type="button" class="phone-cancel" onclick={cancel}>Cancel</button>{/if}
  {/snippet}
  <form class="search-form sticky-bar" class:desktop-search-form={!phone} use:observeHeight={height => searchFormHeight = height} onsubmit={submitSearch}>
    {#if phone}
      <!-- Before a search the start page offers the types itself; the filter button stays for a filter that is already set. -->
      {@const bare = phoneStart && kind === baseKind}
      <PhoneSearchHeader field={searchField} party={partyButton} types={phoneTypeChoices} type={kind} onType={selectType} bind:typeButton showType={!bare}
        onFilter={bare && !activeSearchFilters.length ? undefined : openSearchOptions} filterExpanded={filtersOpen} filterControls={filtersOpen ? searchOptionsId : undefined}
        bind:filterButton={searchOptionsButton} badge={activeSearchFilters.length} alert={sourceFailed} filterLabel="Filters" />
    {:else}
      {@render searchField()}
      {@render partyButton?.()}
    {/if}
  </form>
  {#if phoneStart}
    <div class="phone-start">
      {#if searchHistory.length}
        <section aria-label="Recent searches">
          <div class="phone-start-head"><h2>Recent</h2><button type="button" class="clear-search-history" onclick={clearSearchHistory}>Clear history</button></div>
          <ul>
            {#each searchHistory.slice(0, 5) as entry (entry.query.toLocaleLowerCase())}
              <li><button type="button" class="phone-recent" onclick={() => restoreSearchHistory(entry)}>{entry.query}</button><button type="button" class="phone-recent-remove" aria-label={`Remove ${entry.query} from search history`} onclick={() => removeHistoryEntry(entry)}>×</button></li>
            {/each}
          </ul>
        </section>
      {/if}
      {#if startTypes.length > 1}
        <section aria-label="Search only in">
          <h2>Search only in</h2>
          <div class="phone-start-tiles">
            {#each startTypes as item (item.id)}<button type="button" data-kind={sectionKind(item.id)} aria-pressed={kind === item.id} onclick={() => { selectType(kind === item.id ? baseKind : item.id); searchInputElement?.focus({ preventScroll: true }); }}>{item.label}</button>{/each}
          </div>
        </section>
      {/if}
      {#if onOpenDiscovery && availableDestinations.length}
        <section aria-label="Discover">
          <h2>Discover</h2>
          <DiscoveryShortcuts destinations={availableDestinations} draft={text} idle onOpen={onOpenDiscovery} />
        </section>
      {:else if !searchHistory.length && startTypes.length < 2}
        <p class="phone-recent-empty">Search tracks, artists, albums, videos and sets.</p>
      {/if}
    </div>
  {/if}
  {#if navigationNotice}<p role="status" class="navigation-notice">{navigationNotice}</p>{/if}
  {#snippet queueAction()}
    {#if !phone && canQueueResults}
      <button type="button" class="queue-search-results" aria-label="Queue results" title="Append loaded tracks in the displayed order" onclick={queueResults}>Queue results</button>
    {/if}
  {/snippet}
  {#snippet typeTabs()}
    <Tabs class="filters" label="Result type" value={kind} onchange={selectType} items={discoveryTypes} />
  {/snippet}
  {#snippet searchMore()}
    <SearchMoreMenu groups={searchMoreGroups} disabled={!trackControlsApplicable} queueRest={guest || webDevice.party ? undefined : continueSearch} onQueueRest={enabled => continueSearch = enabled}
      autoQueue={onQueueTracks ? autoQueueSearchResults : undefined} onAutoQueue={setAutoQueueSearchResults} />
  {/snippet}
  {#snippet sourceCoverage(inPhoneOptions: boolean)}
          {#if submitted && displayedSources.length}
            <details class="catalog-coverage" open={inPhoneOptions ? phoneSourceCoverageOpen : coverageAsked || !sections.length && displayedSources.some(({ id }) => Boolean(errors[id]))}
              ontoggle={inPhoneOptions ? event => { phoneSourceCoverageOpen = event.currentTarget.open; } : undefined}
              class:calm={!displayedSources.some(({ id }) => errors[id] || statuses[id]?.endsWith("…"))}
              class:no-failure={!coverageAsked && !displayedSources.some(({ id }) => errors[id] || warnings[id]?.length || statuses[id]?.endsWith("…"))}>
              <summary>Source status{Object.values(statuses).some(status => status.includes("Searching") || status === "Loading more…") ? " · searching" : ""}{displayedSources.some(provider => Boolean(errors[provider.id])) ? " · some sources unavailable" : ""}</summary>
              <ul>
                {#each displayedSources as provider (provider.id)}
                  <li>
                    <span>{provider.name} · {statuses[provider.id] ?? "Ready"}</span>
                    {#if errors[provider.id]}<span class="notice error">{errors[provider.id]}</span><button onclick={() => void runSearch(provider.id)}>Retry {provider.name}</button>{/if}
                    {#each warnings[provider.id] ?? [] as warning}<span class="notice">{warning}</span>{/each}
                    {#if cursors[provider.id] || overflowRows[provider.id]?.length}<button disabled={statuses[provider.id] === "Loading more…" || statuses[provider.id]?.includes("Searching")} onclick={() => void runSearch(provider.id)}>More from {provider.name}</button>{/if}
                  </li>
                {/each}
              </ul>
            </details>
          {/if}
  {/snippet}
  {#snippet unsupportedKindsNote()}
    {selectedSource?.name} does not support {selectedSourceUnsupportedKinds.map(item => item.label.toLowerCase()).join(", ")} result types.{#if selectedSource?.id === "bandcamp" && onOpenBandcampPlaylist} Paste a public Bandcamp playlist link to preview it.{/if}
  {/snippet}
  {#snippet sourceControls()}
  <div class="primary-controls-toolbar">
  <div class="scope-controls" role="group" aria-label="Sources">
    <span class="search-control-label" aria-hidden="true">Sources</span>
    <!-- A lone "Online" chooses nothing (a party guest without the host's library). -->
    {#if !guest && !hideLibrary || sourceEnabled("library")}<Tabs class="search-mode" label="Search scope" value={searchMode}
      items={[{ id: "online", label: "Online", disabled: !enabledOnlineSources.length }, { id: "library", label: "My library", disabled: !sourceEnabled("library") }]}
      onchange={id => changeMode(id as "online" | "library")} />{/if}
    {#if searchMode === "library"}
      <p class="library-helper">Saved tracks, imports and downloads</p>
    {:else}
      <div class="source-field">
        <button type="button" class="sources-toggle dropdown-trigger" bind:this={sourceButton} data-source-choice={sourceChoice}
          aria-label={`Sources, ${sourceSummary}`} aria-expanded={sourcePickerOpen} aria-controls={sourcePickerOpen ? sourcePickerId : undefined}
          disabled={!enabledOnlineSources.length} title={selectedSourceNames.join(", ")} onclick={toggleSourcePicker}>
          <span class="source-value">{sourceSummary}</span>
          <MenuIcon name={sourcePickerOpen ? "arrow-up" : "arrow-down"} />
        </button>
      </div>
      {#if !guest}<button type="button" aria-label="Merged catalogs" disabled={groupedBySource} aria-pressed={mergeCatalogs && !groupedBySource} onclick={toggleMergedSources}>Merged catalogs · {mergeCatalogs && !groupedBySource ? "On" : "Off"}</button>{/if}
      {#if sourcePickerOpen}
        <div class="source-picker dropdown-menu" id={sourcePickerId} role="group" aria-label="Choose online sources"
          bind:this={sourcePicker} use:portalSourcePicker style:left={`${pickerLeft}px`}
          style:top={`${pickerTop}px`} style:max-height={`${pickerMaxHeight}px`}>
          <div class="source-picker-actions">
            <strong>Search sources</strong>
            <button type="button" onclick={() => selectSources([])}>Clear</button>
            <button type="button" onclick={() => selectSources(enabledOnlineSources.map(source => source.id))}>Select all</button>
          </div>

          <div class="source-picker-options">
            {#each enabledOnlineSources as source (source.id)}
              {@const supported = sourceSupports(source.id)}
              {@const noticeId = `${sourcePickerId}-${source.id}-availability`}
              <label class="source-picker-row dropdown-option">
                <input type="checkbox" data-source-id={source.id} aria-label={source.name}
                  aria-describedby={supported ? undefined : noticeId} checked={selectedSourceIds.includes(source.id)}
                  onchange={(event) => selectSources(event.currentTarget.checked
                    ? [...selectedSourceIds, source.id] : selectedSourceIds.filter(id => id !== source.id))} />
                <span>
                  {source.name}
                  {#if !supported}<small id={noticeId}>Unavailable for this result type</small>{/if}
                </span>
              </label>
            {/each}
          </div>
        </div>
      {/if}
    {/if}
  </div>
  <!-- A lone type pill chooses nothing: a party guest has tracks only. -->
  {#if !phone && discoveryTypes.length > 1}
    <div class="search-type-group"><span class="search-control-label" aria-hidden="true">Result type</span>{@render typeTabs()}</div>
  {/if}
  </div>
  {#if searchMode === "online" && !selectedSourceIds.length && enabledOnlineSources.length}
    <p class="scope-hint" role="status">Choose at least one source to search.</p>
  {:else if selectedSourceUnsupportedKinds.length}<p id="unsupported-result-kinds" class="scope-hint" role="note">{@render unsupportedKindsNote()}</p>{/if}
  {/snippet}
  {#if !phone}
    <div id={searchOptionsId} class="search-toolbar" role="presentation">{@render sourceControls()}</div>
  {:else if filtersOpen}
    <FilterWindow onClose={closeSearchOptions} onReset={searchResettable ? () => void resetSearchOptions() : undefined}>
      <!-- svelte-ignore a11y_no_static_element_interactions -- Escape closes the source list before the window. -->
      <div id={searchOptionsId} class="search-toolbar"
        onkeydown={event => {
          if (event.key !== "Escape" || event.defaultPrevented) return;
          event.preventDefault();
          event.stopPropagation();
          if (sourcePickerOpen) closeSourcePicker(true);
          else closeSearchOptions();
        }}>
        <!-- Order: text filter, sort, filters, then sources and the rest. -->
        {#if submitted}
          <ListHeader bind:value={resultFilter} ariaLabel="Filter results" listName="results" resultCount={shownTrackCount} totalCount={collectedTrackCount} noun="result" />
          {#if searchSpec.sorts}<FilterPanel spec={searchSpec} bind:filter={() => searchView, next => { setSearchView(next); saveState(searchSpec, next); }} count={shownTrackCount} noun="result" />{/if}
        {/if}
        {@render sourceCoverage(true)}
        {@render sourceControls()}
        {#if submitted}
    {#if searchMoreItems}
      <div class="phone-result-actions" role="group" aria-label="More result actions">
        {#each searchMoreGroups.flatMap(group => group.entries) as entry (entry.id)}<button type="button" disabled={entry.disabled} onclick={() => { closeSearchOptions(); void entry.run(); }}>{entry.label}</button>{/each}
        {#if !guest && !webDevice.party}<label><span>Queue the rest of the results</span><input type="checkbox" aria-label="Play remaining loaded search results" checked={continueSearch} onchange={event => continueSearch = event.currentTarget.checked} /></label>{/if}
        {#if onQueueTracks}<label><span>Automatically queue newly loaded results</span><input type="checkbox" aria-label="Automatically queue newly loaded search results" checked={autoQueueSearchResults} onchange={event => setAutoQueueSearchResults(event.currentTarget.checked)} /></label>{/if}
      </div>
    {/if}
        {/if}
      </div>
    </FilterWindow>
  {:else if selectedSourceUnsupportedKinds.length}
    <p id="unsupported-result-kinds" hidden>{@render unsupportedKindsNote()}</p>
  {/if}
  {#if filterChips.length}
    <div class="search-active-filters" role="group" aria-label="Active search filters" inert={phone && filtersOpen} bind:this={activeFilterBar}>
      {#if phone && shownTrackCount !== collectedTrackCount}<span class="phone-result-count">{shownTrackCount} of {collectedTrackCount}</span>{/if}
      {#each filterChips as filter (filter.id)}
        <button class="search-filter-chip" type="button" aria-label={`Remove filter: ${filter.label}`}
          onclick={event => void removeSearchFilter(filter, event.currentTarget)}>
          <span>{filter.label}</span><span aria-hidden="true">×</span>
        </button>
      {/each}
      <button class="search-filters-reset" type="button" onclick={resetSearchFilters}>Reset filters</button>
    </div>
  {/if}
  {#if onOpenDiscovery && availableDestinations.length && kind === "all" && searchMode === "online" && !filtersOpen && !phoneStart}
    <!-- The type tabs (a phone's start page) already list the places; this only offers one for what was typed. -->
    <DiscoveryShortcuts destinations={availableDestinations} draft={text} idle={false} onOpen={onOpenDiscovery} />
  {/if}
  {#if !phone && showRecent}
    <section class="landing-recent-searches" aria-label="Recent searches">
      <h2>Recent searches</h2>
      <ul>
        {#each searchHistory.slice(0, 5) as entry (entry.query.toLocaleLowerCase())}
          <li><button type="button" onclick={() => restoreSearchHistory(entry)}>{entry.query}</button></li>
        {/each}
      </ul>
    </section>
  {/if}
  {#if submitted && !phone}
    <div class="results-text-filter sticky-toolbar" role="group" aria-label="Refine results">
      <ListHeader dock bind:value={resultFilter} ariaLabel="Filter results" listName="results" resultCount={shownTrackCount} totalCount={collectedTrackCount} noun="result"
        spec={trackControlsApplicable || groupSpec.groups ? searchSpec : undefined} bind:filter={() => searchView, setSearchView}
        sortText actions={queueAction} trailing={searchMoreItems ? searchMore : undefined} />
    </div>
    {#if filtersLoadedReleases}<p class="scope-hint">Release range applies to loaded songs.</p>{/if}
    {#if trackControlsApplicable && searchSelectionMode && onPlaylistTracks && loadedSearchTrackRows.length}
      <div class="search-playlist-selection" role="group" aria-label="Search track selection">
        <SelectionBar compact={phone} count={selectedSearchTracks.length} hint={`${loadedSearchTrackRows.length} tracks loaded`} actions={searchSelectionActions} onCancel={cancelSearchTrackSelection} />
      </div>
    {/if}
  {/if}
  {#if collectingSearch || collectionProgress}<div class="collection-status" role="status">{collectionProgress}{#if collectingSearch}<button type="button" onclick={cancelCollection}>Cancel collection</button>{/if}</div>{/if}
  {#if selectedSourceUnsupported}<p class="scope-hint" role="status">{selectedSourceUnsupported.name} does not support {kinds.find(item => item.id === kind)?.label.toLocaleLowerCase()}. Choose another source or change the result type.</p>{/if}

  <div class="source-results" aria-live="polite" role="presentation" onpointermove={holdRows} onpointerdown={holdRows} onfocusin={holdRows} onwheel={holdRows} onpointerleave={releaseRows} onfocusout={releaseRows}>
    {#if searchMode === "online" && (kind === "tracks" || kind === "all") && visibleLocalCopies.length}
    <section class="results-section local-copies" aria-label="Your local copies">
      <h3>Your local copies</h3>
      <TrackList tracks={visibleLocalCopies} presentation="playlist" listLabel="Your local copies"
        onPlay={onPlay} onFavorite={onFavorite} onArtist={onArtistTrack}
        onAlbum={onTrackAlbum} onNext={onNext} onQueue={onQueue}
        {playingTrack} {bufferingTrack} {playingTrackId} {bufferingTrackId} {paused} />
    </section>
  {/if}
  {#snippet resultRows(rows: SearchRow[], shown: SearchRow[], region: string)}
    <VirtualResults items={shown} itemKey={resultKey} estimateHeight={(row) => row.track ? searchTrackHeight + 1 : phone ? 62 : 54} scrollKey={`${searchMode}:${sourceChoice}:${kind}:${submitted}:${effectiveSort}:${effectiveDirection}:${minimumDuration}:${maximumDuration}:${releaseFrom}:${releaseTo}:${downloadAvailability}`} regionKey={region} scrollRootSelector=".search-content">
      {#snippet children(row, _index)}
            {@const track = row.track}
            {@const dateLabel = searchMode === "online" ? searchDates(row).label : ""}
            {@const providerName = sourceName(row.sourceId)}
            {@const namesSource = !phone && !groupedBySource}
            {@const playbackRow = track ? resolvePlaybackRow(row) : row}
            {@const alternatives = mergedGroupByRow.get(identity(row))?.items ?? []}
            {@const lazyImage = row.sourceId === "musicbrainz" && row.kind === "artist" ? lazyArtistArtwork[rowArtist(row)?.id ?? ""] : null}
            {@const albumArtwork = row.kind === "album" && row.data && typeof row.data === "object"
              ? (row.data as { artworkUrls?: unknown }).artworkUrls : null}
            {@const artwork = safeArtworkUrls([lazyImage, row.artworkUrl,
              ...(Array.isArray(albumArtwork) ? albumArtwork.slice(0, 6) : []),
              row.kind === "album" ? musicBrainzCover(row.url) : null])}
            {@const ownershipRelease = row.kind === "album" ? rowAlbum(row) : null}
            {@const phoneRowKind = phone && !track && ["album", "artist", "playlist", "profile", "channel"].includes(row.kind)}
            <article class="result-row" use:observeOwnershipCard={ownershipRelease ? { key: ownershipRelease.sourceUrl, observe: ownershipVisibility.observe } : undefined} data-merged-row-key={mergedMode ? resultKey(row) : undefined} onfocusin={() => noteMergedFocus(row)} use:observeMusicBrainzArtwork={row} class:expanded={expanded[identity(row)]} oncontextmenu={track && onContext ? (event) => { event.preventDefault(); openResultActions(track, row, event); } : (event) => openAlbumSourceMenu(row, event)}>
              <div class="result-main">
                {#if leadsArtistGroup(shown, _index)}<p class="possible-artist-label">Possibly the same artist</p>{/if}
                {#if phoneRowKind}{@const release = row.kind === "album" ? rowAlbum(row) : null}
                  <ListRow title={row.title} round={["artist", "profile", "channel"].includes(row.kind)} offline={release ? albumOwnership.label(release.sourceUrl) ?? "" : ""} device={(row as { device?: string | null }).device ?? ""}
                    subtitle={release?.credits.length ? release.credits.map(credit => credit.name).join(", ") : namesakeLine(row, alternatives)}
                    label={nonTrackAction(row) ? `${nonTrackAction(row)}: ${row.title}` : row.title} onclick={() => openNonTrackResult(row)} oncontextmenu={event => { if (hasSourceMenu(row)) openAlbumSourceMenu(row, event as MouseEvent & { currentTarget: HTMLElement }); }}>
                    {#snippet art()}{#if artwork.length}<ArtworkImage urls={artwork} />{:else}{row.kind === "artist" ? "♪" : "▤"}{/if}{/snippet}
                    {#snippet trailing()}{#if hasSourceMenu(row)}<button type="button" class="phone-row-menu" aria-label={`More actions for ${row.title}`} onclick={(event) => openAlbumSourceMenu(row, event)}><MenuIcon name="more" /></button>{/if}{/snippet}
                  </ListRow>
                {:else if !track}<div class="result-title">{#if artwork.length}<span class="search-result-art" class:portrait={["artist", "profile", "channel"].includes(row.kind)} aria-hidden="true"><ArtworkImage urls={artwork} /></span>{/if}{#if nonTrackAction(row)}<button class="open-result" aria-label={`${nonTrackAction(row)}: ${row.title}`} title={row.title} aria-keyshortcuts={hasSourceMenu(row) ? "Shift+F10" : undefined} onkeydown={(event) => {
                  if (event.key === "ContextMenu" || (event.shiftKey && event.key === "F10")) openAlbumSourceMenu(row, event);
                }} onclick={() => openNonTrackResult(row)}><strong>{row.title}</strong><span>{nonTrackAction(row)} →</span></button>{:else}<strong class="result-row-title" title={row.title}>{row.title}</strong>{/if}{#if hasSourceMenu(row)}<button type="button" aria-label={`More actions for ${row.title}`} onclick={(event) => openAlbumSourceMenu(row, event)}><MenuIcon name="more" /></button>{/if}</div>{/if}
                {#if !phoneRowKind && row.kind === "album"}{@const release = rowAlbum(row)}{#if release && albumOwnership.label(release.sourceUrl)}<small>{albumOwnership.label(release.sourceUrl)}</small>{/if}{/if}
                {#if !track && !phoneRowKind && (row.subtitle || namesSource)}<p class="subtitle">{#if row.kind === "album" && rowAlbum(row)?.credits.length}{#each rowAlbum(row)!.credits as credit, index}{#if index}, {/if}{#if credit.artist}<button class="artist-credit entity-link" onclick={() => onArtist(credit.artist!, credit.name)}>{credit.name}</button>{:else}<button class="artist-credit entity-link" onclick={() => void openArtistByName(credit.name)}>{credit.name}</button>{/if}{/each}{namesSource ? ` · ${providerName}` : ""}{:else if row.kind === "album" && row.subtitle}<button class="artist-credit entity-link" onclick={() => void openArtistByName(row.subtitle!)}>{row.subtitle}</button>{namesSource ? ` · ${providerName}` : ""}{:else}{#if mergedMode && row.kind === "artist" && alternatives.length > 1}{@const providers = [...new Set(alternatives.map(item => item.sourceId))]}{row.subtitle ? `${row.subtitle} · ` : ""}<span class="artist-source-icons">{#each providers as provider (provider)}<span title={sourceName(provider)}><ProviderLogo provider={provider === "youtube-music" ? "youtube" : provider} size={14} /></span>{/each}</span> {alternatives.length} sources{:else}{[row.subtitle, namesSource ? providerName : null].filter(Boolean).join(" · ")}{/if}{/if}</p>{/if}
                {#if !track && !phone && dateLabel}<p class="subtitle">{dateLabel}</p>{/if}
                {#if bandcampAliasUrl(row)}<a href={bandcampAliasUrl(row)} target="_blank" rel="noreferrer">Open Bandcamp source ↗︎</a>{/if}
                {#if track}
                  {#if onPlaylistTracks && searchSelectionMode}<label class="search-track-select"><input type="checkbox" aria-label={`Select ${track.title} for playlist`} checked={isSearchTrackSelected(row)} onchange={() => toggleSelectedSearchTrack(row)} />Select</label>{/if}
                  <div class="compact-track"><TrackList queueOnly={guest} showNotes={!guest} {showProviderCounts} showLibraryStatus libraryMembership={searchLibraryMembership} showUpcomingAvailability={searchMode === "online" && row.sourceId === "youtube"} tracks={[track]} videoDescription={row.sourceId === "youtube" && row.kind === "video" ? boundedDescription((row.data as { description?: unknown } | null)?.description) : null} presentation="playlist" fixedRowHeight={searchTrackHeight} position={() => rows.slice(0, _index + 1).filter(item => item.track).length} listLabel={`${providerName} track result`} onPlay={guest || isUndownloadedSoulseek(track, row.sourceId) ? undefined : () => playSearchResult(track, row.sourceId, row)} onDownload={guest || !onDownload ? undefined : item => onDownload?.(playbackRow.track ?? item)} onFavorite={guest ? undefined : onFavorite} onNext={onNext ? (item) => onNext(queueSearchTrack(item, row)) : undefined} onQueue={onQueue ? (item) => onQueue(queueSearchTrack(item, row)) : undefined} onArtist={guest ? undefined : onArtistTrack} onAlbum={onTrackAlbum && !guest ? (item) => onTrackAlbum(item, searchMode === "library" && row.sourceId === "library") : undefined} onContext={onContext && !guest ? (item, event) => openResultActions(item, row, event) : undefined} onInfo={guest ? undefined : () => { expanded = { ...expanded, [identity(row)]: !expanded[identity(row)] }; }} meta={() => phone ? track.provider === "slskd" ? "Download to play" : null : [groupedBySource ? null : providerName, playbackRow.sourceId !== row.sourceId ? `Play from ${sourceName(playbackRow.sourceId)}` : track.provider === "slskd" ? "Download to play" : null, searchMode === "online" ? dateLabel : track.releaseDate].filter(Boolean).join(" · ")} metaTail={() => track.durationSeconds ? `${Math.floor(track.durationSeconds / 60)}:${String(Math.floor(track.durationSeconds % 60)).padStart(2, "0")}` : phone && track.provider === RECORDS_SOURCE ? [track.album, track.releaseDate].filter(Boolean).join(" · ") : null} playingTrack={playbackDisplayTrack(playingTrack, playingTrackId, track, alternatives)} bufferingTrack={playbackDisplayTrack(bufferingTrack, bufferingTrackId, track, alternatives)} {playingTrackId} {bufferingTrackId} {paused} /></div>
                  {@const cachedChapterState = chapterState(row)}
                  {@const pendingRecordingCredits = row.sourceId === "musicbrainz" ? recordingCredits[track.providerId] : undefined}
                  {#if expanded[identity(row)]}<p class="result-details">{detailLines(track).join(" · ")}</p>
                    {#if pendingRecordingCredits}
                      {#await pendingRecordingCredits}
                        <p class="result-details" role="status">Loading recording credits…</p>
                      {:then evidence}
                        {@const credits = recordingCreditDisplay(track, evidence)}
                        {#if credits}
                          <dl class="recording-credits">
                            {#if credits.workTitle}<dt>Work</dt><dd>{credits.workTitle}{credits.movement ? ` · ${credits.movement}` : ""}</dd>{/if}
                            {#each credits.credits as credit (`${credit.artist.id}:${credit.role}`)}
                              <dt>{credit.role}</dt><dd><button type="button" onclick={() => onArtist(credit.artist)}>{credit.name}</button></dd>
                            {/each}
                          </dl>
                        {:else}<p class="result-details">No verified classical credits found for this recording.</p>{/if}
                      {:catch}
                        <button type="button" onclick={() => loadRecordingCredits(track.providerId)}>Retry recording credits</button>
                      {/await}
                    {/if}
                    {#if canLookUpChapters(row) && (cachedChapterState === "loading" || cachedChapterState === "unavailable" || cachedChapterState === "unknown" || !cachedChapterState)}
                      {#if cachedChapterState === "loading"}<span class="chapter-lookup-status" role="status">Checking chapters…</span>{:else}<button class="chapter-check" onclick={() => void inspectChapters(row)}>{cachedChapterState === "unavailable" ? "Retry chapter check" : "Check for chapters"}</button>{/if}
                    {/if}
                  {/if}
                {:else if row.sourceId === "soulseek" && row.kind === "album" && soulseekFolder(row)}
                  {@const folder = soulseekFolder(row)!}
                  <p class="soulseek-unverified">Source-reported peer folder · unverified metadata{folder.inferredArtist ? ` · inferred artist ${folder.inferredArtist}` : ""}{Number.isFinite(folder.observedFileCount) ? ` · ${folder.observedFileCount} observed search hits` : ""}. Search hits do not establish the complete folder listing.</p>
                  {@render peerFolderFiles(folder)}
                {:else if row.sourceId === "soulseek" && row.kind === "artist"}
                  {@const artistData = row.data && typeof row.data === "object" ? (row.data as { soulseekArtistGroup?: { inferredName?: string; evidence?: string; folderCount?: number } }).soulseekArtistGroup : undefined}
                  {@const artistFolders = soulseekArtistFolders(row)}
                  <p class="soulseek-unverified">Source-derived artist grouping · inferred from peer filename observations. Not a verified artist profile.</p>
                  {#if artistData?.inferredName}<p class="subtitle">Inferred name: {artistData.inferredName}{artistData.evidence ? " · Peer folder metadata" : ""}{Number.isFinite(artistData.folderCount) ? ` · ${artistData.folderCount} observed folders` : ""}</p>{/if}
                  {#if artistFolders.length}<div class="soulseek-artist-folders" aria-label={`${row.title} peer folders`}>
                    {#each artistFolders as folder (folder.identity)}<section class="soulseek-folder-card" aria-label={`${folder.folderName} peer folder`}>
                      <strong>{folder.folderName}</strong><p class="soulseek-unverified">Source-reported peer folder · unverified metadata{folder.inferredArtist ? ` · inferred artist ${folder.inferredArtist}` : ""}{Number.isFinite(folder.observedFileCount) ? ` · ${folder.observedFileCount} observed search hits` : ""}. Search hits are incomplete until browsed.</p>
                      {@render peerFolderFiles(folder)}
                    </section>{/each}
                  </div>{:else}<p class="soulseek-unverified">No observed folder locators are available for this artist group yet.</p>{/if}
                {:else if ["playlist","profile","channel"].includes(row.kind) || row.kind === "album" || (["spotify", "bandcamp"].includes(row.sourceId) && row.kind === "artist")}
                  {#if ["spotify", "youtube"].includes(row.sourceId) && row.kind === "playlist" && onAddRemotePlaylist}<button class="add-playlist-result" type="button" disabled={playlistImportDone.includes(identity(row))} onclick={() => void addPlaylistResult(row)}>{playlistImportBusy.includes(identity(row)) ? "Adding…" : playlistImportDone.includes(identity(row)) ? "Added to library" : "Save to Library"}</button>{#if playlistImportBusy.includes(identity(row))}<span class="notice" role="status">{playlistImportProgress[identity(row)] ?? "Adding playlist…"}</span><button type="button" onclick={() => cancelPlaylistImport(row)}>Cancel import</button>{/if}{#if playlistImportProgress[identity(row)] && !playlistImportBusy.includes(identity(row))}<Notice>{playlistImportProgress[identity(row)]}</Notice>{/if}{#if playlistImportErrors[identity(row)]}<Notice kind="error">{playlistImportErrors[identity(row)]}</Notice>{/if}{/if}
                {:else}
                  {@const metadata = row.data && typeof row.data === "object" ? row.data as Record<string, unknown> : {}}
                  {@const details = [metadata.description, metadata.creator ?? metadata.uploader, metadata.uploadDate ? `Uploaded ${metadata.uploadDate}` : null, metadata.releaseDate ? `Released ${metadata.releaseDate}` : null].filter((value): value is string => typeof value === "string" && Boolean(value.trim()) && value.trim() !== row.subtitle?.trim())}
                  {#if details.length}
                    <button class="details-toggle" aria-expanded={Boolean(expanded[identity(row)])} onclick={() => expanded = { ...expanded, [identity(row)]: !expanded[identity(row)] }}>{expanded[identity(row)] ? "Hide details" : "Details"}</button>
                    {#if expanded[identity(row)]}<p class="result-details">{details.join(" · ")}</p>{/if}
                  {/if}
                  {#if row.url && row.kind !== "artist"}<a class="entity-link" href={row.url} target="_blank" rel="noreferrer">Open source ↗︎</a>{/if}
                {/if}

              </div>
            </article>
      {/snippet}
    </VirtualResults>
  {/snippet}
  {#if !phone || coverageNeedsAttention}{@render sourceCoverage(false)}{/if}
  {#if submitted && !sections.length && !searching && displayedSources.some(provider => statuses[provider.id] === "Complete")}
    <EmptyState class="search-empty" icon="search" title={displayedSources.length === 1 ? `No results from ${displayedSources[0]!.name}.` : "No results from the selected sources."} />
  {/if}
  {#each sections as section (section.id)}
    {@const { rows } = section}
    {@const groupId = `search-results-${section.id}`}
    <section class="source-group" data-kind={sectionKind(section.id)} aria-label={`${section.name} results`}>
      <header>
        <!-- Under "All" on a phone the heading opens its type. -->
        {#if phone && kind === "all" && section.rows.length && phoneTypeChoices.some(item => item.id === section.id && !item.disabled)}
          <h3><button type="button" class="phone-type-heading" aria-label={`See all ${rows.length} ${section.name.toLowerCase()}`} onclick={() => openType(section.id)}><span>{section.name}</span><span class="source-count">{rows.length} ›</span></button></h3>
        {:else}
          <h3>{section.name}</h3>
          {#if !phone && previewed(section)}<button type="button" class="see-all-results" aria-label={`See all ${rows.length} ${section.name.toLowerCase()}`} onclick={() => openType(section.id)}>See all {rows.length}</button>{:else}<span class="source-count">{rows.length}</span>{/if}
        {/if}
      </header>
      <div id={groupId}>
        {#if section.groups}
          {#each section.groups as group (group.id)}
            {@const collapsed = Boolean(collapsedSources[`${section.id}:${group.id}`])}
            {@const groupRowsId = `${groupId}-${group.id.replace(/[^a-zA-Z0-9_-]/g, "-")}`}
            <div class="source-subgroup" role="group" aria-label={`${group.name} ${section.name.toLowerCase()}`}>
              <h4><button type="button" class="source-toggle" aria-expanded={!collapsed} aria-controls={groupRowsId} aria-label={`${collapsed ? "Expand" : "Collapse"} ${group.name} ${section.name.toLowerCase()}`} onclick={() => collapsedSources = { ...collapsedSources, [`${section.id}:${group.id}`]: !collapsed }}>{collapsed ? "▸" : "▾"} {group.name}</button><span class="source-count">{group.rows.length}</span></h4>
              <div id={groupRowsId} hidden={collapsed}>
                {@render resultRows(group.rows, previewed(section) ? group.rows.slice(0, PREVIEW_ROWS) : group.rows, `${section.id}:${group.id}`)}
                {#if !previewed(section) && sourcesWithMore.some(source => source.id === group.id)}<button type="button" class="load-more" disabled={statuses[group.id] === "Loading more…"} onclick={() => void runSearch(group.id)}>Load more from {group.name}</button>{/if}
              </div>
            </div>
          {/each}
        {:else}
          {@render resultRows(rows, previewed(section) ? rows.slice(0, PREVIEW_ROWS) : rows, section.id)}
        {/if}
      </div>
    </section>
  {/each}
    <div class="search-tail" aria-hidden="true" use:autoPage={automaticSearchPage}></div>
    {#if submitted && sourcesWithMore.length && !(groupedBySource && kind !== "all")}
      <button type="button" class="load-more more-results" disabled={loadingResults || collectingSearch} onclick={() => { for (const { id } of sourcesWithMore) void runSearch(id); }}>Load more results</button>
    {/if}
  </div>
  </div>
</section>

{#if albumSourceMenu}
  {@const alternatives = mergedGroupByRow.get(identity(albumSourceMenu.row))?.items ?? []}
  {@const release = albumSourceMenu.row.kind === "album" ? rowAlbum(albumSourceMenu.row) : null}
  {#snippet sources()}
      {#if alternatives.length > 1}
        <details class="catalog-alternatives">
          <summary>Sources and editions · {alternatives.length}</summary>
          <ul>
            {#each alternatives as alternative (identity(alternative))}
              {@const edition = alternative.kind === "album" ? rowAlbum(alternative) : null}
              <li>
                <span>{sourceName(alternative.sourceId)} · {alternative.title}{alternative.subtitle ? ` · ${alternative.subtitle}` : ""}</span>
                {#if nonTrackAction(alternative)}
                  <button onclick={() => { openNonTrackResult(alternative, false); albumSourceMenu = null; }}>Open in {sourceName(alternative.sourceId)}</button>
                {:else if alternative.url}
                  <a href={alternative.url} target="_blank" rel="noreferrer">Open {sourceName(alternative.sourceId)} ↗︎</a>
                {/if}
                {#if edition && onDownloadAlbum}
                  <button type="button" onclick={() => { albumSourceMenu = null; void onDownloadAlbum?.(edition); }}>Download from {sourceName(alternative.sourceId)}</button>
                {/if}
              </li>
            {/each}
          </ul>
        </details>
      {/if}
  {/snippet}
  <ActionSheet label={`Actions for ${albumSourceMenu.row.title}`} title={albumSourceMenu.row.title} anchor={albumSourceMenu.anchor} groups={resultMenuGroups(albumSourceMenu.row)} extra={alternatives.length > 1 ? sources : undefined} onClose={() => albumSourceMenu = null} />
{/if}

<style>
  .artist-credit{cursor:pointer}
  .artist-search-suggestions{box-sizing:border-box;position:absolute;z-index:8;inset:calc(100% + 4px) 0 auto;max-height:min(260px,45vh);margin:0;overflow:auto;list-style:none}
  .artist-search-suggestions button{justify-content:space-between;gap:.75rem}
  .artist-search-suggestions small{color:var(--muted);overflow-wrap:anywhere}
  .recording-credits{display:grid;grid-template-columns:auto minmax(0,1fr);gap:.3rem .8rem;margin:.45rem 0;font-size:.82rem}
  .recording-credits dt{color:var(--muted)}
  .recording-credits dd{margin:0;overflow-wrap:anywhere}
  .recording-credits button{border:0;padding:0;background:none;color:var(--accent);text-decoration:underline;text-align:left}
  .search-toolbar { display:contents; }
  .landing-recent-searches { min-width: 0; padding: 4px var(--search-inline-inset, 12px); }
  .landing-recent-searches h2 { font-size: .84rem; margin: 0 0 4px; color: var(--muted); }
  .landing-recent-searches ul { display: flex; flex-wrap: wrap; gap: 3px 5px; list-style: none; margin: 0; padding: 0; }
  .landing-recent-searches li { min-width: 0; max-width: 100%; }
  .landing-recent-searches button { min-height: 44px; max-width: 100%; text-align: start; white-space: normal; overflow-wrap: anywhere; }
  :global(.app-shell.phone) .landing-recent-searches { padding-inline: 12px; }

  .search-control-label { color: var(--muted); font-size: .78rem; white-space: nowrap; }
  /* Wide layouts take no row for sources that answered (⋯ brings it up); "Load more results" below the list pages them. */
  :global(.app-shell:not(.phone)) .catalog-coverage.no-failure { display: none; }
  /* Wide layouts: sources and types share one row where there is room; the controls name themselves. */
  :global(.app-shell:not(.phone)) .primary-controls-toolbar .search-control-label { display: none; }
  .search-type-group { display: flex; align-items: center; gap: .4rem; min-width: 0; }
  .search-active-filters { display: flex; align-items: center; gap: 6px; min-width: 0; overflow-x: auto; padding: 2px; }
  .search-active-filters > button { flex: 0 0 auto; max-width: min(17rem, 75%); min-height: 32px; white-space: nowrap; font-size: .8rem; }
  .search-filter-chip { display: inline-flex; align-items: center; gap: 6px; border-radius: var(--preset-corner, 20px); }
  .search-filter-chip > span:first-child { overflow: hidden; text-overflow: ellipsis; }
  .search-filters-reset { color: var(--muted); }
  .search-options-reset { min-height: 44px; }
  @media (max-width: PHONE_MAX_WIDTH), (pointer: coarse) and (max-height: PHONE_SHORT_MAX_HEIGHT) {
    .search-active-filters > button { min-height: 44px; }
    .search-type-group { flex-wrap: wrap; }
  }
  .search-toolbar:not(.phone-sheet-open) > * { flex:none; }
  .search-tail { flex:0 0 1px }
  .search-content { display:flex; flex:1; flex-direction:column; gap:inherit; min-height:0; overflow-y:auto; overflow-x:hidden; padding-inline:var(--search-inline-inset); }
  /* This column scrolls, so no row of it may shrink: a row that clips (the chip row scrolls sideways) would lose half its height. */
  .search-content > :global(*) { flex-shrink:0; }
  .search-content .results-text-filter.sticky-toolbar { top:var(--search-form-height); }
  /* The recent-searches and suggestion lists hang over the sticky results filter, which shares the form's sticky level. */
  .search-content > .search-form:focus-within { z-index:8; }
  .search-content > .desktop-search-form, .search-content .results-text-filter {
    margin-inline:calc(-1 * var(--search-inline-inset)); padding-inline:var(--search-inline-inset);
  }
  :global(.app-shell.phone) .search-panel { --search-inline-inset:0px; }
  .more-results { align-self:center; min-height:44px; }
  .phone-type-heading { display: flex; align-items: center; justify-content: space-between; width: 100%; min-height: 44px; margin: -7px 0; padding: 0; border: 0; background: none; box-shadow: none; color: inherit; font: inherit; }
  .source-group > header:has(.phone-type-heading) h3 { flex: 1; }
  /* The 44 px heading is its own spacing: no padding above or below it. */
  :global(.app-shell.phone) .search-panel .source-group:has(> header .phone-type-heading) { padding-top: 0; }
  :global(.app-shell.phone) .search-panel .source-group > header:has(.phone-type-heading) { padding: 0; }
  .phone-start { display: grid; gap: 10px; padding: 4px 12px 12px; min-width: 0; }
  .phone-start section { min-width: 0; }
  .phone-start h2 { margin: 0 0 4px; font-size: .84rem; color: var(--muted); }
  .phone-start-head { display: flex; justify-content: space-between; align-items: center; }
  .phone-start-head button, .phone-recent, .phone-recent-remove { border: 0; background: none; box-shadow: none; }
  .phone-start-head button { color: var(--muted); font-size: .8rem; min-height: 36px; }
  .phone-start ul { list-style: none; margin: 0; padding: 0; }
  .phone-start li { display: flex; border-top: 1px solid var(--line); }
  .phone-recent { flex: 1; min-width: 0; min-height: 44px; padding: 0 2px; text-align: start; white-space: normal; overflow-wrap: anywhere; }
  .phone-recent-remove { width: 44px; min-height: 44px; color: var(--muted); }
  .phone-start-tiles { display: flex; flex-wrap: wrap; gap: 6px; }
  .phone-start-tiles button { min-height: 44px; margin: 0; }
  .phone-start-tiles button[aria-pressed="true"] { border-color: var(--accent); }
  .phone-result-actions { display: grid; gap: 4px; }
  .phone-result-actions button { min-height: 44px; }
  .phone-result-count { flex: none; font-size: .8rem; color: var(--muted); }
  .sr-only { position: absolute; width: 1px; height: 1px; min-height: 0; overflow: hidden; clip-path: inset(50%); }
  .see-all-results { flex:none; min-height:0; margin:0; padding:.2rem .25rem; border:0; background:none; color:var(--accent,#9dbfff); font-size:.82rem; font-weight:600; }
  .source-subgroup > h4 { display:flex; align-items:center; justify-content:space-between; gap:.75rem; margin:0; padding:.25rem .15rem; font-size:.85rem; }
  .source-subgroup .source-count { color:var(--muted); font-size:.82rem; font-weight:400; }
  .source-subgroup + .source-subgroup { margin-top:.35rem; }
  /* The padding keeps the field's focus ring whole, and rows off it, while the form is pinned. */
  .search-content > .search-form { flex-wrap:nowrap; align-items:center; padding-block:3px; }
  .search-content > .search-form .search-input-wrap { flex:1 1 0; min-width:0; }
  .search-content > .search-form > button { flex:none; white-space:nowrap; }
  .source-field{display:inline-flex;align-items:center;gap:6px;min-width:0;max-width:100%;justify-self:start}
  .possible-artist-label{margin:0 0 .2rem;font-size:.7rem;color:var(--muted)}
  .artist-source-icons{display:inline-flex;gap:.25rem;vertical-align:middle}
  .sources-toggle{
    display:inline-flex;
    align-items:center;
    justify-content:space-between;
    gap:8px;
    min-width:0;
    max-width:14rem;
    padding:0 8px 0 10px;
  }
  .source-value{overflow:hidden;text-overflow:ellipsis}
  .sources-toggle :global(svg){flex:none;width:14px;height:14px;color:var(--muted)}
  .source-picker{
    position:fixed;
    z-index:1000;
    display:flex;
    flex-direction:column;
    gap:6px;
    width:min(320px,calc(100vw - 16px));
    box-sizing:border-box;
    overflow:hidden;
  }
  .source-picker-actions{display:flex;align-items:center;gap:6px;flex-wrap:wrap;padding:2px}
  .source-picker-actions strong{margin-right:auto;font-size:.82rem}
  .source-picker-actions button{padding-inline:10px}
  .source-picker-options{min-height:0;overflow:auto;display:grid;gap:2px;padding:2px}
  .source-picker-row{
    flex-direction:row;
    align-items:flex-start;
    margin:0;
    border:1px solid transparent;
    font-size:.82rem;
    line-height:1.35;
  }
  .catalog-coverage,.catalog-alternatives{margin:.25rem .15rem;font-size:.75rem;color:var(--muted)}
  .catalog-coverage summary,.catalog-alternatives summary{cursor:pointer;width:fit-content;padding:.25rem .15rem}
  .catalog-coverage ul,.catalog-alternatives ul{list-style:none;margin:.25rem 0;padding:0 .35rem}
  .catalog-coverage li,.catalog-alternatives li{display:flex;align-items:center;gap:.5rem;flex-wrap:wrap;padding:.25rem 0;overflow-wrap:anywhere}
  .catalog-coverage li>span:first-child,.catalog-alternatives li>span:first-child{flex:1 1 12rem;min-width:0}
  .catalog-coverage button,.catalog-alternatives button{font-size:inherit;padding:.25rem .5rem}
  .source-picker-row:focus-within{border-color:var(--accent)}
  .source-picker-row input{margin:2px 0 0;flex:none;accent-color:var(--accent)}
  .source-picker-row span{min-width:0;overflow-wrap:anywhere}
  .source-picker-row small{display:block;color:var(--muted);font-size:.72rem}
  @media(max-height:280px){.source-picker{display:block;overflow:auto}.source-picker-options{overflow:visible}}
  @container search-pane (max-width:640px){.source-field{grid-column:1/-1}}

  .source-toggle{border:0;padding:.15rem .25rem;background:transparent;color:inherit;font:inherit;font-weight:650;text-align:left;cursor:pointer}.source-toggle:focus-visible{outline:2px solid var(--accent,#9dbfff);outline-offset:2px}
  .search-panel{--search-inline-inset:1rem;--panel:var(--surface,#17191c);--border:var(--line,#454a50);display:flex;flex-direction:column;gap:.85rem;min-width:0;min-height:0;height:100%;overflow:hidden;padding-block:1rem;color:var(--text,#eee);background:var(--panel,#17191c);border-radius:var(--preset-corner, 12px);container-name:search-pane;container-type:inline-size}
  .search-form,.source-group>header{display:flex;align-items:center;justify-content:space-between;gap:.75rem;min-width:0}.search-input-wrap{position:relative;flex:1;min-width:0}.search-form .search-input-wrap input{box-sizing:border-box;width:100%;min-width:0}.search-history-menu{position:absolute;z-index:60;top:calc(100% + 4px);left:0;right:0;max-height:300px;overflow:auto;margin:0;padding:4px;border:1px solid var(--border,#454a50);border-radius:var(--preset-corner, 8px);background:var(--surface,#202328);box-shadow:0 8px 24px #0008}.search-history-menu button{display:flex;width:100%;flex-direction:column;align-items:flex-start;gap:2px;padding:8px;text-align:left;border:0;background:transparent}.search-history-menu button:hover,.search-history-row[aria-selected="true"] .history-query{background:var(--raised,#2a2e34)}.search-history-menu small{color:var(--muted,#a3a8ae);font-size:.75rem}.search-history-heading,.search-history-row{display:flex;align-items:center;gap:4px}.search-history-heading{justify-content:space-between;padding:4px 6px 6px;color:var(--muted,#a3a8ae);font-size:.78rem}.search-history-heading .clear-search-history{padding:3px 6px;border:0;background:transparent;color:var(--accent,#9dbfff);font-size:.74rem}.search-history-row{border-radius:var(--preset-corner, 6px)}.search-history-row .history-query{flex:1;min-width:0}.search-history-row .remove-search-history{flex:none;width:30px;height:30px;justify-content:center;align-items:center;padding:0;border:0;background:transparent;color:var(--muted,#a3a8ae);font-size:18px}.search-history-row .remove-search-history:hover{color:var(--text,#eee)}.source-group>header h3,.source-group>header span{min-width:0;overflow-wrap:anywhere}.source-group>header span,.subtitle,.search-empty,.result-details{color:var(--muted,#a3a8ae);font-size:.82rem}.sr-only{position:absolute;width:1px;height:1px;padding:0;margin:-1px;overflow:hidden;clip:rect(0,0,0,0);white-space:nowrap;border:0}.collection-status{display:flex;align-items:center;gap:.5rem;font-size:.8rem;color:var(--muted,#a3a8ae)}

  input,select{font:inherit}input,select{color:inherit;background:var(--surface,#202328);border:1px solid var(--border,#454a50);border-radius:var(--preset-corner, 7px);padding:.5rem .65rem}select:disabled{opacity:.55;cursor:default}.search-form input{flex:1;min-width:0;height:36px;padding:.35rem .6rem}.search-form button{min-height:36px;padding:.35rem .6rem}.search-form .search-input-wrap.has-text input{padding-right:36px}.search-form .search-input-clear{position:absolute;top:0;right:0;width:36px;height:100%;min-height:0;padding:0;border:0;background:transparent;color:var(--muted,#a3a8ae)}.search-form .search-input-clear:hover{color:inherit}:global(.filters){display:flex;gap:.4rem;flex-wrap:wrap}:global(.filters button){font-size:.84rem}
  .scope-controls{display:grid;grid-template-columns:auto minmax(0,1fr);align-items:center;gap:.55rem;min-width:0}:global(.search-mode){display:flex;min-width:0;padding:3px;gap:2px;border:1px solid var(--border,#454a50);border-radius:var(--preset-corner, 9px);background:var(--surface,#202328)}:global(.search-mode button){min-width:0;padding:.4rem .65rem;font-size:.82rem;white-space:nowrap}.library-helper{grid-column:2/-1;min-width:0;margin:0;color:var(--muted,#a3a8ae);font-size:.76rem;line-height:1.35}.scope-hint{margin:0;color:var(--muted,#a3a8ae);font-size:.8rem;line-height:1.4}
  .source-results{display:flex;flex-direction:column;gap:.65rem;min-width:0}.source-group{min-width:0;max-width:100%;border:1px solid var(--border,#383d43);border-radius:var(--preset-corner, 10px);padding:.55rem}.source-group>header{padding:0 .15rem .35rem}.source-group h3{margin:0;font-size:.93rem}.result-row{min-width:0;border-top:1px solid var(--border,#30343a);padding:.5rem .15rem}.result-main{min-width:0;overflow-wrap:anywhere}.result-title{display:flex;align-items:center;gap:.5rem;min-width:0}.result-title strong{font-size:.92rem;min-width:0;overflow-wrap:anywhere}.result-row-title{flex:1 1 auto;overflow:hidden;text-overflow:ellipsis;white-space:nowrap}.search-result-art{position:relative;display:grid;place-items:center;flex:0 0 32px;width:32px;height:32px;overflow:hidden;border-radius:var(--preset-corner, 4px);background:var(--surface,#202328);color:var(--muted,#a3a8ae)}.search-result-art.portrait{border-radius:50%}.subtitle{margin:.2rem 0 0 .1rem;overflow-wrap:anywhere}.open-result{display:inline-flex;align-items:baseline;flex:1 1 auto;gap:.45rem;max-width:100%;min-width:0;border:0;padding:.2rem 0;background:none;text-align:left;color:inherit;font-weight:600;white-space:normal;overflow-wrap:anywhere}.open-result strong{flex:1 1 auto;min-width:0;overflow:hidden;text-overflow:ellipsis;white-space:nowrap}.open-result span{flex:none;color:var(--accent,#9dbfff);font-size:.76rem}.result-main>a{display:inline-block;margin-top:.35rem;color:var(--accent,#9dbfff);font-size:.78rem;overflow-wrap:anywhere}.details-toggle{margin-top:.4rem;padding:.3rem .45rem;font-size:.75rem}.result-details{margin:.35rem 0;overflow-wrap:anywhere}.chapter-details{margin-top:.4rem;max-width:100%}.chapter-badge{display:inline-flex;margin-top:.4rem;border-radius:var(--preset-corner, 999px);background:var(--surface,#202328);padding:.2rem .55rem;color:var(--muted,#a3a8ae);font-size:.72rem;white-space:normal;overflow-wrap:anywhere}.chapter-badge.available{color:var(--accent,#9dbfff);cursor:pointer}.chapter-check{margin:.25rem 0;padding:.2rem .4rem;font-size:.72rem;color:var(--muted,#a3a8ae)}.chapter-lookup-status{margin:.25rem;color:var(--muted,#a3a8ae);font-size:.72rem}.chapter-list{margin-top:.55rem;padding:.45rem;border-left:2px solid var(--accent,#9dbfff);min-width:0}.chapter-row{display:flex;align-items:center;gap:.3rem;margin-top:.35rem;min-width:0;flex-wrap:wrap}.chapter-row span{flex:1 1 10rem;min-width:0;font-size:.78rem;overflow-wrap:anywhere}.chapter-row button{font-size:.76rem;padding:.35rem .5rem}.error{color:var(--danger)}.load-more{margin:.4rem}.search-empty{padding:.25rem;overflow-wrap:anywhere}.source-group a{color:var(--accent,#9dbfff)}
  .search-playlist-selection{display:flex;align-items:center;gap:.5rem;padding:.4rem .55rem;border:1px solid var(--border,#454a50);border-radius:var(--preset-corner, 8px);margin:.4rem 0}.search-playlist-selection span{margin-right:auto}.search-track-select{display:inline-flex;align-items:center;gap:.25rem;font-size:.75rem;color:var(--muted,#a3a8ae)}.add-playlist-result{margin:.4rem .45rem 0 0}
  .queue-search-results{flex:none;min-height:36px;padding:.3rem .7rem;font-size:.8rem;white-space:nowrap}
  .result-row:has(.compact-track){padding:0 .15rem}
  /* A short phone (an SE with Safari's bars): results come before the status of
     sources that have nothing to report. */
  @media (max-height: 600px) {
    :global(.app-shell.phone) .search-panel { padding-block: .35rem; }
    :global(.app-shell.phone) .source-results > .catalog-coverage.calm { order: 1; }
  }
  @media(max-width:640px){.search-panel{--search-inline-inset:.7rem;padding-block:.7rem}.search-form{flex-wrap:wrap}.search-form .search-input-wrap{flex:1 1 100%}.search-form input{flex-basis:100%}.scope-controls{grid-template-columns:auto minmax(0,1fr)}:global(.search-mode){grid-column:1/-1;justify-self:start}.library-helper{grid-column:1/-1}:global(.search-mode button){padding:.4rem .5rem}.chapter-row{flex-wrap:wrap}.chapter-row span{flex-basis:100%}}
  @container search-pane (max-width:640px){.search-form{align-items:flex-start;flex-wrap:wrap}.search-form input{flex:1 1 100%}.scope-controls{grid-template-columns:minmax(0,1fr) minmax(0,2fr)}:global(.search-mode){grid-column:1/-1;justify-self:start}.library-helper{grid-column:1/-1}.source-group>header{align-items:flex-start;flex-wrap:wrap}.result-title{align-items:flex-start}.chapter-row span{flex-basis:100%}}
  @media(min-width:641px){.search-panel{--search-inline-inset:.75rem;gap:.45rem;padding-block:.75rem}.scope-controls{display:flex;justify-content:flex-start;gap:.45rem;min-width:0;flex-wrap:wrap}.library-helper{margin:0}:global(.filters){gap:.3rem}:global(.filters button){padding:.32rem .55rem;font-size:.78rem}.collection-status{flex-wrap:wrap}}
  @media(min-width:641px){.primary-controls-toolbar{display:flex;align-items:center;gap:.5rem;flex-wrap:wrap;min-width:0}.primary-controls-toolbar .scope-controls{flex:0 1 auto}.primary-controls-toolbar :global(.filters){flex:1 1 auto;align-items:center}}

  .search-playlist-selection{min-width:0;max-width:100%;flex-wrap:wrap;margin:0;padding:0;border:0}
  .soulseek-unverified,.soulseek-folder-status{margin:.35rem 0;color:var(--muted,#a3a8ae);font-size:.78rem;line-height:1.4}
  .soulseek-browse { margin-block:.2rem; }
  .folder-file-toolbar { display:flex; align-items:center; flex-wrap:wrap; gap:6px 14px; margin-block:.5rem; padding-block:.5rem; border-block:1px solid var(--line); }
  .folder-file-actions { display:flex; align-items:center; flex-wrap:wrap; gap:6px; }
  .soulseek-download-folder { display:inline-flex; align-items:center; justify-content:center; gap:6px; }
  .soulseek-download-folder :global(svg) { width:16px; height:16px; }
  .soulseek-browse:disabled{opacity:.65;cursor:wait}
  .soulseek-artist-folders{display:grid;gap:.5rem;margin:.5rem 0}
  .soulseek-folder-card{padding:.55rem;border:1px solid var(--border,#454a50);border-radius:var(--preset-corner, 8px);background:color-mix(in srgb,var(--panel,#17191c) 82%,white 3%)}
  .soulseek-folder-track-list{margin:.5rem 0;max-height:28rem;overflow:auto}
</style>
