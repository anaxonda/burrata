<script lang="ts">
  import HeartIcon from "./HeartIcon.svelte";
  import PageError from "./PageError.svelte";
  import Notice from "./Notice.svelte";
  import CollectionActions from "./CollectionActions.svelte";
  import ListHeader from "./ListHeader.svelte";
  import ListStatusLine from "./ListStatusLine.svelte";
  import { defaultState, downloadAvailabilityOf, type ListFilterSpec, type ListFilterState, lengthState, lengthValues, durationRange } from "./lib/list-filters";
  import { restoreSavedOnce, trackListSpec, trackSortChoices } from "./lib/list-filter-bridge";
  import { searchFold } from "./lib/search-fold";
  import { matchesListFilter } from "./lib/list-filter";
  let downloadAvailability = $state<"all"|"downloaded"|"not-downloaded">("all");
  import { trackSortAvailability, trackSortOptionLabel } from "./lib/track-sort-availability";
  import { getContext, onMount, setContext, tick, untrack, type Snippet } from "svelte";
  import { getScrollTop, setScrollTop } from "./lib/page-scroll";
  import { call } from "./lib/api";
  import { FAVORITE_MEMBERSHIP, type FavoriteMembership } from "./lib/favorite-membership";
  import { broadcast, radioDetail, radioSongTrackIdentity } from "./lib/radio-song-identity";
  import { normalizeRecordingIsrc } from "./lib/recording-information";
  import type { Track } from "./lib/types";
  import TrackList from "./TrackList.svelte";
  import StationArtwork from "./StationArtwork.svelte";
  import EntityCard from "./EntityCard.svelte";
  import { gridCardPrefs } from "./lib/grid-card-prefs.svelte";
  import StationLogo from "./StationLogo.svelte";
  import PhoneSearchHeader, { type PhoneSearchNav } from "./PhoneSearchHeader.svelte";
  import StationSearch, { type StationDirectorySelection, type StationSearchDraft, type StationSearchState } from "./StationSearch.svelte";
  import { directStationLogo, resolveStationLogo, type StationLogoLookup } from "./lib/radio-station-art";
  import { isPhone } from "./lib/phone.svelte";
  import { radioSecondary } from "./lib/phone-list";
  import PlaylistMenu from "./PlaylistMenu.svelte";
  import MenuIcon from "./MenuIcon.svelte";
  import type { StationActions } from "./lib/station-menu";
  import { isRemoved, removeWithUndo } from "./lib/undo-removal.svelte";
  import { identifiedAgoLabel, showLastIdentification } from "./lib/radio-identification-age";
  import { filterTracks, sortTracks, type SortDirection, type TrackSortField } from "./lib/track-sort";

  import { stationPlaceLink } from "./lib/place-links";
  import type { ArtistPlacesEntry } from "./lib/artist-places";
  import type { StationLocation } from "./lib/radio-map";
  import { stationVotes } from "./lib/radio-browser-view";

  export type RadioNavigationState = { scrollTop: number; stationFilter: string; ownerDirectory?: { show: boolean; search: StationSearchState } };
  export type RadioStation = {
    id: string; name: string; streamUrl: string; sourceUrl: string;
    provider?: string | null; country?: string | null; tags?: string | null; homepageUrl?: string | null;
    faviconUrl?: string | null; favicon?: string | null; bitrate?: number | null; bitrateKbps?: number | null; codec?: string | null; language?: string | null; isCustom?: boolean;
    description?: string | null; location?: StationLocation | null;
  };
  type RadioStationDetails = Partial<RadioStation> & { stationId: string; nowPlaying?: RadioTrackMetadata | null; history?: RadioTrackMetadata[]; historyAvailable?: boolean; note?: string };
  export type RadioStationSearchResult = RadioStation & { votes?: number };
  export type RadioTrackMetadata = {
    stationId: string; artist: string; title: string; album?: string | null; year?: string | null;
    identifiers?: { isrc?: string | null; shazamId?: string | null; appleMusicUrl?: string | null } | null;
    artworkUrl?: string | null; sourceUrl: string; metadataConfidence: string; observedAt?: string | null;
  };
  type RadioMetadata = {
    stationId: string; nowPlaying: RadioTrackMetadata | null; secondsRemaining?: number | null;
    history: RadioTrackMetadata[]; historyAvailable: boolean; note: string;
  };

  let {
      directory, ownerDiscovery, discoveryTabs, phoneNav, mobileBack, mobileOptions, onExploreStationPlace, onPlayStation, onPausePlayback, onArtist, playingStationId = "", playOnStationClick = false, onNowPlaying, selectedStationId: requestedStationId = "", onStationsChanged, stationNames={}, savedStations,
    onPlayTrack, onDownloadTrack, onFavoriteTrack, onQueueTracks, onAddTrackToPlaylist, onAddSelectedToPlaylist, onTrackContext, onInfoTrack, onTrackAlbum, stationActions, editStationUrlId = "", onStationUrlEditOpened, onOpenHistory, onIdentifyPlayingStation, identifyingPlayingStation = false, currentStationMetadata, playingTrack, bufferingTrack, playingTrackId = "", bufferingTrackId = "", paused = false, favoriteTrackIds = [],
  }:
    { onPlayStation: (station: RadioStation) => void; onPausePlayback?: () => void; onArtist: (track: Track) => void; playingStationId?: string; playOnStationClick?: boolean; onNowPlaying?: (station: RadioStation, track: RadioTrackMetadata | null) => void; selectedStationId?: string; onStationsChanged?: (stations: RadioStation[]) => void;stationNames?:Record<string,string>; savedStations?:RadioStation[];
      onPlayTrack?: (track: Track, tracks: Track[], index: number) => void | Promise<void>; onDownloadTrack?: (track: Track) => void | Promise<void>; onFavoriteTrack?: (track: Track) => void | Promise<void>;
      onQueueTracks?: (tracks: Track[], mode: "next" | "append") => void | Promise<void>; onAddTrackToPlaylist?: (track: Track) => void | Promise<void>; onTrackContext?: (track: Track, event: MouseEvent) => void;
      onAddSelectedToPlaylist?: (tracks: Track[]) => void | Promise<void>;
      onInfoTrack?: (track: Track) => void | Promise<void>;
      onTrackAlbum?: (track: Track) => void | Promise<void>;
      /** The app's station menu actions, shared with the sidebar and the library list. */
      stationActions?: (station: RadioStation) => StationActions;
      editStationUrlId?: string; onStationUrlEditOpened?: () => void;
      onOpenHistory?: (stationId: string) => void;
      onIdentifyPlayingStation?: () => Promise<void>; identifyingPlayingStation?: boolean; currentStationMetadata?: RadioTrackMetadata | null;
      playingTrack?: Track | null; bufferingTrack?: Track | null;
      playingTrackId?: string; bufferingTrackId?: string; paused?: boolean;
      favoriteTrackIds?: string[];
      /** A guest can use the public directory and stations explicitly shared with them. */
      directory?: {
        canSearch?: boolean; browseAllowed?: boolean; session?: object; search: StationSearchState;
        onSearch: (search: StationSearchState) => void; onDraft?: (draft: StationSearchDraft) => void;
        onOpen: (station: RadioStation) => void; resolveLogo?: StationLogoLookup;
        shared?: { status: "loading" | "ready" | "failed"; retry: () => void };
        favorites?: { stations: RadioStation[]; show: boolean; onShow: (show: boolean) => void; onToggle: (station: RadioStation) => void };
      };
      ownerDiscovery?: {
        show: boolean; browseAllowed?: boolean; search: StationSearchState; onShow: (show: boolean) => void;
        onDraft: (draft: StationSearchDraft) => void; onSearch: (search: StationSearchState) => void;
        onRestore: (state: { show: boolean; search: StationSearchState }) => void;
        onOpen: (station: RadioStation) => void; onPlay?: (station: RadioStation) => void;
        onSave: (station: RadioStation) => Promise<void>;
      };
      /** Phone: Back and page options share the station heading; there is no bar above it. */
      mobileBack?: Snippet; mobileOptions?: Snippet; discoveryTabs?: Snippet; /** Phone: the directory's one top row. */ phoneNav?: PhoneSearchNav;
      onExploreStationPlace?: (entry: ArtistPlacesEntry) => void;
    } = $props();
  const favoriteMembership = getContext<FavoriteMembership | undefined>(FAVORITE_MEMBERSHIP);
  let pendingHistoryFavorites = $state(new Map<string, boolean>());
  function isFavorite(track: Track) {
    return favoriteMembership?.(track) ?? favoriteTrackIds.includes(track.id);
  }
  setContext<FavoriteMembership>(FAVORITE_MEMBERSHIP, track =>
    pendingHistoryFavorites.get(radioIdentityKey(track)) ?? isFavorite(track));
  type RadioPlaylistOption = { enabled: boolean; collectionId: string | null };
  let playlistOption = $state<RadioPlaylistOption>({enabled: false, collectionId: null});
  let playlistTargets = $state<{id: string; name: string}[]>([]);
  let playlistTarget = $state("");
  let playlistSaving = $state(false);
  let playlistLoading = $state(true);
  let playlistError = $state("");
  let playlistRequest = 0;
  $effect(() => {
    const stationId = selectedStationId;
    if (directory || ownerDiscovery?.show) return;
    const request = ++playlistRequest;
    playlistLoading = true;
    playlistSaving = false;
    playlistError = "";
    playlistOption = {enabled: false, collectionId: null};
    playlistTarget = "";
    void Promise.resolve().then(() => Promise.all([
      call<RadioPlaylistOption>("get_radio_playlist_option", {stationId}),
      call<{id: string; name: string}[]>("list_radio_playlist_targets"),
    ])).then(([option, targets]) => {
      if (request !== playlistRequest) return;
      if (!option || typeof option.enabled !== "boolean" || !Array.isArray(targets)) throw new Error("Invalid playlist capture settings");
      playlistOption = option;
      playlistTarget = option.collectionId ?? "";
      playlistTargets = targets;
      if (option.enabled && !targets.some(target => target.id === option.collectionId)) playlistError = "The chosen playlist is unavailable. Choose another local playlist.";
    }).catch(() => {
      if (request === playlistRequest) playlistError = "Playlist capture settings are unavailable.";
    }).finally(() => {if (request === playlistRequest) playlistLoading = false;});
  });
  async function savePlaylistOption(enabled: boolean) {
    const stationId = selectedStationId;
    const request = playlistRequest;
    playlistSaving = true;
    playlistError = "";
    try {
      const option = await call<RadioPlaylistOption>("set_radio_playlist_option", {
        stationId, enabled, collectionId: playlistTarget,
      });
      const targets = await call<{id: string; name: string}[]>("list_radio_playlist_targets");
      if (request !== playlistRequest) return;
      if (!option || typeof option.enabled !== "boolean" || !Array.isArray(targets)) throw new Error("Invalid playlist capture settings");
      playlistOption = option;
      playlistTarget = option.collectionId ?? "";
      playlistTargets = targets;
    } catch (failure) {if (request === playlistRequest) playlistError = String(failure);}
    finally {if (request === playlistRequest) playlistSaving = false;}
  }
  async function playlistSelectedHistoryTracks(tracks: Track[]) {
    const canonical = await Promise.all(tracks.map(hydrateHistoryTrack));
    await onAddSelectedToPlaylist?.(canonical);
  }
  async function queueSelectedHistoryTracks(tracks: Track[]) {
    const canonical = await Promise.all(tracks.map(hydrateHistoryTrack));
    await onQueueTracks?.(canonical, "append");
  }
  let stations = $state<RadioStation[]>([]);
  let stationFilter = $state("");
  let pageElement = $state<HTMLElement>();
  let searchRestoreRevision = $state(0);
  let ownerResultsScroll: number | undefined;

  function openOwnerResult(station: RadioStation) {
    if (pageElement) ownerResultsScroll = getScrollTop(pageElement);
    ownerDiscovery?.onOpen(station);
  }
  function playOwnerResult(station: RadioStation) {
    if (pageElement && !selectedStation) ownerResultsScroll = getScrollTop(pageElement);
    const saved = stations.find(row => row.id === station.id);
    if (saved) onPlayStation(saved);
    else ownerDiscovery?.onPlay?.(station);
  }

  async function returnToOwnerResults() {
    ownerDiscovery?.onShow(true);
    await tick();
    if (pageElement?.isConnected && !selectedStation) setScrollTop(pageElement, ownerResultsScroll ?? 0);
  }
  export function captureDiscoveryNavigation(): RadioNavigationState {
    const ownerDirectory = ownerDiscovery ? { show: ownerDiscovery.show, search: ownerDiscovery.search } : undefined;
    return { scrollTop: pageElement ? getScrollTop(pageElement) : 0, stationFilter, ownerDirectory };
  }
  export function restoreDiscoveryNavigation(state: RadioNavigationState): void {
    stationFilter = state.stationFilter;
    if (state.ownerDirectory) ownerDiscovery?.onRestore(state.ownerDirectory);
    searchRestoreRevision++;
    void tick().then(() => { if (pageElement?.isConnected) setScrollTop(pageElement, state.scrollTop); });
  }
  let activeStationId = $state("main");
  $effect(()=>{
    if(savedStations === undefined)return;
    stations=savedStations;
    if(!savedStations.some(station=>station.id===activeStationId))activeStationId=savedStations[0]?.id??"";
  });
  let metadata = $state<RadioMetadata | null>(null);
  let lastHeardMetadata = $state<RadioTrackMetadata | null>(null);
  $effect(() => { if (currentStationMetadata) lastHeardMetadata = currentStationMetadata; });
  let latestSavedByStation = $state<Record<string, RadioTrackMetadata>>({});
  let historyByStation = $state<Record<string, RadioTrackMetadata[]>>({});
  let radioTracksByIdentity = $state<Record<string, Track>>({});
  const radioTrackLoads = new Map<string, Promise<Track>>();
  let historyAvailabilityByStation = $state<Record<string, boolean>>({});
  let stationDetailsById = $state<Record<string, RadioStationDetails>>({});
  let loadingStations = $state(true);
  let error = $state("");
  let mounted = false;
  let refreshTimer: ReturnType<typeof setTimeout> | undefined;
  let requestSerial = 0;

  let editStreamOpen = $state(false);
  let editStreamSaving = $state(false);
  let editedStationUrl = $state("");
  let stationEditRequest = 0;
  let alternateStreamResults = $state<RadioStationSearchResult[]>([]);
  let alternateStreamSearching = $state(false);
  let alternateStreamRequest = 0;
  let stationActionError = $state("");
  let stationActionStatus = $state("");
  let historyQuery = $state("");
  let historySort = $state<"newest" | "oldest">("newest");
  let historyTrackSort = $state<TrackSortField>("sourceOrder");
  let historyTrackSortDirection = $state<SortDirection>("asc");
  let historyMinDuration = $state("");
  let historyMaxDuration = $state("");
  const historyPageSize = 50;
  let historyPage = $state(0);
  let savedHistory = $state<Track[] | null>(null);
  let savedHistoryTotal = $state(0);
  let historyBusy = $state(false);
  let historyRevision = $state(0);
  let historyRequest = 0;
  let historyFilterSignature = "";
  let recognizing = $state(false);
  let identificationStatus = $state("");
  $effect(() => {
    const signature = JSON.stringify([selectedStationId, historyQuery, historySort, historyTrackSort, historyTrackSortDirection, historyMinDuration, historyMaxDuration]);
    if (signature !== historyFilterSignature) {
      historyFilterSignature = signature;
      historyPage = 0;
      savedHistory = null;
    }
    const page = historyPage;
    historyRevision;
    if (!directory && !ownerDiscovery?.show) void loadSavedHistory(selectedStationId, page);
  });
  $effect(() => {
    const stationId = selectedStationId;
    historyRevision;
    if (!directory && !ownerDiscovery?.show) void loadLatestSavedIdentification(stationId);
  });
  async function loadLatestSavedIdentification(stationId: string) {
    if (!stationId) return;
    try {
      const page = await call<{items: {track: Track; playedAt: string}[]}>("search_playback_history", {
        options: {provider: "radio", stationId, sort: "newest", sortField: "sourceOrder", direction: "desc", limit: 1, offset: 0},
      });
      if (stationId !== selectedStationId) return;
      const newestSaved = newestMetadata([latestSavedByStation[stationId], ...page.items.map(entry => {
        const provenance = entry.track.provenance && typeof entry.track.provenance === "object" ? entry.track.provenance as Record<string, unknown> : {};
        return { stationId, artist: entry.track.artist, title: entry.track.title, album: entry.track.album, artworkUrl: entry.track.artworkUrl,
          identifiers: provenance.recognitionIdentifiers as RadioTrackMetadata["identifiers"], sourceUrl: entry.track.sourceUrl, metadataConfidence: String(provenance.radioMetadataConfidence ?? "Saved listening history"), observedAt: entry.playedAt };
      })]);
      if (newestSaved) latestSavedByStation = { ...latestSavedByStation, [stationId]: newestSaved };
    } catch { /* Saved history is optional when offline. */ }
  }
  async function loadSavedHistory(stationId: string, pageIndex: number) {
    if (!stationId) return;
    const request = ++historyRequest;
    historyBusy = true;
    try {
      const page = await call<{items: {track: Track; playedAt: string}[]; total: number}>("search_playback_history", { options: {
        provider: "radio", stationId, query: historyQuery, sort: historySort,
        sortField: historyTrackSort, direction: historyTrackSort === "sourceOrder" ? (historySort === "oldest" ? "asc" : "desc") : historyTrackSortDirection,
        minDurationSeconds: durationRange(historyMinDuration, historyMaxDuration).minDurationSeconds ?? null, maxDurationSeconds: durationRange(historyMinDuration, historyMaxDuration).maxDurationSeconds ?? null,
        limit: historyPageSize, offset: pageIndex * historyPageSize,
      } });
      if (request !== historyRequest || stationId !== selectedStationId) return;
      savedHistoryTotal = page.total;
      savedHistory = page.total ? page.items.map(entry => ({ ...broadcast(entry.track),
        favorite: favoriteTrackIds.includes(entry.track.id),
        provenance: { ...(entry.track.provenance && typeof entry.track.provenance === "object" ? entry.track.provenance as Record<string, unknown> : {}), observedAt: entry.playedAt },
      })) : null;
      if (page.total > 0 && pageIndex > 0 && pageIndex * historyPageSize >= page.total) historyPage = Math.max(0, Math.ceil(page.total / historyPageSize) - 1);
    } catch {
      // Older/offline backends can still display the station's identified tracks.
      if (request === historyRequest) savedHistory = null;
    } finally { if (request === historyRequest) historyBusy = false; }
  }
  const selectedStationId = $derived(directory || ownerDiscovery?.show ? requestedStationId : activeStationId);
  const selectedSavedStation = $derived(stations.find(station => station.id === selectedStationId) ?? null);
  const selectedDirectoryStation = $derived(ownerDiscovery?.show
    ? ownerDiscovery.search.found?.find(station => station.id === selectedStationId) ?? null : null);
  const selectedStation = $derived(selectedSavedStation
    ? { ...selectedSavedStation, ...(stationDetailsById[selectedStationId] ?? {}), streamUrl: selectedSavedStation.streamUrl }
    : selectedDirectoryStation);
  const browsingDirectory = $derived(Boolean((directory || ownerDiscovery?.show) && !selectedStation));
  let savingDirectoryStation = $state("");
  let directorySaveError = $state("");
  async function saveDirectoryStation(station: RadioStation) {
    if (!ownerDiscovery || savingDirectoryStation || stations.some(saved => saved.id === station.id)) return;
    savingDirectoryStation = station.id;
    directorySaveError = "";
    try { await ownerDiscovery.onSave(station); }
    catch { directorySaveError = "Could not save this station. Try again."; }
    finally { savingDirectoryStation = ""; }
  }
  $effect(() => {
    selectedStationId;
    stationEditRequest++;
    alternateStreamRequest++;
    alternateStreamResults = [];
    alternateStreamSearching = false;
    editStreamOpen = false;
    editedStationUrl = "";
    stationActionStatus = "";
    stationActionError = "";
  });
  const currentHistory = $derived(historyByStation[selectedStationId] ?? []);
  function newestMetadata(items: (RadioTrackMetadata | null | undefined)[]) {
    return items.filter((item): item is RadioTrackMetadata => Boolean(item)).reduce<RadioTrackMetadata | null>((latest, item) => {
      const time = Date.parse(item.observedAt ?? ""), previous = Date.parse(latest?.observedAt ?? "");
      return !latest || (Number.isFinite(time) && (!Number.isFinite(previous) || time > previous)) ? item : latest;
    }, null);
  }
  const currentAudioMetadata = $derived(currentStationMetadata?.stationId === selectedStationId ? currentStationMetadata : null);
  const lastIdentifiedMetadata = $derived.by(() => {
    const evidence = [lastHeardMetadata?.stationId === selectedStationId ? lastHeardMetadata : null, ...currentHistory, latestSavedByStation[selectedStationId], stationDetailsById[selectedStationId]?.nowPlaying];
    const audioEvidence = evidence.filter(item => item && /songrec|fingerprint|shazam/i.test(item.metadataConfidence));
    return newestMetadata(audioEvidence) ?? newestMetadata(evidence);
  });
  // A past identification is shown only while recent, labelled with its age;
  // it is never presented as what is playing now.
  let identificationClock = $state(Date.now());
  onMount(() => { const timer = setInterval(() => identificationClock = Date.now(), 60_000); return () => clearInterval(timer); });
  const recentLastIdentified = $derived(lastIdentifiedMetadata && showLastIdentification(lastIdentifiedMetadata.observedAt, identificationClock, playingStationId === selectedStationId) ? lastIdentifiedMetadata : null);
  const displayedNowPlaying = $derived(currentAudioMetadata ?? (directory ? null : metadata?.nowPlaying ?? recentLastIdentified));
  const showingLastIdentified = $derived(!currentAudioMetadata && !metadata?.nowPlaying && Boolean(displayedNowPlaying));
  const lastIdentifiedAge = $derived(showingLastIdentified ? identifiedAgoLabel(displayedNowPlaying?.observedAt, identificationClock) : "");
  let stationMoreMenu = $state<{ x: number; y: number; rect?: DOMRect | null; station: RadioStation } | null>(null);
  function openStationUrlEdit(station: RadioStation) {
    if (selectedStationId !== station.id) chooseStation(station);
    editedStationUrl = station.streamUrl; editStreamOpen = true; alternateStreamResults = []; stationActionError = ""; stationActionStatus = "";
  }
  $effect(() => {
    const station = selectedStation;
    if (!editStationUrlId || station?.id !== editStationUrlId) return;
    untrack(() => { openStationUrlEdit(station); onStationUrlEditOpened?.(); });
  });
  function menuActions(station: RadioStation): StationActions {
    const shared = stationActions?.(station);
    const editing = editStreamOpen && selectedStationId === station.id;
    return {
      play: () => onPlayStation(station),
      ...shared,
      open: selectedStationId === station.id ? undefined : () => void chooseStation(station),
      identify: !directory && playingStationId === station.id && selectedStationId === station.id ? () => void identifyCurrentSong(station.id) : shared?.identify,
      identifying: recognizing || identifyingPlayingStation,
      editUrl: directory ? undefined : () => { if (editing) cancelStationUrlEdit(); else openStationUrlEdit(station); },
      editingUrl: editing,
      remove: shared ? shared.remove : directory || !removable(station) ? undefined : () => removeWithUndo({ key: `station:${station.id}`, message: `Removed station “${station.name}”.`, name: `station “${station.name}”`, approval: { tools: ["remove_radio_station"], target: station.id }, commit: () => removeStation(station) }),
    };
  }
  const visibleHistory = $derived.by(() => {
    const query = searchFold(historyQuery.trim());
    return currentHistory
      .filter((item) => !query || [item.title, item.artist, item.album, stationNames[item.stationId]].some((value) => value && searchFold(value).includes(query)))
      .map((item, index) => ({ item, index, time: Date.parse(item.observedAt ?? "") }))
      .sort((a, b) => {
        const aTime = Number.isFinite(a.time) ? a.time : (historySort === "newest" ? -Infinity : Infinity);
        const bTime = Number.isFinite(b.time) ? b.time : (historySort === "newest" ? -Infinity : Infinity);
        const delta = historySort === "oldest" ? aTime - bTime : bTime - aTime;
        return delta || a.index - b.index;
      })
      .map(({ item }) => item);
  });
  const selectedStationWebsite = $derived(selectedStation?.homepageUrl || (["main", "mellow", "rock", "global"].includes(selectedStation?.id ?? "") ? selectedStation?.sourceUrl : "") || "");
  const originalStationFavicon = $derived(directStationLogo(selectedStation?.faviconUrl || selectedStation?.favicon));
  const worldwideGuestStation = $derived(!directory?.favorites?.show && directory?.search.resultFromWorldwide === true &&
    directory.search.found?.some(station => station.id === selectedStationId));
  const artworkIdentity = $derived(selectedStation ? JSON.stringify([selectedStation.id, selectedStation.streamUrl, originalStationFavicon, selectedStation.homepageUrl]) : "");
  const logoLookup = $derived(directory?.resolveLogo ?? resolveStationLogo);
  let guestArtwork = $state.raw<{ identity: string; lookup: StationLogoLookup; url: string } | null>(null);
  let failedGuestLogo = $state("");
  let recoveredArtwork = $state<Record<string, string>>({});
  const artworkRequests = new Set<string>();
  const selectedStationFavicon = $derived(worldwideGuestStation ? "" : directory
    ? (guestArtwork?.identity === artworkIdentity && guestArtwork.lookup === logoLookup ? guestArtwork.url : null) ||
      (failedGuestLogo !== artworkIdentity ? originalStationFavicon : "")
    : recoveredArtwork[artworkIdentity] || originalStationFavicon);
  $effect(() => {
    const station = selectedStation, identity = artworkIdentity, lookup = logoLookup;
    if (!directory || !station || worldwideGuestStation || (originalStationFavicon && failedGuestLogo !== identity)) return;
    let current = true;
    void lookup(station.id).then(url => {
      if (current && artworkIdentity === identity && logoLookup === lookup && url) guestArtwork = { identity, lookup, url };
    });
    return () => { current = false; };
  });
  function stationFaviconFailed(identity: string) {
    if (identity !== artworkIdentity) return;
    if (directory) failedGuestLogo = identity;
    else void recoverStationArtwork();
  }
  async function recoverStationArtwork() {
    const station = selectedStation;
    const identity = artworkIdentity;
    if (!station || artworkRequests.has(identity) || recoveredArtwork[identity]) return;
    artworkRequests.add(identity);
    try {
      const image = await call<string | null>("resolve_radio_station_artwork", { stationId: station.id });
      if (artworkIdentity !== identity || !image?.startsWith("data:image/png;base64,")) return;
      recoveredArtwork = { ...recoveredArtwork, [identity]: image };
    } catch { /* Keep the clean placeholder when recovery is unavailable. */ }
  }
  $effect(() => {
    if (!directory && !ownerDiscovery?.show && selectedStation && !originalStationFavicon) void recoverStationArtwork();
  });
  let requestedDetailsStationId = "";
  $effect(() => {
    const stationId = selectedStation?.id;
    if (stationId && !directory && !ownerDiscovery?.show && stationId !== requestedDetailsStationId) {
      requestedDetailsStationId = stationId;
      void loadStationDetails(stationId);
    }
  });

  let appliedRequestedStationId = "";
  let appliedPlayingStationId = "";
  $effect(() => {
    if (requestedStationId && requestedStationId !== appliedRequestedStationId) {
      activeStationId = requestedStationId;
      identificationStatus = "";
      appliedRequestedStationId = requestedStationId;
      metadata = null;
      error = "";
      requestSerial++;
      if (refreshTimer) clearTimeout(refreshTimer);
    }
    if (playingStationId !== appliedPlayingStationId) {
      appliedPlayingStationId = playingStationId;
      requestSerial++;
      if (refreshTimer) clearTimeout(refreshTimer);
      if (playingStationId !== selectedStationId) metadata = null;
      else if (mounted && stations.some((station) => station.id === playingStationId)) void fetchMetadata(playingStationId);
    }
  });
  function removable(_station: RadioStation) { return true; }
  function stationTags(station: RadioStation, max = 4) {
    return (station.tags ?? "").split(/[;,]/).map((tag) => tag.trim()).filter(Boolean).slice(0, max);
  }
  async function loadStationDetails(stationId: string) {
    try {
      const result = await call<RadioStationDetails>("get_station_details", { stationId });
      if (selectedStationId !== stationId) return;
      stationDetailsById = { ...stationDetailsById, [stationId]: result };
      if (result.historyAvailable) {
        historyByStation = { ...historyByStation, [stationId]: (result.history ?? []) };
        historyAvailabilityByStation = { ...historyAvailabilityByStation, [stationId]: true };
      }
    } catch {
      // Station details are an enhancement; the saved station remains usable offline.
    }
  }

  function metadataKey(item: RadioTrackMetadata) { return `${item.artist}\u0000${item.title}\u0000${item.album ?? ""}`.toLocaleLowerCase(); }
  function radioIdentityKey(item: RadioTrackMetadata | Track) {
    const code = "provider" in item ? item.isrc : item.identifiers?.isrc;
    return JSON.stringify([item.artist.trim().toLowerCase(), item.title.trim().toLowerCase(), radioDetail(item.album, code)]);
  }
  function boundedRecognitionIdentifiers(raw: unknown) {
    if (typeof raw !== "object" || !raw) return undefined;
    const fields = raw as Record<string, unknown>;
    const preserve = (value: unknown, limit: number) =>
      typeof value === "string" && value.length <= limit ? value : undefined;
    const isrc = preserve(fields.isrc, 32);
    const shazamId = preserve(fields.shazamId, 128);
    const appleMusicUrl = preserve(fields.appleMusicUrl, 2048);
    return isrc || shazamId || appleMusicUrl ? { isrc, shazamId, appleMusicUrl } : undefined;
  }
  // All emitted fallback tracks pass through withOccurrence.
  function fallbackTrackForMetadata(item: RadioTrackMetadata): Track {
    const identity = radioIdentityKey(item);
    return {
      id: `radio_song:unresolved:${encodeURIComponent(identity)}`, provider: "radio_song", providerId: identity,
      sourceUrl: "", artist: item.artist.trim(), title: item.title.trim(), album: item.album ?? undefined,
      releaseDate: item.year ?? undefined, artworkUrl: item.artworkUrl ?? undefined, favorite: false,
      provenance: { sourceKind: "radioSong", identity: "unverified station metadata; canonical track lookup unavailable", radioStationId: item.stationId, radioMetadataConfidence: item.metadataConfidence, radioObservedAt: item.observedAt ?? null },
    };
  }
  function withOccurrence(track: Track, item: RadioTrackMetadata): Track {
    const provenance = track.provenance && typeof track.provenance === "object" ? track.provenance as Record<string, unknown> : {};
    return {
      ...broadcast(track),
      favorite: favoriteTrackIds.includes(track.id),
      album: item.album,
      isrc: normalizeRecordingIsrc(track.isrc) ?? normalizeRecordingIsrc(item.identifiers?.isrc) ?? undefined,
      provenance: { ...provenance, stationId: item.stationId, observedAt: item.observedAt ?? null, radioStationId: item.stationId, radioStationName: stationNames[item.stationId] ?? provenance.radioStationName ?? "Radio", radioObservedAt: item.observedAt ?? provenance.radioObservedAt ?? null, radioMetadataConfidence: item.metadataConfidence ?? provenance.radioMetadataConfidence, recognitionIdentifiers: boundedRecognitionIdentifiers(item.identifiers ?? provenance.recognitionIdentifiers) },
    };
  }
  async function hydrateRadioSong(item: RadioTrackMetadata): Promise<Track> {
    const identity = radioIdentityKey(item);
    const cached = radioTracksByIdentity[identity];
    if (cached) return withOccurrence(cached, item);
    let pending = radioTrackLoads.get(identity);
    if (!pending) {
      pending = call<Track>("get_radio_song_track", { stationId: item.stationId, metadata: item })
        .then((track) => {
          radioTracksByIdentity = { ...radioTracksByIdentity, [identity]: track };
          return track;
        })
        .catch(() => fallbackTrackForMetadata(item))
        .finally(() => radioTrackLoads.delete(identity));
      radioTrackLoads.set(identity, pending);
    }
    return withOccurrence(await pending, item);
  }
  function trackForMetadata(item: RadioTrackMetadata): Track {
    return withOccurrence(radioTracksByIdentity[radioIdentityKey(item)] ?? fallbackTrackForMetadata(item), item);
  }
  function metadataForTrack(track: Track) {
    const identity = radioIdentityKey(track);
    return visibleHistory.find(item => radioIdentityKey(item) === identity);
  }
  async function hydrateHistoryTrack(track: Track) {
    if (radioSongTrackIdentity(track.id)) return track;
    const item = metadataForTrack(track);
    return item ? hydrateRadioSong(item) : track;
  }
  async function playHistoryTrack(_track: Track, displayedTracks: Track[], index: number) {
    const tracks = await Promise.all(displayedTracks.map(hydrateHistoryTrack));
    if (tracks[index]) await onPlayTrack?.(tracks[index], tracks, index);
  }
  function downloadHistoryTrack(track: Track) { void hydrateHistoryTrack(track).then(canonical => onDownloadTrack?.(canonical)); }
  const favoriteLookupError = "Could not look up this radio song to update Liked Songs.";
  function favoriteHistoryTrack(track: Track, report?: RadioTrackMetadata) {
    const identity = radioIdentityKey(track);
    const pending = pendingHistoryFavorites.get(identity);
    if (pending !== undefined) {
      pendingHistoryFavorites = new Map(pendingHistoryFavorites).set(identity, !pending);
      return;
    }
    if (error === favoriteLookupError) error = "";
    if (radioSongTrackIdentity(track.id)) {
      void onFavoriteTrack?.(track);
      return;
    }
    const item = report ?? metadataForTrack(track);
    if (!item) return;
    pendingHistoryFavorites = new Map(pendingHistoryFavorites).set(identity, !isFavorite(track));
    void hydrateRadioSong(item).then(canonical => {
      if (!radioSongTrackIdentity(canonical.id)) {
        error = favoriteLookupError;
      } else if (pendingHistoryFavorites.get(identity) !== isFavorite(canonical)) {
        void onFavoriteTrack?.(canonical);
      }
    }).finally(() => {
      const remaining = new Map(pendingHistoryFavorites);
      remaining.delete(identity);
      pendingHistoryFavorites = remaining;
    });
  }
  function playlistHistoryTrack(track: Track) { void hydrateHistoryTrack(track).then(canonical => onAddTrackToPlaylist?.(canonical)); }
  function queueHistoryTrack(track: Track, mode: "next" | "append") { void hydrateHistoryTrack(track).then(canonical => onQueueTracks?.([canonical], mode)); }
  function artistHistoryTrack(track: Track) { void hydrateHistoryTrack(track).then(canonical => onArtist(canonical)); }
  function albumHistoryTrack(track: Track) { void hydrateHistoryTrack(track).then(canonical => onTrackAlbum?.(canonical)); }
  function contextHistoryTrack(track: Track, event: MouseEvent) { void hydrateHistoryTrack(track).then(canonical => onTrackContext?.(canonical, event)); }
  function infoHistoryTrack(track: Track) { void hydrateHistoryTrack(track).then(canonical => onInfoTrack?.(canonical)); }
  function openArtistForMetadata(item: RadioTrackMetadata) {
    if (directory) onArtist(trackForMetadata(item));
    else void hydrateRadioSong(item).then(track => onArtist(track));
  }
  $effect(() => {
    const items = visibleHistory.slice(historyPage * historyPageSize, (historyPage + 1) * historyPageSize);
    if (!directory && !ownerDiscovery?.show && displayedNowPlaying && onFavoriteTrack) items.push(displayedNowPlaying);
    for (const item of items) {
      const identity = radioIdentityKey(item);
      if (!radioTracksByIdentity[identity] && !radioTrackLoads.has(identity)) void hydrateRadioSong(item);
    }
  });
  const stationHistoryTracks = $derived.by(() => {
    const range = durationRange(historyMinDuration, historyMaxDuration);
    const tracks = filterTracks(visibleHistory.map(trackForMetadata), {
      availability: downloadAvailability,
      ...range,
    });
    return sortTracks(tracks, historyTrackSort, historyTrackSortDirection);
  });
  const historyTotal = $derived(savedHistory === null ? stationHistoryTracks.length : savedHistoryTotal);
  const displayedHistoryTracks = $derived((savedHistory ?? stationHistoryTracks.slice(historyPage * historyPageSize, (historyPage + 1) * historyPageSize)).map(track => ({ ...track, favorite: isFavorite(track) })));
  function historyTimestamp(track: Track) {
    const provenance = track.provenance && typeof track.provenance === "object" ? track.provenance as Record<string, unknown> : {};
    const observedAt = provenance.observedAt ?? provenance.radioObservedAt;
    if (typeof observedAt !== "string") return { label: "Listening time unavailable", full: "Listening time unavailable" };
    const date = new Date(observedAt);
    if (!Number.isFinite(date.getTime())) return { label: "Listening time unavailable", full: "Listening time unavailable" };
    const full = new Intl.DateTimeFormat(undefined, { year: "numeric", month: "short", day: "numeric", hour: "numeric", minute: "2-digit", second: "2-digit", timeZoneName: "long" }).format(date);
    const label = new Intl.DateTimeFormat(undefined, { year: "numeric", month: "short", day: "numeric", hour: "numeric", minute: "2-digit", timeZoneName: "short" }).format(date);
    return { label, full };
  }
  const sortAvailability = $derived(trackSortAvailability(savedHistory ?? stationHistoryTracks));
  // Station history uses the unified Sort & filter panel and writes this page's own variables.
  const historySpec: ListFilterSpec = $derived({
    ...trackListSpec({ id: "radio-history", sorts: trackSortChoices({ id: "sourceOrder", label: "History order" }, sortAvailability, (field, label) => trackSortOptionLabel(sortAvailability, field as never, label)), downloads: true, length: true, defaultSort: "sourceOrder" }),
    extras: [{ id: "order", label: "Order", section: "show", none: "newest", choices: [{ id: "newest", label: "Newest first" }, { id: "oldest", label: "Oldest first" }] }],
  });
  const historyView: ListFilterState = $derived({ ...defaultState(historySpec), sort: historyTrackSort, dir: historyTrackSortDirection, show: downloadAvailability === "all" ? [] : [downloadAvailability],
    ...lengthState(historyMinDuration, historyMaxDuration), extras: { order: historySort } });
  function setHistoryView(next: ListFilterState) {
    historyTrackSort = next.sort as TrackSortField; historyTrackSortDirection = next.dir; downloadAvailability = downloadAvailabilityOf(next);
    const bounds = lengthValues(next); historyMinDuration = bounds.min; historyMaxDuration = bounds.max;
    historySort = next.extras.order === "oldest" ? "oldest" : "newest";
  }
  $effect(() => { const spec = historySpec; untrack(() => restoreSavedOnce(spec, setHistoryView)); });
  function rememberPrevious(stationId: string, previous: RadioTrackMetadata | null, next: RadioTrackMetadata | null) {
    if (!previous || !next || metadataKey(previous) === metadataKey(next)) return;
    const history = historyByStation[stationId] ?? [];
    if (history.some((item) => metadataKey(item) === metadataKey(previous))) return;
    historyByStation = { ...historyByStation, [stationId]: [previous, ...history] };
  }
  async function fetchMetadata(stationId: string) {
    if (directory || ownerDiscovery?.show || playingStationId !== stationId || selectedStationId !== stationId) return;
    if (refreshTimer) clearTimeout(refreshTimer);
    const request = ++requestSerial;
    try {
      const result = await call<RadioMetadata>("poll_radio_station", { stationId, recognize: false });
      if (!mounted || request !== requestSerial || selectedStationId !== stationId || playingStationId !== stationId) return;
      if (result.nowPlaying) identificationStatus = "";
      if (!result.historyAvailable) rememberPrevious(stationId, metadata?.stationId === stationId ? metadata.nowPlaying : null, result.nowPlaying);
      else historyByStation = { ...historyByStation, [stationId]: result.history };
      historyAvailabilityByStation = { ...historyAvailabilityByStation, [stationId]: result.historyAvailable };
      metadata = result;
      historyRevision++;
      error = "";
      const station = stations.find((item) => item.id === stationId);
      if (station) onNowPlaying?.(station, result.nowPlaying);
    } catch (failure) {
      if (String(failure).includes("Playback changed during station metadata lookup")) return;
      if (mounted && request === requestSerial) {
        error = String(failure);
        metadata = null;
        const station=stations.find(item=>item.id===stationId);
        if(station && playingStationId===stationId)onNowPlaying?.(station,null);
      }
    } finally {
      if (mounted && request === requestSerial && selectedStationId === stationId && playingStationId === stationId) {
        const wait = metadata?.secondsRemaining == null ? 30_000 : Math.max(15_000, Math.min(60_000, metadata.secondsRemaining * 1000 + 2_000));
        refreshTimer = setTimeout(() => void fetchMetadata(stationId), wait);
      }
    }
  }
  function chooseStation(station: RadioStation) {
    if (directory) { directory.onOpen(station); return; }
    activeStationId = station.id;
    identificationStatus = "";
    metadata = null;
    error = "";
    if (refreshTimer) clearTimeout(refreshTimer);
    requestSerial++;
    if (playOnStationClick && station.id !== playingStationId) onPlayStation(station);
  }
  async function identifyCurrentSong(stationId: string) {
    if (playingStationId !== stationId || recognizing || identifyingPlayingStation) return;
    recognizing = true;
    identificationStatus = "";
    error = "";
    try {
      if (onIdentifyPlayingStation) {
        await onIdentifyPlayingStation();
        if (mounted && selectedStationId === stationId && playingStationId === stationId) await fetchMetadata(stationId);
        return;
      }
      const result = await call<RadioMetadata>("identify_radio_station", { stationId });
      if (!mounted || selectedStationId !== stationId || playingStationId !== stationId) return;
      identificationStatus = result.nowPlaying ? "" : "No song identified. Try again during music.";
      if (result.historyAvailable) historyByStation = { ...historyByStation, [stationId]: result.history };
      historyAvailabilityByStation = { ...historyAvailabilityByStation, [stationId]: result.historyAvailable };
      metadata = result;
      historyRevision++;
      const station = stations.find((item) => item.id === stationId);
      if (station) onNowPlaying?.(station, result.nowPlaying);
    } catch (failure) { if (mounted && selectedStationId === stationId && playingStationId === stationId && !/cancelled|canceled/i.test(String(failure))) error = String(failure); }
    finally { recognizing = false; }
  }
  function playFromCard(station: RadioStation) {
    chooseStation(station);
    if (directory) onPlayStation(station);
  }
  async function loadStations() {
    if (directory) { loadingStations = false; return; }
    loadingStations = true;
    try {
      const result = await call<RadioStation[]>("get_radio_stations");
      if (!mounted) return;
      stations = result;
      onStationsChanged?.(stations);
      if (!stations.some((station) => station.id === selectedStationId)) activeStationId = stations[0]?.id ?? "";
      if (mounted && selectedStationId && selectedStationId === playingStationId) void fetchMetadata(selectedStationId);
    } catch (failure) { error = String(failure); }
    finally { loadingStations = false; }
  }
  async function saveStationStreamUrl() {
    if (!selectedStation || !editedStationUrl.trim() || editStreamSaving) return;
    stationActionError = "";
    stationActionStatus = "";
    const request = ++stationEditRequest;
    const stationId = selectedStation.id;
    editStreamSaving = true;
    try {
      stations = await call<RadioStation[]>("edit_radio_station_url", { stationId, url: editedStationUrl.trim() });
      onStationsChanged?.(stations);
      if (request === stationEditRequest && selectedStationId === stationId) {
        editStreamOpen = false;
        stationActionStatus = "Stream URL saved. It will be used the next time you play this station.";
      }
    } catch (failure) {
      if (request === stationEditRequest && selectedStationId === stationId) stationActionError = String(failure);
    } finally { editStreamSaving = false; }
  }
  function sameStreamUrl(left: string, right: string) {
    return left.trim().replace(/\/$/, "").toLocaleLowerCase() === right.trim().replace(/\/$/, "").toLocaleLowerCase();
  }
  async function searchAlternateStreams() {
    if (!selectedStation || !editStreamOpen) return;
    const station = selectedStation;
    const request = ++alternateStreamRequest;
    alternateStreamSearching = true;
    alternateStreamResults = [];
    stationActionError = "";
    try {
      const results = await call<RadioStationSearchResult[]>("search_radio_stations", {
        query: station.name, country: station.country || null, tag: stationTags(station, 1)[0] || null, limit: 20,
      });
      if (request !== alternateStreamRequest || !editStreamOpen || selectedStationId !== station.id) return;
      alternateStreamResults = results.filter(candidate => !sameStreamUrl(candidate.streamUrl, station.streamUrl));
    } catch (failure) {
      if (request === alternateStreamRequest && selectedStationId === station.id) stationActionError = String(failure);
    } finally {
      if (request === alternateStreamRequest) alternateStreamSearching = false;
    }
  }
  function cancelStationUrlEdit() {
    stationEditRequest++;
    alternateStreamRequest++;
    alternateStreamResults = [];
    alternateStreamSearching = false;
    editStreamOpen = false;
    editedStationUrl = "";
    stationActionError = "";
  }
  async function removeStation(station: RadioStation) {
    stationActionError = "";
    stations = await call<RadioStation[]>("remove_radio_station", { stationId: station.id });
    onStationsChanged?.(stations);
    if (activeStationId === station.id) {
      activeStationId = stations[0]?.id ?? "";
      metadata = null;
      if (activeStationId && activeStationId === playingStationId) void fetchMetadata(activeStationId);
    }
  }
  // The station search draws the phone's one row itself, with its field and filter button in it.
  const searchRow = $derived(Boolean(phoneNav && !selectedStation
    && (directory ? !directory.favorites?.show && directory.canSearch !== false : ownerDiscovery?.show)));
  const stationPlace = $derived(onExploreStationPlace ? stationPlaceLink(selectedStation) : undefined);
  onMount(() => {
    mounted = true;
    void loadStations();
    return () => { mounted = false; requestSerial++; if (refreshTimer) clearTimeout(refreshTimer); };
  });
</script>

{#snippet discoverButton()}<button type="button" class="discover-stations" aria-label="Discover stations" title="Discover stations" onclick={() => ownerDiscovery?.onShow(true)}>{mobileBack ? "Discover" : "Discover stations"}</button>{/snippet}
<section bind:this={pageElement} class="radio-page" class:directory={browsingDirectory} aria-label="Radio">
  {#if searchRow}
    <h1 class="sr-only">{ownerDiscovery?.show ? "Discover stations" : "Radio"}</h1>
  {:else if phoneNav && !selectedStation}
    {#snippet radioTitle()}<h1 class="radio-row-title">{ownerDiscovery?.show ? "Discover stations" : "Radio"}</h1>{/snippet}
    <PhoneSearchHeader {...phoneNav} field={radioTitle} />
  {:else}
  <header class="page-heading" class:station-hero={Boolean(mobileBack && selectedStation)}>
    {#if mobileBack && selectedStation}<div class="hero-back">{@render mobileBack()}</div>{/if}
    <div class="station-identity">
    {#if !selectedStation}{@render mobileBack?.()}{/if}
    {#if selectedStation && !ownerDiscovery?.show}
      {@const identity = artworkIdentity}
      {#key `${selectedStation.id}:${selectedStationFavicon}`}
        <StationArtwork src={selectedStationFavicon} onImageError={() => stationFaviconFailed(identity)} alt="" fallbackLabel={`${selectedStation.name} station artwork`} imageClass="station-favicon" placeholderClass="station-art-placeholder" />
      {/key}
    {/if}
    <div class="station-copy">
      {#if !browsingDirectory}<p class="eyebrow">LIVE RADIO</p>{/if}
      <h1>{selectedStation?.name ?? (ownerDiscovery?.show ? "Discover stations" : "Radio")}</h1>
      {#if !browsingDirectory}
        <p>{selectedStation?.description || (selectedStation?.country ? `Live internet radio from ${selectedStation.country}.` : "Live internet radio stream.")}</p>
      {/if}
    </div>{#if mobileBack && ownerDiscovery && !ownerDiscovery.show && !selectedStation}{@render discoverButton()}{/if}{#if mobileOptions}<span class="station-page-options">{@render mobileOptions()}</span>{/if}</div>
    {#if selectedStationWebsite || stationPlace || (!mobileBack && ownerDiscovery && !ownerDiscovery.show)}
      <div class="heading-actions">
        {#if !mobileBack && ownerDiscovery && !ownerDiscovery.show}{@render discoverButton()}{/if}
        {#if selectedStationWebsite}<a href={selectedStationWebsite} target="_blank" rel="noreferrer">Station website ↗︎</a>{/if}
        {#if stationPlace}<button type="button" class="station-place-link" aria-label={`Explore artists here · ${stationPlace.name}`} onclick={() => onExploreStationPlace?.(stationPlace.entry)}>Explore artists here</button>{/if}
      </div>
    {/if}
  </header>
  {/if}
  {@render discoveryTabs?.()}
  {#if !directory && loadingStations && !stations.length}<p role="status">Loading stations…</p>{/if}
  {#snippet stationCards(shown: RadioStation[])}<nav class="stations" aria-label="Radio stations" style:--grid-card-min={`${gridCardPrefs.minWidth}px`}>
    {#each shown.filter(station => !isRemoved(`station:${station.id}`)) as station (station.id)}
      <EntityCard kind="radio" class="station-card" layout={isPhone() ? "list" : "grid"} title={station.name} subtitle={station.country || ""} icon="♫"
        meta={[station.codec, (station.bitrateKbps ?? station.bitrate) ? `${station.bitrateKbps ?? station.bitrate} kbps` : ""].filter(Boolean).join(" · ") || (playingStationId === station.id ? "Playing" : "Live stream")}
        active={(directory ? playingStationId : selectedStationId) === station.id} menuLabel={`More actions for ${station.name}`} onmenu={point => stationMoreMenu = { ...point, station }} onOpen={() => void chooseStation(station)} onPlay={isPhone() ? undefined : () => playFromCard(station)} playLabel={`Play ${station.name}`}>
        {#snippet art()}<StationLogo stationId={station.id} favicon={station.faviconUrl || station.favicon} name={station.name} lookup={logoLookup} />{/snippet}
      </EntityCard>
    {/each}
  </nav>{/snippet}
  {#snippet directoryRows(shown: RadioStationSearchResult[], selection: StationDirectorySelection, owner: boolean)}
    <ul class="station-result-rows" aria-label={owner ? "Directory stations" : "Radio stations"}>
      {#each shown as station (station.id)}
        {@const saved = owner && stations.some(row => row.id === station.id)}
        {@const active = selection.selectedId === station.id}
        {@const votes = selection.sort === "popular" ? stationVotes(station.votes) : undefined}
        {@const summary = [station.location?.region, station.country, station.codec,
          (station.bitrateKbps ?? station.bitrate) ? `${station.bitrateKbps ?? station.bitrate} kbps` : "", votes === undefined ? "" : `${votes.toLocaleString()} ${votes === 1 ? "vote" : "votes"}`].filter(Boolean).join(" · ")}
        <li class="station-card directory-result" class:active>
          <button type="button" class="station-result-info ec-title" aria-label={station.name} aria-current={active ? "true" : undefined}
            onclick={() => { selection.select(station.id); if (owner) openOwnerResult(station); else chooseStation(station); }}>
            <span class="station-result-logo"><StationLogo stationId={station.id} favicon={owner || selection.worldwide ? undefined : station.faviconUrl || station.favicon}
              name={station.name} recover={!owner && !selection.worldwide} lookup={logoLookup} /></span>
            <span class="station-result-copy"><strong dir="auto">{station.name}</strong><small>{summary || "Internet radio"}</small></span>
          </button>
          <div class="station-result-actions">
            {#if !owner || saved || ownerDiscovery?.onPlay}
              <button type="button" aria-label={`Play ${station.name}`} title="Play station" onclick={() => {
                selection.select(station.id);
                if (owner) playOwnerResult(station);
                else playFromCard(station);
              }}><span aria-hidden="true">▶</span></button>
            {/if}
            {#if owner && !saved}
              <button type="button" disabled={Boolean(savingDirectoryStation)} aria-label={`Save ${station.name}`} title="Save station"
                onclick={() => void saveDirectoryStation(station)}><span aria-hidden="true">{savingDirectoryStation === station.id ? "…" : "+"}</span></button>
            {:else if saved}<span class="saved-station-label">Saved</span><button type="button" aria-haspopup="dialog" aria-label={`More actions for ${station.name}`} title="More actions" onclick={event => { const rect = event.currentTarget.getBoundingClientRect(); stationMoreMenu = { x: rect.right, y: rect.bottom, rect, station: stations.find(row => row.id === station.id) ?? station }; }}><MenuIcon name="more" /></button>{:else if !owner}<button type="button" aria-haspopup="dialog" aria-label={`More actions for ${station.name}`} title="More actions" onclick={event => { const rect = event.currentTarget.getBoundingClientRect(); stationMoreMenu = { x: rect.right, y: rect.bottom, rect, station }; }}><MenuIcon name="more" /></button>{/if}
          </div>
        </li>
      {/each}
    </ul>
  {/snippet}
  {#snippet sharedStationStatus()}
    {#if directory?.shared?.status === "loading"}
      <p class="radio-empty" role="status">Loading shared stations…</p>
    {:else if directory?.shared?.status === "failed"}
      <PageError message="Could not load shared stations." onRetry={directory.shared.retry} />
    {/if}
  {/snippet}
  {#if stationMoreMenu}{@const menu = stationMoreMenu}<PlaylistMenu kind="radio station" name={menu.station.name} anchor={menu} anchorRect={menu.rect} stationActions={menuActions(menu.station)} onClose={() => stationMoreMenu = null} />{/if}
  {#if directory}
    {#if !selectedStation}
      {@const shared = stations.filter(s => s.id.startsWith("shared:"))}
      {@const sharedPending = directory.shared && directory.shared.status !== "ready"}
      {#snippet stationViews()}
        {#if directory?.favorites}
          <div class="radio-directory-options" role="group" aria-label="Radio station views">
            <button type="button" aria-pressed={!directory.favorites.show} onclick={() => directory?.favorites?.onShow(false)}>Browse stations</button>
            <button type="button" aria-pressed={directory.favorites.show} onclick={() => directory?.favorites?.onShow(true)}>Saved stations</button>
          </div>
        {/if}
      {/snippet}
      {#if !searchRow}{@render stationViews()}{/if}
      {#if directory.favorites?.show}
        {#if directory.favorites.stations.length}
          {@render stationCards(directory.favorites.stations)}
        {:else if !sharedPending}<p class="radio-empty" role="status">No saved stations yet. Open a station to save it.</p>{/if}
        {@render sharedStationStatus()}
      {:else}
        {#if directory.canSearch !== false}
          {#key directory.session}
            {#key searchRestoreRevision}
              <StationSearch initial={directory.search} onFound={directory.onSearch} onDraft={directory.onDraft}
                browseWorldwide={directory.browseAllowed === true} browseSession={directory.session}
                maxLookups={3} phoneNav={searchRow ? phoneNav : undefined} phoneBelow={stationViews} emptyHint={shared.length ? "" : undefined} map={{ onOpen: chooseStation, onPlay: playFromCard }}>
                {#snippet results(found, selection)}{@render directoryRows(found, selection, false)}{/snippet}
              </StationSearch>
            {/key}
          {/key}
        {/if}
        {#if shared.length}
          <section class="shared-radio-stations" aria-label="Shared stations">
            {#if directory.canSearch !== false}<h2>Shared stations</h2>{/if}
            {@render stationCards(shared)}
          </section>
        {:else if sharedPending}
          {@render sharedStationStatus()}
        {:else if directory.shared?.status === "ready" || directory.canSearch === false}
          <p class="radio-empty" role="status">No stations are shared.</p>
        {/if}
      {/if}
    {/if}
  {:else if ownerDiscovery?.show}
    {#if !selectedStation}
      {#key searchRestoreRevision}
      <StationSearch initial={ownerDiscovery.search} onFound={ownerDiscovery.onSearch} onDraft={ownerDiscovery.onDraft}
        browseWorldwide={ownerDiscovery.browseAllowed === true} phoneNav={searchRow ? phoneNav : undefined}
        map={{ onOpen: openOwnerResult, onPlay: ownerDiscovery.onPlay ? playOwnerResult : undefined }}>
        {#snippet results(found, selection)}{@render directoryRows(found, selection, true)}{/snippet}
      </StationSearch>
      {/key}
    {:else}
      {@const station = selectedStation}
      {@const details = [station.location?.region, station.country, station.language, ...stationTags(station), station.codec,
        (station.bitrateKbps ?? station.bitrate) ? `${station.bitrateKbps ?? station.bitrate} kbps` : ""].filter(Boolean).join(" · ")}
      {#if details}<p class="station-details">{details}</p>{/if}
      <div class="radio-directory-options">
        <button type="button" onclick={returnToOwnerResults}>Back to station results</button>
        {#if ownerDiscovery.onPlay || selectedSavedStation}
          <button type="button" class="primary" onclick={() => playOwnerResult(station)}>Play station</button>
        {/if}
        {#if !selectedSavedStation}
          <button type="button" disabled={Boolean(savingDirectoryStation)} onclick={() => void saveDirectoryStation(station)}>{savingDirectoryStation ? "Saving…" : "Save station"}</button>
        {/if}
      </div>
    {/if}
    {#if directorySaveError}<Notice kind="error" role="status">{directorySaveError}</Notice>{/if}
  {:else if stations.length && !requestedStationId}<ListHeader dock bind:value={stationFilter} ariaLabel="Filter stations" listName="stations" />{@render stationCards(stations.filter(station => matchesListFilter(stationFilter, station.name, station.country, station.description)))}{/if}
  {#if error}<PageError message={error} />{/if}
  {#if selectedStation && !ownerDiscovery?.show}
    <section class="radio-now-playing" aria-label={`Now playing on ${selectedStation.name}`} aria-live="polite">
      <p class="eyebrow">{directory && playingStationId !== selectedStation.id ? "STATION" : showingLastIdentified ? "LAST IDENTIFIED" : "NOW PLAYING"} · {selectedStation.name.toLocaleUpperCase()}{#if lastIdentifiedAge}<span class="identified-age"> · {lastIdentifiedAge}</span>{/if}</p>
      {#if selectedStation.country || selectedStation.tags?.length || selectedStation.codec || selectedStation.bitrateKbps || selectedStation.bitrate || selectedStation.language}
        <p class="station-details">{[selectedStation.country, selectedStation.language, stationTags(selectedStation).join(" · "), selectedStation.codec, (selectedStation.bitrateKbps ?? selectedStation.bitrate) ? `${selectedStation.bitrateKbps ?? selectedStation.bitrate} kbps` : ""].filter(Boolean).join(" · ")}</p>
      {/if}
      <CollectionActions class="station-actions" name={selectedStation.name} playTitle="Play station" onPlay={() => onPlayStation(selectedStation)} onPause={playingStationId === selectedStation.id ? onPausePlayback : undefined} moreLabel={`More actions for ${selectedStation.name}`} onMore={(button) => { const rect = button.getBoundingClientRect(); stationMoreMenu = stationMoreMenu ? null : { x: rect.left, y: rect.bottom + 4, station: selectedStation }; }} />
      {#if directory?.favorites}
        {@const station = selectedStation}
        {@const saved = directory.favorites.stations.some(favorite => favorite.id === station.id)}
        <button type="button" class="station-favorite" aria-pressed={saved} aria-label={saved ? `Remove ${station.name} from saved stations` : `Save ${station.name}`} onclick={() => directory?.favorites?.onToggle(station)}>
          <MenuIcon name={saved ? "check" : "plus"} />{saved ? "Saved station" : "Save station"}
        </button>
      {/if}
      {#if editStreamOpen}<form class="edit-station-url" onsubmit={(event) => { event.preventDefault(); void saveStationStreamUrl(); }}><label for="radio-stream-url">Stream URL</label><input id="radio-stream-url" aria-label="Edit stream URL" type="url" disabled={editStreamSaving} bind:value={editedStationUrl} maxlength="2048" required /><button type="button" disabled={alternateStreamSearching || editStreamSaving} onclick={() => void searchAlternateStreams()}>{alternateStreamSearching ? "Searching…" : "Find alternate streams"}</button>{#if alternateStreamResults.length}<ul aria-label="Alternate streams" class="search-results">{#each alternateStreamResults as candidate (candidate.id)}<li><div><strong>{candidate.name}</strong><small>{[candidate.country, candidate.codec, (candidate.bitrateKbps ?? candidate.bitrate) ? `${candidate.bitrateKbps ?? candidate.bitrate} kbps` : "Reported stream details"].filter(Boolean).join(" · ")}</small></div><button type="button" onclick={() => { editedStationUrl = candidate.streamUrl; }}>{"Use URL"}</button></li>{/each}</ul>{:else if !alternateStreamSearching}<small>Search directory matches by station name. Check the stream before saving; reported codec and bitrate may vary.</small>{/if}<button class="primary" disabled={editStreamSaving || !editedStationUrl.trim()}>{editStreamSaving ? "Saving…" : "Save stream URL"}</button><button type="button" class="remove-station" disabled={editStreamSaving} onclick={cancelStationUrlEdit}>Cancel URL edit</button><small>The new stream will be used the next time you play this station.</small></form>{/if}
      {#if stationActionStatus}<p role="status">{stationActionStatus}</p>{/if}
      {#if stationActionError}<PageError message={stationActionError} />{/if}
      {#if !directory || (currentAudioMetadata && playingStationId === selectedStation.id)}
      {#if !directory && playingStationId === selectedStation.id}<button class="identify-button" disabled={recognizing || identifyingPlayingStation} onclick={() => void identifyCurrentSong(selectedStation.id)}>{recognizing || identifyingPlayingStation ? "Identifying…" : "Identify current song"}</button>{/if}
      {#if displayedNowPlaying}
        {@const item = displayedNowPlaying}
        {@const song = trackForMetadata(item)}
        {@const liked = pendingHistoryFavorites.get(radioIdentityKey(item)) ?? isFavorite(song)}
        <div class="radio-track-card">
          {#key radioIdentityKey(item)}
            <StationArtwork src={item.artworkUrl} fallbackSrc={directory ? selectedStationFavicon : null} alt={`Album artwork for ${item.title}`} fallbackLabel={`No artwork available for ${item.title}`} imageClass="" placeholderClass="art-placeholder" />
          {/key}
          <div class="radio-track-copy">
            {#if !directory && onFavoriteTrack}
              <button class="icon-button radio-heart" aria-label={liked ? `Remove ${item.title} from Liked Songs` : `Add ${item.title} to Liked Songs`} aria-pressed={liked} onclick={() => favoriteHistoryTrack(song, item)}><HeartIcon filled={liked} /></button>
            {/if}
            <h2>{item.title}</h2><button class="artist-link" aria-label={`Search artist information for ${item.artist}`} onclick={() => openArtistForMetadata(item)}>{item.artist}</button>{#if item.album}<p>{item.album}{item.year ? ` · ${item.year}` : ""}</p>{/if}</div>
        </div>
      {:else}<p class="radio-empty">{playingStationId === selectedStation.id ? "Current track information is unavailable." : "Play this station to see its current track."}</p>{/if}
      {#if identificationStatus}<p class="radio-empty" role="status">{identificationStatus}</p>{/if}
      {/if}
    </section>
  {/if}
  {#if selectedStation && !directory && !ownerDiscovery?.show}
    <section class="history" aria-label={`Recently heard on ${selectedStation?.name ?? "Radio Paradise"}`}>
      <h2>Station history <small>your listening history</small></h2>
      {#if onOpenHistory}<button class="full-history" onclick={() => onOpenHistory?.(selectedStation.id)}>Full listening history →</button>{/if}
      <section class="radio-playlist-capture" aria-label="Save played songs to playlist">
        <label><input type="checkbox" checked={playlistOption.enabled} disabled={playlistLoading || playlistSaving} onchange={(event) => void savePlaylistOption(event.currentTarget.checked)} /> <span>Add identified songs to a playlist</span></label>
        <label class="capture-target"><span>Playlist</span><select aria-label="Radio capture playlist" bind:value={playlistTarget} disabled={playlistLoading || playlistSaving} onchange={() => {if (playlistOption.enabled) void savePlaylistOption(true);}}><option value="">New playlist: {selectedStation.name}</option>{#each playlistTargets as target (target.id)}<option value={target.id}>{target.name}</option>{/each}</select></label>
        <p class="capture-hint">Only newly identified songs you hear are added; repeats appear once.</p>
        {#if playlistError}<Notice kind="error" role="status">{playlistError}</Notice>{/if}
      </section>
      <div class="station-history-toolbar sticky-toolbar">
        <ListHeader dock={Boolean(requestedStationId)} bind:value={historyQuery} ariaLabel="Search station history" listName="station history" spec={historySpec} bind:filter={() => historyView, setHistoryView} resultCount={historyTotal} noun="track" />
      </div>
      <ListStatusLine spec={historySpec} filter={historyView} onReset={setHistoryView} shown={historyTotal} />
      {#if displayedHistoryTracks.length}<TrackList hideNeedsSource presentation="playlist" selectionContext={`${selectedStationId}:${historyPage}:${historyQuery}`} onAddSelectedToPlaylist={onAddSelectedToPlaylist ? playlistSelectedHistoryTracks : undefined} onQueueSelected={onQueueTracks ? queueSelectedHistoryTracks : undefined} position={(_track, index) => historyPage * historyPageSize + index + 1} tracks={displayedHistoryTracks} listLabel={`${selectedStation.name} listening history`} onPlay={onPlayTrack ? playHistoryTrack : undefined} onDownload={onDownloadTrack ? downloadHistoryTrack : undefined} onFavorite={onFavoriteTrack ? favoriteHistoryTrack : undefined} onNext={onQueueTracks ? track => queueHistoryTrack(track, "next") : undefined} onQueue={onQueueTracks ? track => queueHistoryTrack(track, "append") : undefined} onPlaylist={onAddTrackToPlaylist ? playlistHistoryTrack : undefined} onArtist={artistHistoryTrack} onAlbum={onTrackAlbum ? albumHistoryTrack : undefined} onInfo={onInfoTrack ? infoHistoryTrack : undefined} onContext={onTrackContext ? contextHistoryTrack : undefined} timestamp={historyTimestamp} meta={() => `Via ${selectedStation.name}`} {playingTrack} {bufferingTrack} {playingTrackId} {bufferingTrackId} {paused} />{:else if currentHistory.length}<p class="radio-empty">No recent tracks match this filter.</p>{:else}<p class="radio-empty">Songs identified while you listen will appear here.</p>{/if}
      {#if historyTotal > historyPageSize}
        <nav class="history-pagination" aria-label="Station history pages" aria-busy={historyBusy}>
          <button disabled={historyPage === 0 || historyBusy} onclick={() => historyPage--}>Previous</button>
          <span aria-live="polite">{historyPage * historyPageSize + 1}–{Math.min((historyPage + 1) * historyPageSize, historyTotal)} of {historyTotal} tracks</span>
          <button disabled={(historyPage + 1) * historyPageSize >= historyTotal || historyBusy} onclick={() => historyPage++}>Next</button>
        </nav>
      {/if}
    </section>
  {/if}
</section>

<style>
  /* The type button names the page on a phone. */
  .radio-row-title { position: absolute; width: 1px; height: 1px; overflow: hidden; clip-path: inset(50%); }
  /* The directory page has no top padding of its own; the top row needs it like on the other pages. */
  .radio-page.directory > :global(.phone-search-row) { margin-block-start: 8px; }
  .radio-heart { float: right; }
  .station-place-link { min-height: 44px; max-width: 100%; text-align: start; white-space: normal; }
  .radio-directory-options { display: flex; flex-wrap: wrap; gap: 8px; margin-bottom: 16px; }
  .radio-directory-options button, .station-favorite { min-width: 44px; min-height: 44px; }
  .station-result-rows { list-style: none; margin: 0; padding: 0; border-block-start: 1px solid var(--line); }
  .directory-result { display: flex; align-items: center; justify-content: space-between; gap: 4px; padding: 3px; border-block-end: 1px solid var(--line); border-inline-start: 2px solid transparent; }
  .directory-result.active { background: var(--raised); border-inline-start-color: var(--accent); }
  .station-result-info { display: flex; flex: 1; align-items: center; gap: 8px; min-width: 0; min-height: 44px; border: 0; padding: 4px; background: transparent; text-align: start; }
  .station-result-logo { display: grid; place-items: center; flex: 0 0 28px; height: 28px; border-radius: var(--preset-corner, var(--button-radius, 5px)); background: var(--raised); overflow: hidden; }
  .station-result-logo :global(img) { width: 100%; height: 100%; object-fit: contain; }
  .station-result-copy { display: grid; gap: 2px; overflow: hidden; }
  .station-result-copy strong, .station-result-copy small { overflow: hidden; white-space: nowrap; text-overflow: ellipsis; }
  .station-result-copy small, .saved-station-label { color: var(--muted); font-size: 11px; }
  .station-result-actions { display: flex; gap: 4px; align-items: center; }
  .station-result-actions button { min-width: 44px; min-height: 44px; padding: 0; }
  @media not (any-pointer: coarse) {
    @container radio-page (min-width: 720px) {
      .directory .radio-directory-options button { min-width: 32px; min-height: 32px; padding: 4px 9px; }
      .station-result-info { min-height: 34px; }
      .station-result-actions button { min-width: 29px; min-height: 29px; }
    }
  }
  .radio-directory-options button[aria-pressed="true"], .station-favorite[aria-pressed="true"] { border-color: var(--accent); color: var(--accent); }
  .station-favorite { display: inline-flex; gap: 8px; align-items: center; }
  .station-favorite :global(svg) { width: 16px; height: 16px; }
  .radio-page{box-sizing:border-box;flex:1 1 auto;min-height:0;min-width:0;width:100%;overflow-y:auto;overflow-x:hidden;overscroll-behavior:contain;overflow-wrap:anywhere;margin:0;--radio-inset:clamp(16px,2%,32px);padding:var(--radio-inset);color:var(--text);container:radio-page / inline-size}.page-heading{display:flex;align-items:flex-start;justify-content:space-between;gap:16px;margin-bottom:24px}.page-heading h1{margin:3px 0;font-size:clamp(24px,4vw,34px)}.page-heading p:not(.eyebrow){margin:5px 0;color:var(--muted)}.heading-actions{display:flex;align-items:center;gap:12px}.heading-actions>a{color:var(--accent);font-size:13px}.eyebrow{margin:0;color:var(--muted);font-size:10px;font-weight:650;letter-spacing:.12em}.stations{display:grid;grid-template-columns:repeat(auto-fill,minmax(min(var(--grid-card-min,190px),100%),1fr));gap:1rem}
  :global(.app-shell.phone) .stations{grid-template-columns:minmax(0,1fr);gap:0}.radio-now-playing,.history{margin-top:26px;padding:18px;border:1px solid var(--line);border-radius:var(--preset-corner, 12px);background:var(--surface)}.station-details{margin:7px 0;color:var(--muted);font-size:12px;line-height:1.5}.radio-now-playing :global(.station-actions){margin:10px 0}.radio-track-card{display:grid;grid-template-columns:128px minmax(0,1fr);gap:18px;align-items:center;margin-top:12px}.radio-track-card :global(img),:global(.art-placeholder){width:128px;aspect-ratio:1;object-fit:cover;border-radius:var(--preset-corner, 9px);background:var(--raised)}:global(.art-placeholder){display:grid;place-items:center;color:var(--muted);font-size:44px}.radio-track-copy{min-width:0}.radio-track-copy h2{margin:0 0 6px;font-size:22px}.radio-track-copy p{margin:8px 0;color:var(--muted);font-size:13px}.artist-link{border:0;padding:0;background:transparent;color:var(--accent);text-align:left;font-size:16px;text-decoration:underline}.radio-empty{color:var(--muted);font-size:12px;line-height:1.5}.history h2{margin:0 0 9px;font-size:15px}.history h2 small{color:var(--muted);font-weight:400}.error{padding:12px;border:1px solid #a44;border-radius:var(--preset-corner, 8px);color:#ff9c9c}@media(max-width:560px){.page-heading{display:block}.heading-actions{margin-top:10px;flex-wrap:wrap}.radio-track-card{grid-template-columns:88px minmax(0,1fr);gap:12px}.radio-track-card :global(img),:global(.art-placeholder){width:88px}.radio-track-copy h2{font-size:18px}.radio-now-playing,.history{padding:13px}}
  .directory > .page-heading { padding: 0; margin-block-end: 12px; }
  .directory .radio-directory-options { margin-block-end: 12px; }
  .shared-radio-stations { margin-block-start: 16px; }
  .shared-radio-stations h2 { margin: 0 0 8px; font-size: 15px; }
  .radio-page:not(.directory) { padding-block-start: 0; }
  .radio-page:not(.directory) > .page-heading:not(.station-hero) { padding-block-start: var(--radio-inset); }
  .history { --list-bar-bg: var(--surface); }
  @container (max-width: 640px){.page-heading{flex-wrap:wrap}.heading-actions{flex-wrap:wrap}.station-identity{flex:1 1 260px}.station-actions{flex-wrap:wrap}.radio-track-card{grid-template-columns:88px minmax(0,1fr);gap:12px}.radio-track-card :global(img),:global(.art-placeholder){width:88px}.radio-track-copy h2{overflow-wrap:anywhere;font-size:18px}.radio-now-playing,.history{padding:13px}}
  .station-identity{display:flex;align-items:center;gap:12px;min-width:0}:global(.station-favicon),:global(.station-art-placeholder){width:38px;height:38px;object-fit:contain;border-radius:var(--preset-corner, 7px)}:global(.station-art-placeholder){display:grid;place-items:center;flex:none;background:var(--raised);color:var(--muted);font-size:20px}.station-identity>div{min-width:0}.identify-button{border:1px solid var(--line);border-radius:var(--preset-corner, 7px);padding:7px 11px;background:var(--raised);color:var(--text)}
  .history-pagination{display:flex;align-items:center;justify-content:center;gap:12px;margin-top:12px;font-size:12px;color:var(--muted)}
  .full-history{align-self:center;margin-left:auto;border:0;padding:7px 0;background:transparent;color:var(--accent);font:inherit;font-size:12px;cursor:pointer}

.radio-playlist-capture {display:grid; gap:.4rem; margin-block:.6rem; min-width:0; max-width:100%; padding:0; border:0; border-top:1px solid var(--line); padding-top:.6rem;}
.radio-page .radio-playlist-capture label {display:flex; flex-direction:row; justify-content:flex-start; gap:.5rem; align-items:center; min-width:0; text-align:left; font-size:12px;}
.radio-page .radio-playlist-capture label > span {min-width:0; overflow-wrap:anywhere;}
.radio-page .radio-playlist-capture input[type="checkbox"] {flex:0 0 16px; width:16px; height:16px; min-height:16px; margin:0; padding:0; accent-color:var(--accent);}
.radio-page .radio-playlist-capture .capture-target > span {flex:none; color:var(--muted);}
.radio-page .radio-playlist-capture select {flex:1 1 0; min-width:0; width:100%; max-width:100%; font:inherit; padding:6px 8px; text-overflow:ellipsis;}
.radio-playlist-capture .capture-hint {margin:0; font-size:11px; opacity:.8; overflow-wrap:anywhere;}
.history, .radio-now-playing {min-width:0; max-width:100%; box-sizing:border-box;}
.station-history-toolbar {min-width:0; max-width:100%;}
</style>
