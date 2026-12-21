<script lang="ts">
  import EmptyState from "./EmptyState.svelte";
  import PageError from "./PageError.svelte";
  import Notice from "./Notice.svelte";
  import Tabs from "./Tabs.svelte";
  import ArtworkImage from "./ArtworkImage.svelte";
  import { directStationLogo, radioCover, resolveStationLogo } from "./lib/radio-station-art";
  import { randomUuid } from "./lib/uuid";
  import { librarySignature, readLibraryFirstPage, writeLibraryFirstPage } from "./lib/library-first-page-cache";
  import ListRow from "./ListRow.svelte";
  import StationLogo from "./StationLogo.svelte";
  import { radioSecondary } from "./lib/phone-list";
  let { startupWarning = "", startupBackupReads }: {
    startupWarning?: string;
    startupBackupReads?: BackupStartupReads;
  } = $props();
  let kioskOpen = $state(typeof location !== "undefined" && isKioskHash(location.hash));
  $effect(() => {
    const sync = () => (kioskOpen = isKioskHash(location.hash));
    // Settings opens the party screen with an event: changing the URL would push a history entry that Back mistakes for a page step.
    const open = () => void openPartyScreen();
    window.addEventListener("hashchange", sync);
    window.addEventListener("burrata:open-kiosk", open);
    return () => { window.removeEventListener("hashchange", sync); window.removeEventListener("burrata:open-kiosk", open); };
  });
  import { beginBackupStartupReads, type BackupStartupReads } from "./lib/backup-startup-reads";
  import { autoPage } from "./lib/auto-page";
  import { searchFold } from "./lib/search-fold";
  import { modalDialog } from "./lib/modal-dialog";
  import { browserCompanionStatus } from "./lib/browser-companion-status";
  import HeartIcon from "./HeartIcon.svelte";
  import ListHeader from "./ListHeader.svelte";
  import LibrarySourcePicker from "./LibrarySourcePicker.svelte";
  import { dismissDetails } from "./lib/dismiss";
  import { createArtistSuggestionSearch, type ArtistSuggestionSource, type FederatedArtistSuggestion } from "./lib/federated-artist-suggestions";
  import { identityProviders, type ArtistCorroboration, type ArtistCorroborationSeed } from "./lib/artist-corroboration";
  import { ProviderReadCancellation } from "./lib/provider-read-cancellation";

  import { hasExplicitSourceLock } from "./lib/source-lock";
  const loadLibraryBrowser = () => import("./LibraryBrowser.svelte").then(module => module.default);
  const loadSubsonicLibrary = () => import("./SubsonicLibrary.svelte").then(module => module.default);
  import { initialLibraryBrowserState, LIBRARY_ORIGIN_OPTIONS, normalizeLibraryTrackProviderFilter, releaseLibraryEntity, saveCompleteLibraryAlbum, completeLibraryAlbumTrackCount, matchesLibraryCopySource, type LibraryAlbumTarget, type LibraryBrowserState, type LibraryEntity } from "./lib/library";
  import { IncompleteAlbumTracklistError } from "./lib/catalog-tracklist";
  import { filePresence } from "./lib/library-availability";
  import { serverLibraryEntityId } from "./lib/subsonic";
  let libraryBrowser = $state<LibraryBrowserState>(initialLibraryBrowserState());
  const mediaServerScope = $derived(libraryBrowser.tab === "subsonic" ?
    libraryBrowser.subsonicScope?.provider ?? "subsonic" : null);
  function navigateLibraryBrowser(next: LibraryBrowserState) { rememberRoute(); libraryBrowser = next; }
  function switchLibraryTab(tab: LibraryBrowserState["tab"]) {
    const entitySource = librarySource === "saved" ? "__saved__"
      : librarySource === "all" || librarySource === "local" ? "" : librarySource;
    navigateLibraryBrowser({ ...initialLibraryBrowserState(), tab, entitySource });
  }
  function updateLibraryBrowser(next: LibraryBrowserState) {
    if (!next.entity &&
        next.entitySource !== libraryBrowser.entitySource) {
      const source = next.entitySource;
      if (source === "__saved__") librarySource = "saved";
      else if (source === "jellyfin" || source === "subsonic" || source === "" || source === "none" || source.includes(",")) librarySource = source || "all";
    }
    libraryBrowser = next;
  }
  async function openSubsonicTrackScope(track: Track, kind: "artist" | "album") {
    const label = (kind === "album" ? track.album : track.artist)?.trim();
    if (!label) return;
    const source = track.provider === "jellyfin" ? "jellyfin" : "subsonic";
    const labelSource = source === "jellyfin" ? "Jellyfin" : "Subsonic";
    const visible = mediaServerStatus(source)?.visible === true;
    const entityId = serverLibraryEntityId(track, kind);
    cancelAlbumLookup();
    if (entityId) {
      const owner = navigationRequest;
      const request = ++artistLinkRequest;
      const entity = await call<LibraryEntity | null>("get_library_entity", { id: entityId, includeDerived: true }).catch(() => null);
      if (owner !== navigationRequest || request !== artistLinkRequest) return;
      if (entity?.id === entityId) {
        navigateLibraryBrowser({ ...initialLibraryBrowserState(), tab: kind === "artist" ? "artists" : "albums", entity });
        if (view !== "library") await navigate("library", false);
        return;
      }
    }
    if (!visible) {
      if (kind === "artist") await browseArtistProvider(label, "musicbrainz");
      else setNotice(`Enable ${labelSource} in Connections to browse the complete album.`);
      return;
    }
    const provenance = track.provenance as { serverAlbumId?: string; subsonicAlbumId?: string } | undefined;
    if (kind === "album" && !(provenance?.serverAlbumId ?? provenance?.subsonicAlbumId)) {
      setNotice(`The ${labelSource} server did not provide an album ID for this track.`);
      return;
    }
    rememberRoute();
    libraryBrowser = {
      ...initialLibraryBrowserState(),
      tab: "subsonic",
      subsonicScope: { kind, trackId: track.id, label, provider: source },
    };
    if (view !== "library") void navigate("library", false);
  }
  function showsLocalTrackTable(currentView: View) {
    return currentView === "favorites" || currentView === "collections"
      || (currentView === "library" && libraryBrowser.tab === "tracks" && !libraryBrowser.entity);
  }
  async function saveTracksToLibrary(items: Track[]) { await call("save_library_tracks", { tracks: items }); window.dispatchEvent(new Event("library-changed")); requestLocalPrefixRefresh(undefined, true); }
  async function saveReleaseToLibrary(items: Track[], release: ArtistReleaseRef) {
    await saveCompleteLibraryAlbum(call, releaseLibraryEntity(release, items[0]?.albumArtist ?? items[0]?.artist ?? ""), items, completeLibraryAlbumTrackCount(items, release.trackCount));
    requestLocalPrefixRefresh(undefined, true);
  }
  async function browseLibraryEntity(entry: LibraryEntity, familyProvider?: string | null) {
    const sourceRoute = navigationRequest;
    const libraryEntityId = entry.id;
    if (entry.provider === "local") {
      const canonical = entry.id.match(/^(?:album|artist):ref:(spotify|musicbrainz|discogs|monochrome):(.+)$/);
      if (canonical) entry = { ...entry, provider: canonical[1], providerId: canonical[2] };
    }
    const albumProvider = entry.provider ?? (entry.kind === "album" ? familyProvider : null);
    if (albumProvider === "spotify" && entry.kind === "album") {
      if (entry.provider === "spotify" && entry.providerId && /^[A-Za-z0-9]{22}$/.test(entry.providerId)) {
        await openSpotifyAlbum(entry.providerId, entry.name);
      } else {
        let freshSources: typeof availableSources = [];
        try { freshSources = await call<typeof availableSources>("list_search_sources"); } catch { /* Use the catalog fallback if the live connection check is unavailable. */ }
        if (sourceRoute !== navigationRequest || view !== "library" || libraryBrowser.entity?.id !== libraryEntityId) return;
        availableSources = freshSources;
        const spotifyAlbumsAvailable = freshSources.some(source => source.id === "spotify" && source.enabled === true && source.kinds?.includes("album"));
        if (spotifyAlbumsAvailable) await resolveSpotifyAlbum(entry.name, entry.artist, sourceRoute);
        else await openAlbumSearchByTitle(entry.name, entry.artist, "musicbrainz", sourceRoute);
      }
    } else if (entry.provider === "spotify" && entry.providerId) {
      await openSpotifyTrackArtist({ provider: "spotify", id: entry.providerId, name: entry.name });
    } else if (entry.kind === "artist" && entry.providerId && canBrowseArtistCredit(entry.provider)) {
      await discoverArtistRef({ provider: entry.provider as ArtistRef["provider"], id: entry.providerId });
    } else if (entry.kind === "album" && entry.providerId && ["musicbrainz", "discogs", "monochrome"].includes(entry.provider ?? "")) {
      const owner = navigationRequest;
      const page = await call<{ tracks: Track[] }>("list_library_entity_tracks", { id: entry.id, limit: 1, offset: 0 });
      if (owner !== navigationRequest || libraryBrowser.entity?.id !== entry.id) return;
      const target = page.tracks[0] ? trackAlbumTarget(page.tracks[0]) : null;
      if (target?.kind === "catalog") await openSearchAlbum({ ...target.release, trackCount: entry.totalTracks }, target.artist);
      else {
        const sourceUrl = entry.sourceUrl || (entry.provider === "musicbrainz" ? `https://musicbrainz.org/release/${entry.providerId}` : entry.provider === "discogs" ? `https://www.discogs.com/release/${entry.providerId}` : `https://tracks.monochrome.st/releases/${entry.providerId}`);
        await call("open_external_url", { url: sourceUrl });
      }
    } else if (entry.kind === "album" && entry.provider === "local") {
      const ownerRoute = routeRestorationEpoch;
      const page = await call<{ tracks: Track[] }>("list_library_entity_tracks", {
        id: entry.id, familyListingId: libraryBrowser.familyListingId, limit: 1, offset: 0,
      });
      if (ownerRoute !== routeRestorationEpoch || sourceRoute !== navigationRequest
          || view !== "library" || libraryBrowser.entity?.id !== libraryEntityId) return;
      if (page.tracks[0]) await openTrackAlbum(page.tracks[0], { preferLocal: false, allowExternal: false });
    } else await browseArtistProvider(entry.kind === "artist" ? entry.name : entry.artist, "musicbrainz");
  }
  import LibraryCleanup from "./LibraryCleanup.svelte";
  import EnrichmentReview from "./EnrichmentReview.svelte";
  import type { BackupInspection, BackupMediaEstimate, BackupMediaRootPreview, BackupProgress, BackupSchedule, SettingsImportPreview, SettingsImportSelection } from "./BackupRestore.svelte";
  import type { ImportChoice } from "./ImportHub.svelte";
  import type { DirectoryBrowserLocation, DirectoryBrowserSnapshot } from "./DirectoryBrowser.svelte";
  import type { SearchKind, SearchPlaybackChapters, SearchRow, SearchTrackActions } from "./SearchPanel.svelte";
  import { classicalWorkPlacement, composerIdentity } from "./lib/classical-works";
  import type { ComposerArtistTarget } from "./lib/classical-library";
  import LazyView from "./LazyView.svelte";
  import GuestStartParty from "./GuestStartParty.svelte";
  import {
    applyBackupFrontendPreferences,
    type BackupFrontendPreferenceAck,
    type PendingBackupFrontendPreferences,
    SIDEBAR_COLLAPSED_KEY,
  } from "./lib/backup-frontend-preferences";
  import { respondToBackupCheckpoint, type BackupCheckpointRequest } from "./lib/backup-checkpoint";
  import { startRestoreAndWaitForCompletion } from "./lib/restore-job";
  import { androidBackupSaveAvailable, saveAndroidBackupFile } from "./lib/android-backup";
  let showLibraryCleanup = $state(false);
  let showEnrichmentReview = $state(false);

  import {dispatchQueueUi,queueUiMoves,type QueueUiAction,type QueueUiResult} from './lib/queue-ui-automation';

  import { classifyPlaybackFailure, FIXED_RESOLVER_FAILURES, truncateAtSentence } from "./lib/playback-failure";
  import { allTrackSortFieldsAvailable, trackSortAvailability, trackSortOptionLabel, type TrackSortAvailability } from "./lib/track-sort-availability";
  import { onMount, onDestroy, tick, setContext, untrack } from "svelte";
  import { PAGE_OPTIONS_EVENT } from "./lib/page-options";
  import { NAME_FALLBACK_PROVIDERS, resolveNameOnlyArtist } from "./lib/artist-name-fallback";
  import { FAVORITE_MEMBERSHIP, type FavoriteMembership } from "./lib/favorite-membership";
  import { createQueuedPlaybackOutbox, type QueuedPlayRequest } from "./lib/queued-playback";
  import { startupMark, takeStartupTimingReport, timeStartupStep } from "./lib/startup-timing";
  import { createAutomationPlaybackPublisher, queueProjectionRevision, type PlaybackStateAck } from "./lib/automation-playback-publisher";

  import { measurePlaybackLayout } from "./lib/playback-layout";
  import PlaylistArtwork from "./PlaylistArtwork.svelte";
  import CollectionActions from "./CollectionActions.svelte";
  import { collectionPlay } from "./lib/collection-play.svelte";
  import PlaylistSections from "./PlaylistSections.svelte";
  import { groupPlaylistsBySource, organizePlaylists, partitionPlaylistSourceGroups, type PlaylistOrganization } from "./lib/playlist-groups";
  import WorkspaceTabs from "./WorkspaceTabs.svelte";
  import { safeArtworkUrl, safeArtworkUrls } from "./lib/artwork-url";
  import { inspectArtworkImages } from "./lib/artwork-diagnostics";
  import { ArtworkDisplayCache } from "./lib/artwork-display";
  import { metadataCount } from "./lib/provider-counts";
  import { savedLocalPlaylistContext } from "./lib/download-playlist-context";
  import type { LyricsTranslationResult, LyricsSourceLine } from "./lib/lyrics-translation";
  import { translateLyricsInChunks, type TranslationProgress } from "./lib/lyrics-translation-progress";
  import { visibleLyricsTrack as makeVisibleLyricsTrack, lyricsTrackWithPlaybackDuration } from "./lib/lyrics-request";
  import { autoplayTrackWithLibraryMetadata, createAutoplayMetadataLookup } from "./lib/autoplay-track-metadata";
  import { showSpotifyLinkNote, soleExactArtistMatch } from "./lib/artist-fallback";
  import { ALBUM_LOOKUP_PENDING, albumLookupTimeout, albumHint, albumLookupArtist, directCatalogAlbumTarget, freshSpotifyAlbumContext, normalizeArtistLookup, trackAlbumTarget, youtubeMusicArtist, exactYouTubeMusicTrack, type TrackAlbumTarget } from "./lib/album-navigation";
  import ArtistSourceOrder from "./ArtistSourceOrder.svelte";
  import { applyArtistSources, DEFAULT_BIOGRAPHY_ORDER, DEFAULT_IMAGE_ORDER, readArtistSourceChoice } from "./lib/artist-sources";
  import { canonicalArtist, dropDuplicateArtistRoute, sameArtistPage } from "./lib/canonical-artist";
  import { canBrowseArtistCredit as canBrowseArtistCreditForSources, performerNameTrack, completeSpotifyTrackCredits, composerArtistNameMatches, exactSpotifyArtistCandidates, isSpotifyTrackId, resolveSpotifyTrackCredits, savedAlbumArtistRef, singleCatalogCreditedArtist, type SpotifyTrackArtistRef } from "./lib/artist-navigation";
  import { playbackOperationTrace, type PlaybackOperationTrace, type PlayFromView } from "./lib/native-playback";
import { isCurrentLiveBpmEstimate, isCurrentLiveKeyEstimate } from "./lib/live-bpm";
import { readLiveMeasurementCache, saveLiveMeasurements, type LiveMeasurementCacheRecord, type LiveMeasurementCacheApi, type LiveMeasurementResource } from "./lib/live-measurement-cache";
import { PLAYING_TRACK_DETECTION_INTERVAL_MS, activeDetectedTrack, playingTrackDetectionOwnerKey, samePlayingTrackDetectionOwner, type PlayingTrackDetectionOwner, type PlayingTrackDetectionView } from "./lib/playing-track-detection";

  import type { WaveformSnapshot } from "./lib/waveform-data";
  import * as waveformData from "./lib/waveform-data";

  import { claimAutomaticStreamMediaAnalysis, fullStreamAnalysisOutcome, isCompleteStreamMediaWaveform, streamAudioVariantSha256, streamMediaResourceKey, streamMediaTrackContext, streamSourceIdentitySha256, verifiedStreamWaveform, type StreamMediaResource, type StreamAudioVariant } from "./lib/stream-media-analysis";
  import { isStreamMediaAnalysisPaused } from "./lib/stream-analysis-policy";
import { ObservedWaveformCache, prepareObservedWaveformBinding, type PreparedObservedWaveformBinding } from "./lib/observed-waveform-cache";
  import { QueueRadioController, queueRadioSeedKey } from "./lib/queue-radio";
  import { globalQueueIndex, localQueueIndex, queuePageOffsetForSnapshot } from "./lib/queue-page";
  import { isStationPlaybackTrack, webRadioTrack, radioSongTrackFromSnapshot } from "./lib/radio-song-identity";
  import { previousRadioDetections } from "./lib/radio-queue";
  import { sameTrackIdentity } from "./lib/track-identity";
  import { PendingSortAvailabilityRefresh, sortAvailabilityIsPending } from "./lib/pending-sort-availability";
  import { applyLocalTrackPage, requestLocalTrackPage, PHONE_TRACK_PAGE_SIZE, type LocalTrackPage } from "./lib/local-track-page";
  import { trackFileGroupsByTrackId } from "./lib/track-file-groups";
  import { historyOccurrenceDateRange } from "./lib/history-occurrence-range";
  import { SOURCE_OPENER, sourcePositionUrl, type SourceOpener } from "./lib/source-opening";
  import SourceLink from "./SourceLink.svelte";
  import SourcePresets from "./SourcePresets.svelte";
  import {playlistTitle} from "./lib/playlist-title";
  import { runPeriodicPlaylistSyncFallback } from "./lib/playlist-sync-fallback";
  import type { RadioStation, RadioTrackMetadata } from "./RadioView.svelte";
  import PlaybackQuality from "./PlaybackQuality.svelte";
  import PlayerOverflowMenu, { type OverflowItem } from "./PlayerOverflowMenu.svelte";
  import NpDisplayMenu from "./NpDisplayMenu.svelte";
  import NpTimingMenu from "./NpTimingMenu.svelte";
  import { activePresetKey, allPresets, deletePreset as deleteNpPreset, findPreset, loadPartyDisplay, matchingPresetId, savePartyDisplay, parseUserPresets, renamePreset as renameNpPreset, savePreset as saveNpPreset, serializeUserPresets, type NpDisplayConfig } from "./lib/np-display";
  import OutputSelector from "./OutputSelector.svelte";
  import WebOfferBanner from "./WebOfferBanner.svelte";
  import { webDevice } from "./lib/web-device.svelte";
  import GuestLibrary from "./GuestLibrary.svelte";
  import GuestSettings from "./GuestSettings.svelte";
  // A guest keeps its theme in this browser; the host never stores it.
  $effect(() => { if (!webDevice.active?.guest) return; try { const saved = localStorage.getItem("burrata.guest.theme"); if (saved === "dark" || saved === "light" || saved === "system") settings.theme = saved; } catch { /* storage unavailable */ } });
  import { cleanErrorText, isSilentRefusal } from "./lib/not-shared";
  // Browser-kept playlists appear beside shared ones in every picker.
  $effect(() => {
    if (!webDevice.active?.guest || !webDevice.allowed.browserPlaylists) return;
    const load = () => void call<Collection[]>("list_collections").then(rows => { collections = rows; }).catch(() => {});
    load();
    window.addEventListener("burrata:guest-playlists-changed", load);
    return () => window.removeEventListener("burrata:guest-playlists-changed", load);
  });
  // A background read the host refused is not a failure the guest can act on.
  $effect(() => { if (error && isSilentRefusal(error)) error = ""; });
  const guestLibraryAccess = $derived(webDevice.active?.guest === true && webDevice.me?.kind === "guest"
    ? webDevice.me.permissions?.libraryAccess : undefined);
  const guestLibraryPending = $derived(webDevice.active?.guest === true && !webDevice.me);
  import { miniProgress, playbarTier, playbarInline, phoneNowPlayingInline } from "./lib/playbar-layout";
  import LoudnessSettings from "./LoudnessSettings.svelte";
  import LinkedDownloads from "./LinkedDownloads.svelte";
  import { DOWNLOAD_SOURCES, downloadLink, linkCall, preferredDestination, preferredSource as preferredLinkedSource, rememberDestination, rememberSource, type Destination, type DownloadSourceChoice } from "./lib/download-link.svelte";
  import DownloadWhereSource from "./DownloadWhereSource.svelte";
  import LinkedMatchPicker from "./LinkedMatchPicker.svelte";
  import DevicesAndSharing from "./DevicesAndSharing.svelte";
  import InstallApp from "./InstallApp.svelte";
  import { inAndroidApp } from "./lib/android-app";
  import { handleSideButton } from "./lib/side-buttons";
  import { takeBootAddress } from "./lib/boot-address";
  import { createReachabilityMonitor, REACHABILITY_EVENT } from "./lib/server-reachability";
  import { fetchStatus } from "./lib/http-transport";
  import { fullscreenOffer, readFullscreenEnvironment, toggleDocumentFullscreen } from "./lib/web-fullscreen";
  import { isIosDevice, isStandalone } from "./lib/install-app";
  import SettingsIcon from "./SettingsIcon.svelte";
  import { FAILED_NOTICE_MS, loadSeenFailures, saveSeenFailures, unseenFailures } from "./lib/failed-download-notice";
  import { requestBatteryExemptionIfNeeded } from "./lib/android-folder";
  import ShareIndicator from "./ShareIndicator.svelte";
  import PartyLayer from "./PartyLayer.svelte";
  import { partyTool, errorText, type PartyHostState } from "./lib/party";
  import { isKioskHash } from "./lib/party";
  import FlexibleMatchingSettings from "./FlexibleMatchingSettings.svelte";
  import CrossfadeSettings from "./CrossfadeSettings.svelte";
  import AlternativeSourceNotice from "./AlternativeSourceNotice.svelte";
  import WaveformSeek from "./WaveformSeek.svelte";
  import StreamMediaAnalysisSettings from "./StreamMediaAnalysisSettings.svelte";
  let nowPlayingViewLoad: Promise<typeof import("./NowPlayingView.svelte").default> | undefined;
  function loadNowPlayingView() {
    return nowPlayingViewLoad ??= import("./NowPlayingView.svelte").then(module => module.default).catch(error => {
      nowPlayingViewLoad = undefined;
      throw error;
    });
  }
  import { artistCorroboratedByAlbum, artistFromRecordingInformation, artistRecordingSearchQuery, createTrackArtistInformationLoader } from "./lib/track-information";
  import { createRecordingInformationLoader, type RecordingReleaseInfo } from "./lib/recording-information";
  import DownloadSourceChooser from "./DownloadSourceChooser.svelte";
  import AlbumDownloadOwnership from "./AlbumDownloadOwnership.svelte";
  import { createAlbumDownloadOwnership } from "./lib/album-download-ownership.svelte";

  import BrowserConnections from "./BrowserConnections.svelte";
  import SubsonicSettings from "./SubsonicSettings.svelte";
  import type { SubsonicStatus } from "./lib/subsonic";

  import { normalizeSpotifyUserProfileUrl } from "./lib/spotify-profile-url";
  import { parseSpotifyLink, type SpotifyLink } from "./lib/spotify-link";
  const loadPlaylistSync = () => import("./PlaylistSync.svelte").then(module => module.default);
  import PortablePlaylist from "./PortablePlaylist.svelte";
  import PortableHistory from "./PortableHistory.svelte";
  import SettingRow from "./SettingRow.svelte";
  import FolderField from "./FolderField.svelte";
  import DownloadDestination from "./DownloadDestination.svelte";
  import DownloadsList from "./DownloadsList.svelte";
  import ServerDownloads from "./ServerDownloads.svelte";
  import ServerDownloadSettings from "./ServerDownloadSettings.svelte";
  import { defaultDestination, destinationAvailability, downloadAlbumOnServer, loadServerName, downloadPlaylistOnServer, enqueueOnServer, serverClient, type DownloadDestination as DownloadDestinationKind } from "./lib/server-downloads";
  import { isActivePhase } from "./lib/server-download-phase";
  import { serverDownloads } from "./lib/server-downloads.svelte";
  import SettingsAdvanced from "./SettingsAdvanced.svelte";
  import SettingsDisclosure from "./SettingsDisclosure.svelte";
  import PlaylistEnrichmentSettings from "./PlaylistEnrichmentSettings.svelte";
  const loadBackupRestore = () => import("./BackupRestore.svelte").then(module => module.default);
  const loadImportHub = () => import("./ImportHub.svelte").then(module => module.default);
  const loadImportSources = () => import("./ImportSources.svelte").then(module => module.default);
  const loadRestoreWorkReview = () => import("./RestoreWorkReview.svelte").then(module => module.default);
  const loadPlaybackDiagnosticsSettings = () => import("./PlaybackDiagnosticsSettings.svelte").then(module => module.default);
  const loadDirectoryBrowser = () => import("./DirectoryBrowser.svelte").then(module => module.default);
  const loadSearchPanel = () => import("./SearchPanel.svelte").then(module => module.default);
  const loadArtistPage = () => import("./ArtistPage.svelte").then(module => module.default);
  const loadRadioView = () => import("./RadioView.svelte").then(module => module.default);
  const loadRemotePlaylists = () => import("./RemotePlaylists.svelte").then(module => module.default);
  const loadRemotePlaylistDetail = () => import("./RemotePlaylistDetail.svelte").then(module => module.default);
  import type {PlaylistSection} from "./lib/playlist-sections";
  const DOWNLOADS_PLAYLIST_ID="00000000-0000-4000-8000-000000000001";
  let playlistOrganization = $state<PlaylistOrganization>({ folders: [], playlists: [] });
  let sidebarLayout=$state<{sections:PlaylistSection[];assignments:Record<string,string>;names?:Record<string,string>;showAccountPlaylists?:{spotify?:boolean;youtube?:boolean}}>({sections:[],assignments:{}});
  let radioStations=$state<RadioStation[]>([]);
  let selectedRadioStationId=$state("main");
  let showAddRadio=$state(false);
  let remoteOwner=$state("");let remotePlaylistUrl=$state("");
  let renamePlaylistName=$state(""),renamingPlaylist=$state(false),importTargetCollectionId=$state<string|null>(null);
  let selectionAnchorId=$state<string|null>(null);

  import { OPEN_CREDIT_ARTIST, artistCreditNames, sharedTrackContextName, shortArtistCredit, youtubeFeaturedArtist, fallbackArtistLabel } from "./lib/track-display";
  import { youtubeOutcomeMessage, youtubeProgressLabel, youtubeSupportNeedsAttention, updateYoutubeSupport, type YoutubeSupportStatus, type YoutubeUpdateProgress } from "./lib/youtube-support";
  import { failureNeedsYtDlpUpdate, failureOffersAnotherSource, plainSkipMessage, playAnywayDescription, playAnywayOffer } from "./lib/playback-notices";
  import { type SeekBookmarkMarker, type SeekBookmarkRequest, type TrackBookmark } from "./lib/track-bookmarks";
  import { formatSeekTime } from "./lib/seek-preview";
  import SeekBookmarkMenu from "./SeekBookmarkMenu.svelte";
  import BookmarkEditDialog from "./BookmarkEditDialog.svelte";
  import TrackBookmarksDialog from "./TrackBookmarksDialog.svelte";
  import { TRACK_BOOKMARKS, type TrackBookmarksContext } from "./lib/track-bookmark-context";
  import { TRACK_MENU_DEFAULTS, type TrackMenuDefaults } from "./lib/track-menu-defaults";
  import NoteEditorHost from "./NoteEditorHost.svelte";
  import Dialog from "./Dialog.svelte";
  import ConfirmHost from "./ConfirmHost.svelte";
  import NoteCard from "./NoteCard.svelte";
  import { NOTES_CHANGED_EVENT, noteFor, noteAnchors as noteAnchorsOf, noteStack, type NoteAnchor } from "./lib/notes";
  import { findPlayingCover } from "./lib/playing-cover";
  import TrackMenu from "./TrackMenu.svelte";
  import ActionMenu from "./ActionMenu.svelte";
  import PlaylistMenu from "./PlaylistMenu.svelte";
  import AccountPlaylistSidebar from "./AccountPlaylistSidebar.svelte";
  import { matchesListFilter } from "./lib/list-filter";
  import { defaultState, downloadAvailabilityOf, lengthBounds, presetFor, type ListFilterSpec, type ListFilterState } from "./lib/list-filters";
  import { restoreSavedOnce, trackListSpec, trackSortChoices } from "./lib/list-filter-bridge";
  let phoneRadioFilter = $state("");
  import PlaylistMirrorSettings from "./PlaylistMirrorSettings.svelte";
  let radioActions=$state<{station:RadioStation;anchor:{x:number;y:number}}|null>(null);
  let showReleaseSetup=$state(false);
  let renameTarget=$state<{kind:"playlist"|"radio";id:string;name:string}|null>(null);
  let sidebarRenameValue=$state("");
  let playlistActions = $state<{ collection: Collection; anchor: { x: number; y: number } } | null>(null);
  let playlistMirrorSettingsTarget = $state<{ collectionId: string | null; name?: string } | null>(null);
  let portablePlaylistTarget = $state<Collection | null>(null);
  let portablePlaylistInitialMode = $state<"export" | "folder">("export");
  let showPortableHistory = $state(false);
  let downloadSubmitting = $state(false);
  // Where the open download goes: this device, or the server this client is connected to.
  let downloadDestination = $state<DownloadDestinationKind>("device");
  /** A download to this device. In the desktop app's remote mode the UI talks to the server, so the device's own commands go straight to the app. */
  const deviceCall = <T,>(command: string, args: Record<string, unknown> = {}): Promise<T> =>
    capabilities().tauri || !window.__TAURI__ ? call<T>(command, args) : window.__TAURI__.core.invoke<T>(command, args);
  let downloadFiles = $state<LocalAsset[]>([]);
  let downloadPresenceByPath = $state.raw(new Map<string, TrackInfoFile>());
  let visibleDownloadPaths: string[] = [];
  let pendingDownloadPresence: string[] | null = null;
  let downloadPresenceReading = false;
  let downloadJobRefresh: Map<string, DownloadJob> | null = null;
  let autotagReviewAsset = $state<LocalAsset | null>(null);
  let detailAssets = $state<LocalAsset[]>([]);
  let pageFilesByTrack = $state<Record<string, LocalAsset[]>>({});
  let detailFilesByTrack = $state<Record<string, LocalAsset[]>>({});
  let scopedAssetCommandsSupported = true;
  function isUnknownAssetCommand(failure: unknown) { return /(?:unknown|not found|does not exist).{0,80}(?:command|list_track_files_for_recordings|list_assets_for_paths|get_analysis_status_for_assets|count_assets|list_assets_by_ids)|(?:command|list_track_files_for_recordings|list_assets_for_paths|get_analysis_status_for_assets|count_assets|list_assets_by_ids).{0,80}(?:unknown|not found|does not exist)/i.test(String(failure)); }
  let downloadDisposition = $state<{mode:"keep"}|{mode:"replace";targetAssetId:string;expectedHash:string}>({mode:"keep"});
  let downloadPlaylistContext = $state<PlaylistContext | null>(null);
  function trackAsset(track: Track | null): LocalAsset | null {
    if (!track) return null;
    const activeAssetId=track.id===playingTrack?.id ? nativeSnapshot?.quality?.assetId : null;
    return scopedAssetsById.get(activeAssetId || track.assetId || "")
      ?? (track.localPath ? scopedAssets.find(asset => asset.path === track.localPath) : undefined)
      ?? filesForTrack(track)[0] ?? null;
  }
  function filesForTrack(track: Track) { return pageFilesByTrack[track.id] ?? detailFilesByTrack[track.id] ?? scopedAssetsByRecording.get(track.id) ?? []; }
  async function fetchTrackInfoFiles(trackId: string): Promise<TrackInfoFile[]> {
    try {
      const infoFiles = await call<TrackInfoFile[]>("list_track_info_files", { trackId });
      if (Array.isArray(infoFiles)) return infoFiles;
    } catch { /* Fall through to legacy list_track_files when the command is unavailable. */ }
    const legacy = await call<LocalAsset[]>("list_track_files", { trackId });
    return Array.isArray(legacy) ? legacy as TrackInfoFile[] : [];
  }
  async function syncTrackFilesAfterChange(track: Track) {
    invalidateLegacyArtistAssets();
    const files = await fetchTrackInfoFiles(track.id);
    const canonicalId = files[0]?.recordingId ?? pageFilesByTrack[track.id]?.[0]?.recordingId ?? detailFilesByTrack[track.id]?.[0]?.recordingId ?? track.id;
    const refreshGroups = (groups: Record<string, LocalAsset[]>) => {
      const next = { ...groups };
      for (const [id, items] of Object.entries(next)) if (id === track.id || items.some(item => item.recordingId === canonicalId || sameTrack(item.track, track))) next[id] = files;
      next[track.id] = files;
      return next;
    };
    pageFilesByTrack = refreshGroups(pageFilesByTrack);
    detailFilesByTrack = refreshGroups(detailFilesByTrack);
    if (visibleSummaryTrackId === track.id) trackInfoFiles = { trackId: track.id, files };
    trackInfoFileRevision++;
    assets = [...assets.filter(item => item.recordingId !== canonicalId), ...files];
    const updated = await call<Track>("get_track_details", { track });
    const merged = { ...track, ...updated };
    tracks = tracks.map(item => item.id === track.id ? { ...item, ...merged } : item);
    if (selected?.id === track.id) selected = { ...selected, ...merged };
    if (infoTrack?.id === track.id) infoTrack = { ...infoTrack, ...merged };
    if (playingTrack?.id === track.id) playingTrack = { ...playingTrack, ...merged };
    if (downloadTrack?.id === track.id) { downloadTrack = { ...downloadTrack, ...merged }; downloadFiles = files; }
    requestLocalPrefixRefresh(undefined, true);
  }
  async function preferTrackFile(track:Track,assetId:string) {
    await run(async()=>{
      await call("set_preferred_track_file",{trackId:track.id,assetId});
      await syncTrackFilesAfterChange(track);
    });
  }
  async function remotePlaylistsImported(){ await refreshRemotePlaylistBindings(); collections=await call<Collection[]>("list_collections");browserImports=await call<BrowserImportResult[]>("list_browser_imports");await syncMirrors(); }

  let systemPausedTrack = $state(false);
  let actionTrack = $state<Track | null>(null);
  /** The exact playlist row (absolute index in `sorted`) the open track menu came from, so a duplicate recording acts on its own entry. */
  let actionRow = $state<{ track: Track; index: number } | null>(null);
  let searchTrackMenu = $state.raw<{ trackId: string; actions: SearchTrackActions } | null>(null);
  let actionAnchor = $state<{ x: number; y: number } | null>(null);
  let deletedPlaylist = $state<Collection | null>(null);
  let deletedCollections = $state<Collection[] | null>(null);
  let showTrackDetails = $state(false);
  let showCreatePlaylist = $state(false);
  import ReleaseView from "./ReleaseView.svelte";
  import BeatGridSeek from "./BeatGridSeek.svelte";
  import { reducedMotionPref } from "./lib/reduced-motion.svelte";
  import SlimSeekLine from "./SlimSeekLine.svelte";
  import { createReveal, gridBarKey, gridZoomKey, migrateGridBar, nearBottomEdge, parseBoolSetting, parseGridZoom, slimSeekKey, snapBeatKey, type GridZoom, type Reveal } from "./lib/beat-grid-seek";
  import { liveBeatFrom, parseBeatGrid, PositionClock, gridBeatPosition, gridBeatTimeMs } from "./lib/beat-source";
  import { preferAhead, streamGridForPlayback, trackWithStreamGrid } from "./lib/stream-grid";
  import { TempoLock, lockedAsEstimate } from "./lib/tempo-lock";
  import { installWakeTap } from "./lib/wake-tap";
  import { measureIdleGroup, type IdleLayout } from "./lib/np-idle-center";
  import { createIdleHide, hideControlsKey, parseHideControls, type IdleHide } from "./lib/idle-hide";
  import { acceptBlockReason, nativeDelayOutput, recordFromHost, loadWebRecord, saveWebRecord, webDeviceKey, webSystemDelayMs, webAudioContext, measureInBrowser, canMeasureWithMic, deviceDelayMs as recordDeviceDelayMs, clampManual, INSECURE_MESSAGE, type OutputDelayRecord } from "./lib/output-delay";
  import { humanMessage } from "./lib/user-error";
  import { activeWebAudio } from "./lib/web-playback";
  import { setAndroidDisplay } from "./lib/android-bridge";
  import { androidOutputRoute, ensureAndroidMic } from "./lib/android-output";
  import { estimateTapDelay, periodicBeats, playClickTrack, CLICK_PERIOD_MS, TAPS_WANTED, type MeasureMethod } from "./lib/tap-delay";
  import TapDelayOverlay from "./TapDelayOverlay.svelte";
  import OutputDelayControl from "./OutputDelayControl.svelte";
  import { loadNpAppearance, artworkBackgroundKey, artworkStyleKey, spinSpeedKey, parseSpinSpeed, backgroundMovementKey, parseBackgroundMovement, sideBySideKey, parseSideBySide, sideBySideActive, type BackgroundMovement, spinRpm, spinSecondsWith, spinMultiplierKey, parseSpinMultiplier, trackTempo, type SpinSpeed, beatEffectKey, parseBeatStrength, type BeatStrength, beatLatencyKey, parseBeatLatency, BEAT_LATENCY_LIMIT_MS, parseGridPlacement, parseGridVertical, gridVerticalKey, type GridPlacement, type GridVertical } from "./lib/np-appearance";
  import {providerNavigationSnapshots} from "./lib/provider-navigation-snapshots";
  import { sortTracks, filterTracks, parseDurationBound, playableDuration, type TrackSortField, type SortDirection } from "./lib/track-sort";
  import SpotifyArtist from "./SpotifyArtist.svelte";
  import SoulseekWishlist from "./SoulseekWishlist.svelte";
  import SoulseekDownloadPolicy from "./SoulseekDownloadPolicy.svelte";
  import DownloadWatches from "./DownloadWatches.svelte";
  let activeDownloadWatchCount = $state(0);
  let showSavedSoulseekSearches = $state(false);
  import LyricsPanel from "./LyricsPanel.svelte";
  import { migrateNativePlayback } from "./lib/playback-engine-migration";
  import { createNativePositionBookmark, nativeBookmarkMatchesOccurrence, shouldPersistNativePositionBookmark, validNativePositionBookmark, validDuration, type NativePositionBookmark, type NativePositionOwner } from "./lib/native-position-bookmark";
  import { isTrackDownloaded } from "./lib/track-sort";
  let historyDownloadAvailability = $state<"all"|"downloaded"|"not-downloaded">("all");
  import type { AutomationSearchRequest, AutomationSearchReport } from "./lib/search-ui-automation";
  import { searchUiControlExpired } from "./lib/search-ui-control-revision";
  import AutotagSetup from "./AutotagSetup.svelte";
  import AutotagReview, { type AutotagJob } from "./AutotagReview.svelte";
  import { virtualChapterTrack, identifiedChapterTrack, chapterPlaybackRange, chapterForRange, chapterAbsolutePosition, chapterRelativePosition, isPlaceholderChapterTitle } from "./lib/chapters";
  import ReleaseSetup from "./ReleaseSetup.svelte";
  import SettingsNavigation from "./SettingsNavigation.svelte";
  import SettingChoice from "./SettingChoice.svelte";
  import { settingForTarget, settingsCategories, type SettingsCategory } from "./lib/settings-search";
  import { AUTOMATION_LIBRARY_TABS, classicalLibraryState, classicalPageReceipt, resolveClassicalTarget, type ResolvedClassicalTarget } from "./lib/library-ui-automation";
  import PlaylistSettings from "./PlaylistSettings.svelte";
  import HistoryMirrorSettings from "./HistoryMirrorSettings.svelte";
  import RestoredPlaylistSyncSettings from "./RestoredPlaylistSyncSettings.svelte";
  import TrackList from "./TrackList.svelte";
  import ToolSetup from "./ToolSetup.svelte";
  import ConnectionsSetup from "./ConnectionsSetup.svelte";
  import LocalPlaylistFiles from "./LocalPlaylistFiles.svelte";
  import MusicFolders from "./MusicFolders.svelte";
  import PlaylistFolderSetting from "./PlaylistFolderSetting.svelte";
  import MetadataReview from "./MetadataReview.svelte";
  import type { ArtistCreditDraft } from "./ArtistCreditEditor.svelte";

  import SeekSlider from "./SeekSlider.svelte";
  import FallbackSettings from "./FallbackSettings.svelte";
  import { defaultDownloadFallbackSources, downloadProviderOrder, isDownloadProvider, type DownloadProvider } from "./lib/source-fallback";
  import { bandcampAlbumDownloadCandidate, recommendedBandcampDownload, typedBandcampRelease } from "./lib/bandcamp-download";
  import PlayingInfo from "./PlayingInfo.svelte";
  import StationInfo from "./StationInfo.svelte";
  import TrackInfoSearch from "./TrackInfoSearch.svelte";
  import PhonePlayerTabs from "./PhonePlayerTabs.svelte";
  import PlaybackQueuePanel from "./PlaybackQueuePanel.svelte";
  import CoverTintHost from "./CoverTintHost.svelte";
  import { highResArtworkSources } from "./lib/artwork-url";
  import { createWaveformDemand } from "./lib/waveform-demand";
  import { coverTintKey, loadCoverTintMode, parseCoverTintMode, type CoverTintMode } from "./lib/cover-tint";
  import DownloadReorganizationPreview, { type OrganizeProgress } from "./DownloadReorganizationPreview.svelte";
  import PlaybackDisplayChoices from "./PlaybackDisplayChoices.svelte";
  import { PLAYBACK_DISPLAY_KEY, defaultPlaybackDisplay, displayPlaybackText, readPlaybackDisplay, type PlaybackDisplayPreference } from "./lib/playback-display";
  import MissingRootBanner from "./MissingRootBanner.svelte";
  import {
    loadMissingRootDismissals, reconcileMissingRootDismissals, recordMissingRootDismissal,
    saveMissingRootDismissals, shouldShowMissingRootNotice,
  } from "./lib/missing-root-notice";
  import RelocateAssetsDialog, { type RelocateAssetsPreview } from "./RelocateAssetsDialog.svelte";
  import VirtualResults from "./VirtualResults.svelte";
  import { downloadStateLabel, downloadSourceLabel, downloadPeer, downloadTitle, downloadTransferDetail } from "./lib/download-display";
  import LibrarySidebar from "./LibrarySidebar.svelte";
  import PhoneTabs from "./PhoneTabs.svelte";
  import PhoneLibraryHome from "./PhoneLibraryHome.svelte";
  import { headerDock } from "./lib/header-dock.svelte";
  import NavHistoryMenu from "./NavHistoryMenu.svelte";
  import { navHistoryTrigger } from "./lib/nav-history-trigger";
  import { describeRoute, historyEntries, jumpStacks, usableTabStack } from "./lib/route-history";
  import { chromePrefs } from "./lib/chrome-prefs.svelte";
  import NarrowNavSettings from "./NarrowNavSettings.svelte";
  import { LIBRARY_VIEW_SECTIONS } from "./lib/nav-sections";
  import PhoneTabSettings from "./PhoneTabSettings.svelte";
  import RowGestureSettings from "./RowGestureSettings.svelte";
  import ActionSheet from "./ActionSheet.svelte";
  import { SET_TRACKS, NO_SET_ENTRIES, isSetLike, mergeSetEntries, type SetEntry, type SetTracksContext } from "./lib/set-tracks";
  import { dragToDismiss, pullToRefresh, swipeUp, touchGestures } from "./lib/touch-gestures";
  import { isPhone, isPhoneLandscape } from "./lib/phone.svelte";
  import { foldHold, foldState, setAllFolds } from "./lib/playlist-fold";
  import { armPageBack, claimPageStep, handleHostBack, hasOpenLayer, installBackStack, installPageHistory, pageStep, pushLayer, syncPage, uninstallPageHistory } from "./lib/back-stack";
  import { encodeRouteHash, ownsHash, parseRouteHash, type HashTarget } from "./lib/route-hash";
  import AddRadioStationDialog from "./AddRadioStationDialog.svelte";
  import { PlaybackQueue, savePlaybackQueue, loadPlaybackQueue } from "./lib/playback-queue";
  import { applyPendingBackupPlaybackRestore, type BackupPlaybackRestoreAck } from "./lib/backup-playback-hydration";
  import { consumeStartupPlaybackControls, persistPlaybackControlsWhenOwned, playbackToggleAction } from "./lib/playback-controls";
  import { lyricsTiming } from "./lib/lyrics-timing.svelte";
  import { startAfterBackupHydration } from "./lib/backup-startup-gate";
  import { artistPlaybackTracks } from "./lib/artist-playback";
  import { bandcampReleaseArtist, nativeBandcampArtist, spotifyArtistReleaseCredits } from "./lib/artist-catalog";
  import type { ArtistProvider, ArtistRef, ArtistSearchResult, ArtistSearchPage, ArtistProfile, ArtistReleasePage, ArtistReleaseRef, ArtistTrackPage, ArtistCollaborationPage, ArtistLocalAssetsPage, ArtistLocalAssetsPageRequest, AlbumSearchPage, MetadataReview as MetadataReviewData, MetadataFieldKey } from "./lib/artist-types";

  import { isExplicitSoulseekFolderSource, isExplicitUnresolvedAudioSearchSource, resolveBatchSource, type BatchMatchAssessment } from "./lib/batch";
  import { invertSelection } from "./lib/selection";
  import { LatestRequest } from "./lib/latest-request";
  import { choosePreviewCandidate, isLinkedAudioSearchCandidate } from "./lib/preview-source";
  import { playlistPosition, storedPlaylistOrdinals } from "./lib/source-position";
  import { openNoteEditor } from "./lib/note-editor";
  import { rowWindow } from "./lib/table";

  // A WebKit write may pass immediate readback and later roll back an existing
  // record. These values are used only for this startup's initial reads; all
  // receipts, persistence, and subsequent reads still use real localStorage.
  const backupStartupStorageOverrides = new Map<string, string>();
  const backupStartupReadStorage = {
    getItem(key: string) {
      if (!backupStartupStorageOverrides.has(key)) return localStorage.getItem(key);
      const value = backupStartupStorageOverrides.get(key)!;
      backupStartupStorageOverrides.delete(key);
      return value;
    },
    removeItem(key: string) { localStorage.removeItem(key); },
  };
  const backupStartupPersistence = {
    getItem: (key: string) => backupStartupReadStorage.getItem(key),
    setItem: (key: string, value: string) => localStorage.setItem(key, value),
    removeItem: (key: string) => localStorage.removeItem(key),
  };
  import { call, desktop, playable, listen, capabilities, supports } from "./lib/api";
  import { confirmDialog } from "./lib/confirm.svelte";
  /** True only inside the Tauri app (the startup handshake, backup hydration and native playback adoption are desktop-only). */
  const tauriApp = () => capabilities().tauri;
import { NativePlaybackBridge, nativeSnapshotFailure, type NativePositionEvent } from "./lib/native-playback";
import { type LoudnessAnalysisJobStatus, type LoudnessPlaybackStatus, type LoudnessResourceIdentity } from "./lib/loudness-normalization";

  import type {
    Track, Chapter,
    Genre,
    Chart,
    Preview,
    Candidate,
    Collection,
    DownloadJob,
    TrackInfoFile,
    Settings, PlaylistContext,
    Dependency,
    LocalAsset,
    ChartMembership,
    BrowserStatus, BrowserImportResult, CollectionImportPreview, CandidatePreviewStatus, NativePlaybackSnapshot, NativePlaybackFailure, PlayAnywayOffer, PlaybackTrackFailure, LiveBpmEstimate, LiveKeyEstimate, LivePlaybackEstimates,
  } from "./lib/types";
import { radioSongPlayFailed } from "./lib/radio-song";
import { radioMarking } from "./lib/radio-marking.svelte";
  import { projectPlaylistMembershipsForDisplay, type TrackLibrarySummary } from "./lib/track-library-summary";
  type View =
    | "charts"
    | "source-browser"
    | "radio"
    | "search"
    | "favorites"
    | "collections"
    | "downloads"
    | "library"
    | "settings"
    | "artist"
    | "history"
    | "directory-browser";
  let view = $state<View>("library"),
    provider = $state("traxsource"),
    genres = $state<Genre[]>([]),
    genreUrl = $state(""),
    chart = $state<Chart | null>(null),
    snapshots = $state<Chart[]>([]);
  let nativeArtistComponent = $state<{captureNavigationSnapshot:(key:string)=>string;restoreNavigationSnapshot:(key:string)=>Promise<void>;applyDiscographyOptions?:(options:AutomationDiscographyOptions)=>Promise<unknown>}|undefined>();
  type AutomationDiscographyOptions = { type?: "albums" | "eps" | "singles" | "all"; source?: string; shared?: boolean; sort?: "newest" | "oldest" | "title" };
  const AUTOMATION_ARTIST_SECTIONS = ["overview", "releases", "tracks", "collaborations", "local", "history"] as const;
  type NativeArtistPageInstance = NonNullable<typeof nativeArtistComponent>;
  const pendingNativeArtistResolvers = new Set<(instance: NativeArtistPageInstance | null) => void>();
  let pendingArtistOverview: { id: string; navigation: number; profile: Promise<ArtistProfile> } | undefined;
  function captureNativeArtistInstance(instance: unknown) {
    nativeArtistComponent = instance as NativeArtistPageInstance;
    for (const resolve of pendingNativeArtistResolvers) resolve(nativeArtistComponent);
    pendingNativeArtistResolvers.clear();
  }
  function clearNativeArtistInstance() {
    nativeArtistComponent = undefined;
    pendingArtistOverview = undefined;
    for (const resolve of pendingNativeArtistResolvers) resolve(null);
    pendingNativeArtistResolvers.clear();
  }
  function waitForNativeArtistInstance(): Promise<NativeArtistPageInstance | null> {
    if (nativeArtistComponent) return Promise.resolve(nativeArtistComponent);
    return new Promise(resolve => pendingNativeArtistResolvers.add(resolve));
  }

  let spotifyArtistComponent = $state<{
    captureNavigationSnapshot: (key: string) => string;
    getOpenAlbumTitle: () => string | null;
  }>();
  let spotifyNavigationSnapshotKey = $state<string|null>(null);
  let searchComponent = $state<{
    captureNavigationSnapshot:(key:string)=>string;
    restoreNavigationSnapshot:(key:string)=>Promise<void>;
    inspectAutomationSearchUi:(offset?:number,limit?:number,expiresAtMs?:number)=>unknown;
    inspectAutomationSearchCards:(offset?:number,limit?:number,expiresAtMs?:number)=>unknown;
    openAutomationSearchCard:(revision:string,cardToken:string,expiresAtMs:number)=>unknown;
    setAutomationContinueSearch:(revision:string,enabled:boolean,expiresAtMs:number)=>Promise<unknown>;
    playAutomationSearchResult:(revision:string,occurrenceToken:string,expiresAtMs:number)=>unknown;
  }|undefined>();
  type SearchPanelInstance = NonNullable<typeof searchComponent>;
  const pendingSearchPanelResolvers = new Set<(instance: SearchPanelInstance | null) => void>();
  function captureSearchPanelInstance(instance: unknown) {
    searchComponent = instance ? instance as SearchPanelInstance : undefined;
    if (!searchComponent) return;
    for (const resolve of pendingSearchPanelResolvers) resolve(searchComponent);
    pendingSearchPanelResolvers.clear();
  }
  function clearSearchPanelInstance() {
    searchComponent = undefined;
    for (const resolve of pendingSearchPanelResolvers) resolve(null);
    pendingSearchPanelResolvers.clear();
  }
  function waitForSearchPanelInstance(): Promise<SearchPanelInstance | null> {
    if (searchComponent) return Promise.resolve(searchComponent);
    return new Promise(resolve => pendingSearchPanelResolvers.add(resolve));
  }

  async function openSearchFromShortcut() {
    const tab = activeWorkspaceTab;
    showFullNowPlaying = false;
    if (view !== "search" || searchRelease) void navigate("search");
    const panel = await waitForSearchPanelInstance();
    if (!panel || panel !== searchComponent || tab !== activeWorkspaceTab || view !== "search" || searchRelease) return;
    const input = document.querySelector<HTMLInputElement>('main [aria-label="Search music"]');
    input?.focus();
    input?.select();
  }

  let searchNavigationSnapshotKey = $state<string|null>(null);
  let navigationSnapshotSequence = 0;
  let directoryBrowserVisited = $state(false);
  let directoryBrowser = $state<{getSnapshot:()=>DirectoryBrowserSnapshot;restoreSnapshot:(snapshot:DirectoryBrowserSnapshot)=>Promise<void>}|undefined>();
  let directoryLocation = $state<{ rootId: string; relativePath: string } | null>(null);
  let directoryRootsRevision = $state(0);
  function browseFolder(location: { rootId: string; relativePath: string } | null) {
    const changed = directoryLocation?.rootId !== location?.rootId || directoryLocation?.relativePath !== location?.relativePath;
    if (view !== "directory-browser" || changed) rememberRoute();
    directoryLocation = location;
    directoryBrowserVisited = true;
    if (view !== "directory-browser") void navigate("directory-browser", false);
  }
  let tracks = $state<Track[]>([]),
    selected = $state<Track | null>(null),
    filter = $state(""),
    appliedFilter = $state(""),
    localFilter = $state("all" as "all" | "local" | "not-local" | "missing"),
    query = $state(""),
    sort = $state("rank"),
    descending = $state(false);
  let searchMode = $state<"audio" | "youtube" | "soundcloud" | "soulseek">("audio"),
    soulseekSearchId = $state(""),
    soulseekStatus = $state(""),
    soulseekConfigured = $state(false),
    audioSearchTrackIds = $state<Set<string>>(new Set()),
    downloadTrack = $state<Track | null>(null),
    downloadCandidates = $state<Candidate[]>([]),
    downloadCandidate = $state<Candidate | null>(null),
    metadataReviewOpen = $state(false),
    downloadMetadata = $state({ artist: "", title: "", version: "", album: "", label: "", genre: "", bpm: "", key: "", releaseDate: "", isrc: "", catalogNumber: "" }),
    downloadLoading = $state(false),
    downloadSoulseekStatus = $state(""),
    rowDownloadBusy = $state<Record<string, boolean>>({}),
    rowDownloadFeedback = $state<Record<string, string>>({}),
    downloadRequest = 0;
  type NoticeExpiry = "transient" | "persistent";
  type NoticeOwner = "playbackSkip" | "albumMissing" | "albumLookup" | "albumTimeout" | "artistLookup" | "queueUndo" | "bookmarkAdded" | "monochromeCheck" | null;
  let noticeState = $state<{message: string; expiry: NoticeExpiry; owner: NoticeOwner}>({message: "", expiry: "transient", owner: null});
  const notice = $derived(noticeState.message);
  let albumMissingSearch = $state("");
  async function searchInsteadOfAlbum() {
    const text = albumMissingSearch;
    albumMissingSearch = "";
    setNotice("");
    if (!text) return;
    rememberRoute();
    query = text; searchRelease = null; automationSearch = null; catalogSearchRequest++;
    await navigate("search", false);
  }
  function setNotice(message: string, expiry: NoticeExpiry = "transient", owner: NoticeOwner = null) {
    noticeState = {message, expiry, owner};
  }
  // Transient notices dismiss themselves after a reading-length delay; hovering
  // or focusing the notice holds it. Persistent notices wait for the user.
  let noticeHeld = $state(false);
  $effect(() => {
    const current = noticeState;
    if (!current.message || current.expiry !== "transient" || noticeHeld) return;
    const delay = Math.min(12_000, 6_000 + current.message.length * 40);
    const timer = setTimeout(() => { if (noticeState === current) setNotice(""); }, delay);
    return () => clearTimeout(timer);
  });
  function clearPlaybackSkipNotice() {
    if (noticeState.owner === "playbackSkip") setNotice("");
  }
  let busy = $state(0),
    error = $state(""),
    collections = $state<Collection[]>([]),
    collectionId = $state(""),
    newCollection = $state(""),
    renamedCollection = $state(""),
    jobs = $state<DownloadJob[]>([]),
    assets = $state<LocalAsset[]>([]),
    assetTotal = $state(0),
    dependencies = $state<Dependency[]>([]);
  let batchSelectionMode = $state(false);
  let checked = $state<string[]>([]),
    mergeConfirmed = $state(false),
    sourceUrl = $state(""),
    sourceProvider = $state("direct"),
    outputProfile = $state("source");
  let candidateFormats = $state<Record<string, string>>({}),
    batchRunning = $state(false),
    batchStatus = $state(""),
    analysisStatuses = $state<{ assetId: string; inputHash?: string; version?: number; status: string; bpm?: number | null; key?: string | null; error?: string; payload?: Record<string, unknown> | null }[]>([]),
    analysisBusy = $state(false);
    type WholeTrackAnalysisDto = {
    schemaVersion: number; analyzerVersion: string;
    resource:
      | { kind: "registeredAsset"; recordingId: string; assetId: string; fileHash: string }
      | { kind: "stream"; recordingId: string; provider: string; sourceIdentitySha256: string; audioVariantSha256?: string | null };
    durationSeconds: number; scope: "wholeTrack"; coverage: number; measuredAt: string;
    bpm?: { bpm: number; confidence: number; relatedTempoAlternativeBpm?: number | null } | null;
    key?: { key: string; confidence: number; wholeTrackKey: string; windowKeys: Array<string | null>; agreementCount: number } | null;
    beatGrid?: { version: number; firstBeatMs: number; beatsPerBar: number; downbeatOffsetMs?: number | null; downbeatConfidence?: number; beatCount?: number; sections: Array<{ startMs: number; bpm: number }>; beatDeltasMs?: number[] } | null;
    waveform?: { analyzerVersion: string; binCount: number; durationSeconds: number; bins: Array<{ min: number; max: number } | null>; scope: "wholeTrack"; complete: boolean; measuredAt: string } | null;
  };
  type SelectedAnalysisResult = { assetId: string; recordingId: string; status: string; analysis: WholeTrackAnalysisDto | null; error?: string | null; kind?: "asset" | "stream"; sourceProvider?: string | null; sourceId?: string | null };
  type StreamAnalysisUpdatedEvent = { generation: number; trackId: string; resourceIdentity: string; sourceIdentitySha256: string; audioVariantSha256?: string | null; provider: string; sourceId: string; state: "started" | "completed" | "cancelled"; analysis?: WholeTrackAnalysisDto | null };
  type SelectedAnalysisJob = { jobId: string; state: string; total: number; completed: number; results: SelectedAnalysisResult[] };
  let selectedAnalysisJob = $state<SelectedAnalysisJob | null>(null);
  let selectedAnalysisKind = $state<"asset" | "stream">("asset");
  let selectedAnalysisOpen = $state(false);
  let selectedAnalysisBusy = $state(false);
  let selectedAnalysisRequest = 0;
  let selectedAnalysisTracks = $state<Record<string, Track>>({});
  let selectedAnalysisApplied = $state<string[]>([]);
  let applyAnalysisBpm = $state(true);
  let applyAnalysisKey = $state(true);
  let replaceAnalysisBpm = $state(false);
  let replaceAnalysisKey = $state(false);
  let loudnessAnalysisJob = $state<LoudnessAnalysisJobStatus | null>(null);
  let loudnessAnalysisBusy = $state(false);
  let loudnessAnalysisMessage = $state("");
  let pendingLoudnessAssetIds = $state<string[]>([]);
  let loudnessRetryRequired = $state(false);
  let activeLoudnessAssetIds: string[] = [];
  let activeLoudnessJobRequest = 0;
  let activeLoudnessJobId = "";
  let activeLoudnessJobIsQueued = false;
  let loudnessLaunchScheduled = false;
  let batchCancelled = false;
  let activeBatchReadId: string | null = null;
  const scopedAssets = $derived.by(() => {
    const byId = new Map<string, LocalAsset>();
    for (const asset of [...assets, ...detailAssets]) byId.set(asset.id, asset);
    return [...byId.values()];
  });
  const scopedAssetsById = $derived.by(() => new Map(scopedAssets.map(asset => [asset.id, asset])));
  const scopedAssetsByRecording = $derived.by(() => {
    const byRecording = new Map<string, LocalAsset[]>();
    for (const asset of scopedAssets) for (const id of new Set([asset.recordingId, asset.track.id])) {
      const files = byRecording.get(id) ?? [];
      files.push(asset);
      byRecording.set(id, files);
    }
    return byRecording;
  });
  const candidateKey = (c: Candidate) => `${c.provider}:${c.id}`;
  let memberships = $state<ChartMembership[]>([]),
    membershipTrackId = $state(""),
    membershipLoading = $state(false),
    membershipError = $state("");
  let candidates = $state<Candidate[]>([]),
    importText = $state(""),
    importKind = $state("tracklist"),
    showImport = $state(false),
    localPath = $state("");
  let importChoice = $state<ImportChoice | null>(null);
  let droppedBackupPreview = $state<BackupInspection | null>(null);
  let nativeBackupDropRequest = 0;
  type NativeImportFileDrop = { token: string; kind: "backup" | "playlist" | "unsupported"; coordinateSpace: "logical" | "physical"; position: { x: number; y: number } };
  type ConsumedImportDrop = { kind: "playlist"; name: string; text: string } | { kind: "backup"; preview: BackupInspection };
  type RemotePlaylistBinding = { bindingId: string; provider: string; canEdit: boolean; collectionId: string; sourceCollectionId?: string | null; url?: string; ownerId?: string | null; ownerName?: string | null; ownerUrl?: string | null };
  let remotePlaylistBindings = $state<RemotePlaylistBinding[]>([]);
  let remotePlaylistWriteSyncEnabled = $state<Record<"spotify" | "youtube", boolean>>({ spotify: false, youtube: false });
  async function refreshRemotePlaylistBindings() {
    try { const value = await call<RemotePlaylistBinding[]>("list_remote_playlist_bindings"); if (Array.isArray(value)) remotePlaylistBindings = value; } catch { /* Imported playlists remain available while connection metadata is unavailable. */ }
  }
  let browserUrl = $state(""), browserMessage = $state(""), browserRequest = $state(""),
    browserStatus = $state<BrowserStatus | null>(null), browserImports = $state<BrowserImportResult[]>([]),
    activeBrowserImport = $state<BrowserImportResult | null>(null),
    collectionImportPreview = $state<CollectionImportPreview | null>(null),
    urlImportDestinationId = $state(""), urlImportNewPlaylistName = $state(""), urlImportFolderPath = $state(""), urlImportSectionName = $state(""), urlImportDuplicatePolicy = $state<"keep" | "skip">("keep"),
    activeArtistTrack = $state<Track | null>(null),
    activeArtistName = $state(""),
    activeArtistRef = $state<ArtistRef | null>(null),
    linkedArtistRefs = $state<readonly ArtistRef[]>([]),
    artistProviderOnly = $state(false),
    playlistTrack = $state<Track | null>(null),
    playlistTracks = $state<Track[]>([]);
  let playlistDestinationQuery = $state("");
  let playlistAlbumName = $state<string | null>(null);
  let playlistDestinationId = $state("");
  const CREATE_PLAYLIST_DESTINATION = "create-new-playlist";
  let playlistDestinationsStatus = $state<"ready" | "loading" | "unavailable">("ready");
  let playlistWriteBusy = $state(false);
  let playlistWriteError = $state("");
  let playlistPickerGeneration = $state(0);
  let waveformEnabled = $state(false);
  let lastWaveformPollKey = "";
  let waveformPreferenceReady = $state(false);
  let detectionMarkersEnabled = $state(false);
  let detectionMarkersPreferenceReady = $state(false);
  let streamMediaAnalysisEnabled = $state(false);
  let streamMediaAnalysisPreferenceReady = $state(false);
  let streamMediaAnalysisRestorePolicyReady = $state(false);
  let streamMediaAnalysisRestorePaused = $state(true);
  let streamMediaAnalysisRestoreReviewRequired = $state(false);
  let streamMediaAnalysisRestoreCategoryPaused = $state(false);
  let streamMediaAnalysisStatus = $state("");
  let streamMediaAnalysisResult = $state<WholeTrackAnalysisDto | null>(null);
  let streamMediaAnalysisResultKey = $state("");
  let streamMediaAnalysisJob = $state<{ jobId: string; resourceKey: string; state: string } | null>(null);
  let streamMediaAnalysisStartingKey = $state("");
  let manualStreamMediaAnalysisKey = $state("");
  let streamMediaAnalysisRequest = 0;
  let streamWaveformCacheLookupOwner = "";
  const observedWaveformCache = new ObservedWaveformCache();
  const observedWaveformDbWrites = new Map<string, unknown>();
  const observedWaveformDbVersions = new Map<string, object>();
  const observedWaveformDbRecordingIds = new Map<string, string>();
  let observedWaveformDbWriteTimer: ReturnType<typeof setTimeout> | null = null;
  let observedWaveformDbPersistenceClosed = false;
  function scheduleObservedWaveformDbWrite(): void {
    if (observedWaveformDbPersistenceClosed || observedWaveformDbWriteTimer !== null || observedWaveformDbWrites.size === 0) return;
    observedWaveformDbWriteTimer = window.setTimeout(() => {
      observedWaveformDbWriteTimer = null;
      void flushObservedWaveformDbWrites();
    }, 15_000);
  }
  async function flushObservedWaveformDbWrites(): Promise<void> {
    if (observedWaveformDbWriteTimer !== null) {
      window.clearTimeout(observedWaveformDbWriteTimer);
      observedWaveformDbWriteTimer = null;
    }
    const pending = [...observedWaveformDbWrites.entries()];
    const pendingRecordingIds = new Map(observedWaveformDbRecordingIds);
    observedWaveformDbWrites.clear();
    observedWaveformDbRecordingIds.clear();
    for (const [key, payload] of pending) {
      const recordingId = pendingRecordingIds.get(key) ?? null;
      try {
        await call("write_analysis_cache_record", { namespace: "observed-waveform-v1", key, payload, recordingId });
      } catch {
        if (!observedWaveformDbWrites.has(key)) {
          observedWaveformDbWrites.set(key, payload);
          if (typeof recordingId === "string") observedWaveformDbRecordingIds.set(key, recordingId);
        }
      }
    }
    scheduleObservedWaveformDbWrite();
  }
  function queueObservedWaveformDbWrite(binding: PreparedObservedWaveformBinding): void {
    if (!binding.persistenceKey) return;
    const version = observedWaveformCache.persistedVersion(binding);
    if (version === null || observedWaveformDbVersions.get(binding.persistenceKey) === version) return;
    const payload = observedWaveformCache.exportPersistedRecord(binding);
    if (!payload) return;
    observedWaveformDbVersions.delete(binding.persistenceKey);
    observedWaveformDbVersions.set(binding.persistenceKey, version);
    if (observedWaveformDbVersions.size > 64) observedWaveformDbVersions.delete(observedWaveformDbVersions.keys().next().value!);
    observedWaveformDbWrites.set(binding.persistenceKey, payload);
    observedWaveformDbRecordingIds.set(binding.persistenceKey, binding.trackId);
    scheduleObservedWaveformDbWrite();
  }
  let observedWaveformBinding = $state<PreparedObservedWaveformBinding | null>(null);
  let observedWaveformBindingOwner = "";
  let observedWaveformBindingSequence = 0;
  let observedWaveformSnapshotOwner = "";
  const attemptedStreamMediaAnalysis = new Set<string>();
  function updateStreamMediaAnalysisRestorePolicy(policy: { reviewRequired: boolean; categories: Array<{ kind: string; paused: boolean }> }): void {
    const category = policy.categories.find((item) => item.kind === "background_stream_media_analysis");
    const wasExplicitlyPaused = streamMediaAnalysisRestoreReviewRequired || streamMediaAnalysisRestoreCategoryPaused;
    streamMediaAnalysisRestoreReviewRequired = policy.reviewRequired;
    streamMediaAnalysisRestoreCategoryPaused = category?.paused === true;
    // Restore review can concern other kinds of automatic work. Honor the
    // stream-analysis category when present; only fail closed to the legacy
    // profile-wide flag if the category is absent from an older policy DTO.
    streamMediaAnalysisRestorePaused = isStreamMediaAnalysisPaused(policy);
    streamMediaAnalysisRestorePolicyReady = true;
    if (wasExplicitlyPaused && !streamMediaAnalysisRestorePaused) {
      const resource = currentStreamMediaResource();
      if (resource) attemptedStreamMediaAnalysis.delete(resource.key);
      streamMediaAnalysisStatus = "Background stream analysis resumed after restore review.";
    } else if (streamMediaAnalysisRestorePaused && streamMediaAnalysisEnabled) {
      streamMediaAnalysisStatus = !category && policy.reviewRequired
        ? "Background stream analysis is paused until restore review. You can start a one-time analysis manually."
        : "Background stream analysis is paused for this restored profile. You can start a one-time analysis manually.";
    }
  }
  async function refreshStreamMediaAnalysisRestorePolicy(): Promise<void> {
    // A server has no restored-profile review; stream analysis there is governed by the server's own settings.
    if (!supports("get_restore_work_policy")) { streamMediaAnalysisRestorePolicyReady = true; streamMediaAnalysisRestorePaused = false; return; }
    try {
      const policy = await call<{ reviewRequired: boolean; categories: Array<{ kind: string; paused: boolean }> }>("get_restore_work_policy");
      updateStreamMediaAnalysisRestorePolicy(policy);
    } catch {
      streamMediaAnalysisRestorePolicyReady = true;
      streamMediaAnalysisRestorePaused = true;
      streamMediaAnalysisStatus = "Background analysis is paused until restore work policy can be checked.";
    }
  }
  // Raw: snapshots are replaced wholesale, never mutated; a deep proxy over thousands of bins made every poll (and every reader) expensive.
  let playbackWaveform = $state.raw<WaveformSnapshot | null>(null);
  let playbackWaveformReason = $state("");

  let waveformRouteUpgradeRequest = 0;
  let waveformRouteUpgradeStatus = $state("");
  let verifiedLocalWaveformBinding = $state<{ trackId: string; assetId: string; fileHash: string; fullTrack: boolean } | null>(null);
  let currentLocalAnalysisResult = $state<WholeTrackAnalysisDto | null>(null);
  let currentLocalAnalysisStatus = $state("");
  let currentLocalAnalysisOwner = "";
  let currentLocalAnalysisRequest = 0;
  let currentLocalAnalysisJobId: string | null = null;
  const currentPlaybackAnalysisEstimate = $derived.by(() => {
    const local = currentLocalAnalysisResult;
    if (local?.resource.kind === "registeredAsset" && local.resource.assetId === waveformLocalAssetId &&
        local.resource.recordingId === playingTrack?.id) return local;
    const stream = currentStreamMediaResource();
    return stream && streamMediaAnalysisResultKey === stream.key ? streamMediaAnalysisResult : null;
  });
  let localWaveformCacheRebindRequest = 0;
  let localWaveformCacheRebindOwnerKey = "";
  let localWaveformAnalysisStatus = $state("");
  let localWaveformAnalysisJobId = $state<string | null>(null);
  let localWaveformAnalysisRequest = 0;
  let localWaveformAnalysisOwnerKey = $state("");
  let cachedStreamAnalysis = $state<WholeTrackAnalysisDto | null>(null);
  let cachedStreamAnalysisOwnerKey = $state("");
  let cachedStreamAnalysisLookupOwnerKey = "";
  let cachedStreamAnalysisEventsReady = $state(false);
  let cachedStreamAnalysisEventRevision = 0;
  let settings = $state<Settings>({
    musicDirectory: "",
    autoPreview: false,
    playRadioOnClick: false,
    liveBpmEnabled: false,
    analyzeStreamsAhead: true,
    previewDelayMs: 250,
    playbackStartupTimeoutSeconds: 30,
    matchingLevel: "balanced",
    theme: "dark",
    showProviderCounts: true,
    searchSuggestionsEnabled: true,
    preferredDownloadSource: "youtube",
    downloadLayout: "lidarrJellyfin",
    preferredStreamingSource: "youtube",
    overridePlaylistTrackUrls: false,
    streamingFallbackEnabled: true,
    streamingFallbackDelayMs: 1500,
    streamingFallbackSources: ["youtube", "soundcloud", "bandcamp"],
    artistBiographySourceOrder: [...DEFAULT_BIOGRAPHY_ORDER],
    artistImageSourceOrder: [...DEFAULT_IMAGE_ORDER],
    bandcampFallbackEnabled: true,
    monochromeLosslessEnabled: false,
    streamingQuality: "best",
    streamingQualityMobile: null,
    streamingQualityFallback: "allowLower",
    hiResCap: "none",
    backgroundSourcePreparation: true,
    albumYoutubeMusicLinking: true,
    preferLibraryCopy: true,
    libraryCopyQuality: "any",
    downloadFallbackEnabled: false,
    downloadFallbackSources: [...defaultDownloadFallbackSources],
    downloadFallbackAllowLossy: false,
    soulseekWaitForSource: false, autoPickDownloadSource: false,
    soulseekLosslessUpgrades: false,
    playlistMirroringEnabled: true,
    playlistFolderId: "",
    compactPlaybackBar: true,
    ytDlpPath: "yt-dlp",
    ffmpegPath: "ffmpeg",
    ffprobePath: "ffprobe",
    jsRuntimePath: "node",
  });
  let lyricsTranslationLanguage = $state("en");
  async function changeLyricsTranslationLanguage(language:string) {const status=await call<{settings:Record<string,unknown>&{lyricsTranslation:Record<string,unknown>}}>("get_connections");await call("save_connections",{update:{settings:{...status.settings,lyricsTranslation:{...status.settings.lyricsTranslation,targetLanguage:language}}}});lyricsTranslationLanguage=language;}
  let lyricsTranslationEnabled = $state(false);
  let lyricsTranslationCredentialPresent = $state(false);
  let contextLookupConfigured = $state(false);
  let contextLookupRevision = $state(0);
  function currentDetectionPositionSeconds() {
    return (playingTrack?.playbackRange)
      ? chapterAbsolutePosition(playingTrack,position)
      : position;
  }
  function currentVisibleLyricsTrack() {
    const detected=(currentLyricsTrack?.provenance as {activeLyricsDetection?:{detectedAtSeconds:number}}|undefined)?.activeLyricsDetection;
    const owner=currentPlayingTrackDetectionOwner(), view=playingTrackDetectionView;
    const observation=detected && owner && view?.enabled && samePlayingTrackDetectionOwner(owner,playingTrackDetectionOwner)
      ? activeDetectedTrack(view.observations,currentDetectionPositionSeconds()) : null;
    const detection=observation && detected && observation.detectedAtSeconds===detected.detectedAtSeconds && view?.resourceKey
      ? {...owner!,resourceKey:view.resourceKey,detectedAtSeconds:observation.detectedAtSeconds} : undefined;
    return makeVisibleLyricsTrack(currentLyricsTrack,detection);
  }
  async function translateCurrentTrackLyrics(sourceHash: string, lines: LyricsSourceLine[], progress?: TranslationProgress, signal?:AbortSignal, options?:{useFallback?:boolean}): Promise<LyricsTranslationResult> {
    const visibleTrack=currentVisibleLyricsTrack();
    return translateLyricsInChunks(sourceHash,lines,(lineStart,lineEnd)=>call<LyricsTranslationResult>("translate_current_track_lyrics",{sourceHash,visibleTrack,lines,lineStart,lineEnd,useFallback:options?.useFallback}),progress,signal);
  }
  let systemLight = $state(false);
  // Follow the downloads running on the server (web UI and remote mode) so their import status is not missed while no panel is open.
  // Phone: fetch the other pages' code while idle, so the first visit to Search, Library or Radio does not wait on a chunk.
  onMount(() => {
    if (!isPhone()) return;
    const warm = () => { for (const load of [loadSearchPanel, loadLibraryBrowser, loadRadioView, loadArtistPage, loadDirectoryBrowser, loadNowPlayingView]) void load().catch(() => undefined); };
    const idle = (window as unknown as { requestIdleCallback?: (callback: () => void, options?: { timeout: number }) => number }).requestIdleCallback;
    const handle = idle ? idle(warm, { timeout: 4000 }) : window.setTimeout(warm, 2500);
    return () => { if (!idle) clearTimeout(handle); };
  });
  onMount(() => capabilities().tauri && !serverClient() ? downloadLink.start() : undefined);
  onMount(() => (serverClient() ? (void loadServerName(), serverDownloads.start()) : undefined));
  async function saveAutoPickDownloadSource(value: boolean) {
    settings.autoPickDownloadSource = value;
    const http = serverClient();
    if (!http) return saveSettingsFields(["autoPickDownloadSource"], "Download source picking saved.");
    await run(async () => {
      await http.callTool("update_settings", { settings: { autoPickDownloadSource: value } });
      setNotice("Download source picking saved.");
    });
  }
  onMount(()=>{if(typeof window.matchMedia!=="function")return;const query=window.matchMedia("(prefers-color-scheme: light)");const update=()=>systemLight=query.matches;update();query.addEventListener("change",update);return()=>query.removeEventListener("change",update);});
  $effect(() => { const light = settings.theme === "light" || settings.theme === "system" && systemLight; setAndroidDisplay("setBarsLight", light); });
  function handleDesktopExternalAnchor(event: MouseEvent) {
    if (!desktop() || event.defaultPrevented) return;
    if (event.type === "click" && event.button !== 0) return;
    if (event.type === "auxclick" && event.button !== 1) return;
    const target = event.target;
    if (!(target instanceof Element)) return;
    const anchor = target.closest<HTMLAnchorElement>("a[href]");
    if (!anchor || anchor.target.toLowerCase() !== "_blank" || anchor.hasAttribute("download") || anchor.onclick) return;
    let url: URL;
    try { url = new URL(anchor.href); } catch { event.preventDefault(); return; }
    if (!["http:", "https:"].includes(url.protocol) || !url.hostname || url.username || url.password) {
      event.preventDefault();
      return;
    }
    event.preventDefault();
    void run(() => call("open_external_url", { url: url.href }));
  }
  onMount(() => {
    document.addEventListener("click", handleDesktopExternalAnchor);
    document.addEventListener("auxclick", handleDesktopExternalAnchor);
    return () => {
      document.removeEventListener("click", handleDesktopExternalAnchor);
      document.removeEventListener("auxclick", handleDesktopExternalAnchor);
    };
  });
  let settingsCategory = $state<SettingsCategory>("general");
  /** Phone Settings: true shows the category list; opening a category (tap, search, deep link) sets it false and Back returns to the list. */
  let settingsHome = $state(true);
  $effect(() => { if (view !== "settings") settingsHome = true; });
  /** Paired device count for the Connections summary on the Settings home list. */
  let settingsDeviceCount = $state<number | null>(null);
  $effect(() => {
    if (view !== "settings" || !(phone ? settingsHome : true)) return;
    let current = true;
    void call<{ peers?: unknown[] } | null>("get_device_sync_status").then(status => { if (current && Array.isArray(status?.peers)) settingsDeviceCount = status.peers.length; }).catch(() => {});
    return () => { current = false; };
  });
  /** Phone Settings: the Tab bar editor is its own page, opened from a row. */
  let phoneTabPage = $state(false);
  /** Another device's sections and names arrive through sync: read them again whenever the playlists page opens. */
  $effect(() => { if (phone && phoneRoot === "playlists") void refreshPlaylistOrganization(); });
  // Wide layouts: list pages dock their search field in this header's slot (lib/header-dock.svelte.ts).
  $effect(() => { headerDock.host = !phone; return () => { headerDock.host = false; }; });
  $effect(() => { if (view !== "settings" || settingsCategory !== "general") phoneTabPage = false; });
  let connectionsVisited = $state(false);
  let sharingSettingsOpen = $state(false);
  let subsonicStatus = $state<SubsonicStatus | null>(null);
  let jellyfinStatus = $state<SubsonicStatus | null>(null);
  let jellyfinStatusRevision = 0;
  function mediaServerStatus(provider: "subsonic" | "jellyfin") { return provider === "jellyfin" ? jellyfinStatus : subsonicStatus; }
  let savedMediaServerRows = $state({ jellyfin: false, subsonic: false });
  const libraryServers = $derived({
    jellyfin: jellyfinStatus?.visible === true || (!jellyfinStatus?.endpoint && savedMediaServerRows.jellyfin),
    subsonic: subsonicStatus?.visible === true || (!subsonicStatus?.endpoint && savedMediaServerRows.subsonic),
  });
  let subsonicStatusRevision = 0;
  function setMediaServerStatus(provider: "subsonic" | "jellyfin", status: SubsonicStatus) {
    if (!status || typeof status.visible !== "boolean") return;
    const refreshLibrary = status.visible || mediaServerStatus(provider)?.visible;
    if (provider === "jellyfin") { jellyfinStatusRevision++; jellyfinStatus = status; }
    else { subsonicStatusRevision++; subsonicStatus = status; }
    if (!status.visible && mediaServerScope === provider) {
      libraryBrowser = initialLibraryBrowserState();
    }
    if (!status.visible && (status.endpoint || !savedMediaServerRows[provider])) {
      if (librarySource === provider) librarySource = "all";
      else if (librarySource.split(",").includes(provider)) librarySource = librarySource.split(",").filter(source => source !== provider).join(",");
      const currentSource = libraryBrowser.entitySource;
      if (currentSource.split(",").includes(provider)) {
        const remaining = currentSource.split(",").filter(source => source !== provider).join(",");
        libraryBrowser = { ...libraryBrowser, entitySource: remaining === "saved" ? "__saved__" : remaining, scroll: 0, loadedCount: 200 };
      }
    }
    if (refreshLibrary) {
      window.dispatchEvent(new Event("library-changed"));
      if (view === "library" && !libraryBrowser.entity && libraryBrowser.tab === "tracks") {
        requestLocalPrefixRefresh(undefined, true);
      }
    }
  }
  async function acceptMediaServerStatus(provider: "subsonic" | "jellyfin", status: SubsonicStatus) {
    setMediaServerStatus(provider, status);
    if (!status?.refreshAfterLogin && !status?.snapshotStale) return;
    const revision = () => provider === "jellyfin" ? jellyfinStatusRevision : subsonicStatusRevision;
    const refreshRevision = revision();
    try {
      const refreshed = await call<SubsonicStatus>(`refresh_${provider}`);
      if (revision() === refreshRevision) setMediaServerStatus(provider, refreshed);
    } catch {
      if (revision() === refreshRevision) setMediaServerStatus(provider, { ...status,
        warning: status.trackCount
          ? "The catalog could not be refreshed. The saved catalog is still available. Use Refresh catalog to retry."
          : "Connected. The catalog could not be loaded. Use Refresh catalog to retry." });
    }
  }
  function loadMediaServerConnection(provider: "subsonic" | "jellyfin") {
    const revision = () => provider === "jellyfin" ? jellyfinStatusRevision : subsonicStatusRevision;
    const startupRevision = revision();
    void call<SubsonicStatus>(`get_${provider}_status`).then(status => {
      if (revision() === startupRevision) void acceptMediaServerStatus(provider, status);
    }).catch(() => {});
  }
  onMount(() => {
    if (!desktop() || capabilities().guest) return;
    loadMediaServerConnection("subsonic");
    loadMediaServerConnection("jellyfin");
  });
  async function refreshLibrarySourceChoice(provider: "subsonic" | "jellyfin") {
    const revision = () => provider === "jellyfin" ? jellyfinStatusRevision : subsonicStatusRevision;
    const initialRevision = revision();
    try {
      const fetched = await call<SubsonicStatus>(`get_${provider}_status`);
      const current = mediaServerStatus(provider);
      const status = revision() === initialRevision ? fetched : current;
      if (!status) return;
      if (!status.endpoint && !status.visible) {
        // Borrowed/synced listings can remain in the Library without a sign-in.
        const page = await call<LocalTrackPage<Track>>("list_tracks_page", { view: "library", provider, limit: 1, offset: 0 });
        if (mediaServerStatus(provider)?.endpoint || mediaServerStatus(provider)?.visible) return;
        savedMediaServerRows[provider] = page?.tracks?.some(track => track.provider === provider) === true;
      }
      if (!current || status.visible !== current.visible || status.endpoint !== current.endpoint) {
        if (revision() === initialRevision) setMediaServerStatus(provider, status);
      }
    } catch { /* Keep the last confirmed source availability. */ }
  }
  function refreshLibrarySourceChoices() {
    if (view !== "library" || !desktop() || capabilities().guest) return;
    void refreshLibrarySourceChoice("jellyfin");
    void refreshLibrarySourceChoice("subsonic");
  }
  $effect(() => {
    if (view !== "settings") {
      connectionsVisited = false;
      sharingSettingsOpen = false;
    }
    else if (settingsCategory === "connections") connectionsVisited = true;
  });
  type PlaylistPreferences = { favoritesPlaylistId: string; shortcuts: (string|null)[]; shortcutBindings?: string[] };
  let playlistPreferences = $state<PlaylistPreferences>({ favoritesPlaylistId:"", shortcuts:Array(9).fill(null) });
  let includeYtdlpSearchDefault = $state(false);
  let ytdlpSearchPreferenceReady = $state(false);
  let savedFavoriteIds = $state<Set<string> | null>(null);
  let pendingFavorites = $state(new Map<string, boolean>());
  const favoriteTrackIds = $derived.by(() => {
    const ids = new Set(savedFavoriteIds);
    for (const [id, value] of pendingFavorites) {
      if (value) ids.add(id);
      else ids.delete(id);
    }
    return [...ids];
  });
  let favoriteWriteRevision = 0;
  let favoriteReadRequest = 0;
  function isFavorite(track: Track) {
    return pendingFavorites.get(track.id) ?? savedFavoriteIds?.has(track.id) ?? track.favorite;
  }
  setContext<FavoriteMembership>(FAVORITE_MEMBERSHIP, isFavorite);
  // Phone landscape Now Playing: the seek bar stays beside the controls (compact) or spans the screen bottom (full width). Device-local.
  const landscapeSeekKey = "burrata.landscape-seek.v1";
  type LandscapeSeek = "compact" | "bottom" | "top";
  let landscapeSeek = $state<LandscapeSeek>((() => { try { const saved = localStorage.getItem(landscapeSeekKey); return saved === "top" ? "top" : saved === "full" || saved === "bottom" ? "bottom" : "compact"; } catch { return "compact"; } })());
  let npBackground = $state<import("./lib/np-appearance").ArtworkBackground>(loadNpAppearance(localStorage).background);
  let npArtworkStyle = $state<import("./lib/np-appearance").ArtworkStyle>(loadNpAppearance(localStorage).style);
  $effect(() => { try { localStorage.setItem(artworkBackgroundKey, npBackground); localStorage.setItem(artworkStyleKey, npArtworkStyle); } catch {} });
  let npSpinSpeed = $state<SpinSpeed>((() => { try { return parseSpinSpeed(localStorage.getItem(spinSpeedKey)); } catch { return "record"; } })());
  $effect(() => { try { localStorage.setItem(spinSpeedKey, npSpinSpeed); } catch {} });
  let npCoverTint = $state<CoverTintMode>(loadCoverTintMode());
  $effect(() => { try { localStorage.setItem(coverTintKey, npCoverTint); } catch {} });
  let npSpinMultiplier = $state<number>((() => { try { return parseSpinMultiplier(localStorage.getItem(spinMultiplierKey)); } catch { return 1; } })());
  $effect(() => { try { localStorage.setItem(spinMultiplierKey, String(npSpinMultiplier)); } catch {} });
  // Beat effects over the cover (per device): each Off (default) / Subtle / Strong; grid strip placement; manual latency offset.
  const readNpSetting = (key: string): string | null => { try { return localStorage.getItem(key); } catch { return null; } };
  let npBeatPulse = $state<BeatStrength>(parseBeatStrength(readNpSetting(beatEffectKey("pulse"))));
  let npBeatRing = $state<BeatStrength>(parseBeatStrength(readNpSetting(beatEffectKey("ring"))));
  // The beat grid REPLACES the playback bar in the artwork view (old strip setting migrates to on/off).
  let npGridBar = $state(migrateGridBar(readNpSetting));
  let npSlimSeek = $state(parseBoolSetting(readNpSetting(slimSeekKey), true));
  let npSnapBeat = $state(parseBoolSetting(readNpSetting(snapBeatKey), false));
  let npGridPlacement = $state<GridPlacement>(parseGridPlacement(readNpSetting("burrata.np-grid-placement.v1")));
  let npGridVertical = $state<GridVertical>(parseGridVertical(readNpSetting(gridVerticalKey)));
  $effect(() => { try { localStorage.setItem("burrata.np-grid-placement.v1", npGridPlacement); localStorage.setItem(gridVerticalKey, npGridVertical); } catch {} });
  let npSlimKeep = $state(parseBoolSetting(readNpSetting("burrata.np-slim-keep.v1"), true));
  let npRecordLabel = $state<"none" | "cover">(readNpSetting("burrata.np-record-label.v1") === "cover" ? "cover" : "none");
  $effect(() => { try { localStorage.setItem("burrata.np-slim-keep.v1", npSlimKeep ? "1" : "0"); localStorage.setItem("burrata.np-record-label.v1", npRecordLabel); } catch {} });
  let npGridZoom = $state<GridZoom>(parseGridZoom(readNpSetting(gridZoomKey)));
  $effect(() => { try { localStorage.setItem(gridBarKey, npGridBar ? "1" : "0"); localStorage.setItem(slimSeekKey, npSlimSeek ? "1" : "0"); localStorage.setItem(snapBeatKey, npSnapBeat ? "1" : "0"); localStorage.setItem(gridZoomKey, String(npGridZoom)); } catch {} });
  // Party screen = Now Playing + the party layer (QR, Up next, guests). Entering starts a party when none runs, shows Now Playing with the
  // party's own remembered look, and leaving restores the look the device had before.
  let partyPrevConfig: NpDisplayConfig | null = null;
  // Now Playing menu: lyrics translation on/off. On a phone the lyrics tab is opened first (the panel only exists there).
  async function toggleLyricsTranslation() {
    if (phone && !inlineLyrics) { selectPhonePanel("lyrics"); await tick(); await new Promise(resolve => setTimeout(resolve, 150)); }
    window.dispatchEvent(new CustomEvent("burrata:toggle-lyrics-translation"));
  }
  async function openPartyScreen() {
    if (capabilities().hostPlaybackEngine === false) { setNotice("Start a party on a device with playback."); return; }
    let running: boolean | null = null;
    try { running = Boolean((await partyTool<{ active?: boolean }>("get_party"))?.active); }
    catch {
      // A party is known to run (the share chip says so): open the layer, which reports a lost connection itself.
      if (sharing === "party") { kioskOpen = true; return; }
      // Sharing is off (or the host is unreachable): Settings explains what sharing exposes and turns it on, so start there.
      setNotice("Turn on sharing in Settings, then start a party.");
      openShareSettings();
      return;
    }
    if (running === false) {
      try { await partyTool("party_start", { startWith: "currentQueue" }); }
      catch (failure) { setNotice(`Could not start the party: ${errorText(failure, "try again")}`); return; }
    }
    kioskOpen = true;
  }
  $effect(() => {
    if (!kioskOpen) { if (partyPrevConfig) { applyNpConfig(partyPrevConfig); partyPrevConfig = null; } return; }
    untrack(() => {
      partyPrevConfig = npConfig;
      applyNpConfig(loadPartyDisplay(localStorage));
      if (playingTrack) { openPlayerPanel(null); showFullNowPlaying = true; }
    });
  });
  // An empty party screen opens before anything plays: when the first track starts, bring Now Playing up under the party layer.
  let kioskHadTrack = false;
  $effect(() => {
    const has = Boolean(playingTrack), was = kioskHadTrack;
    kioskHadTrack = has;
    if (!kioskOpen || !has || was) return;
    untrack(() => { if (!showFullNowPlaying) { openPlayerPanel(null); showFullNowPlaying = true; } });
  });
  $effect(() => { const config = npConfig; if (kioskOpen && partyPrevConfig) savePartyDisplay(localStorage, config); });
  const partyScreenAvailable = $derived(capabilities().tauri || (capabilities().web && !capabilities().guest));
  let npRevealed = $state(false);
  let npReveal: Reveal | null = null;
  $effect(() => {
    if (!npGridMode) { npRevealed = false; npReveal = null; return; }
    const blocked = () => {
      const active = document.activeElement;
      return npPointerDown || (active instanceof HTMLElement && /^(INPUT|TEXTAREA|SELECT)$/.test(active.tagName)) || phoneMoreOpen
        || Boolean(document.querySelector('dialog[open], [role="menu"], .player-overflow-menu, .phone-sheet, .phone-actions'));
    };
    const reveal = createReveal({ blocked, onChange: value => { npRevealed = value; } });
    npReveal = reveal;
    const move = (e: PointerEvent) => { if (e.pointerType !== "mouse") return; if (nearBottomEdge(e.clientY, innerHeight) || (npRevealed && innerHeight - e.clientY < 220)) reveal.poke(); };
    const focus = (e: FocusEvent) => { if (e.target instanceof Element && e.target.closest("footer.player")) reveal.poke(); };
    const touch = (e: Event) => { if (npRevealed && e.target instanceof Element && e.target.closest("footer.player, .phone-player-tabs")) reveal.poke(); };
    window.addEventListener("pointermove", move, { passive: true }); window.addEventListener("focusin", focus); window.addEventListener("pointerdown", touch, { passive: true });
    return () => { window.removeEventListener("pointermove", move); window.removeEventListener("focusin", focus); window.removeEventListener("pointerdown", touch); reveal.stop(); npReveal = null; npRevealed = false; };
  });
  let npBeatLatency = $state(parseBeatLatency(readNpSetting(beatLatencyKey)));
  $effect(() => { try { localStorage.setItem(beatEffectKey("pulse"), npBeatPulse); localStorage.setItem(beatEffectKey("ring"), npBeatRing); localStorage.setItem(beatLatencyKey, String(npBeatLatency)); } catch {} });
  // Output delay: one value per output device (system report, microphone measurement, manual fine adjustment)
  // that every visual following the audio uses: lyrics, beat views, waveform playhead, party screen.
  let outputDelay = $state<OutputDelayRecord | null>(null);
  let outputDelayBusy = $state(false);
  let outputDelayPending = $state<{ deviceKey: string; delayMs: number; confidence?: number; spreadMs?: number; method: MeasureMethod } | null>(null);
  let outputDelayError = $state("");
  const visualDelayMs = $derived((outputDelay ? recordDeviceDelayMs(outputDelay) : 0) + npBeatLatency);
  const nativeOutputDelay = () => nativeDelayOutput(capabilities());
  const outputDelayMeasureNote = $derived.by(() => {
    const caps = capabilities();
    if (caps.tauri || caps.remoteServer || (caps.embedded && nativeOutputDelay())) return "";
    if (location.protocol !== "https:") return INSECURE_MESSAGE;
    return outputDelay?.kind !== "web" || canMeasureWithMic() ? "" : INSECURE_MESSAGE;
  });
  /** Returns whether the current route was read; with `surface` a failure is shown to the user. */
  async function refreshOutputDelay(surface = false): Promise<boolean> {
    let record: OutputDelayRecord;
    try {
      if (nativeOutputDelay()) {
        const route = await androidOutputRoute();
        record = recordFromHost(await call("get_output_delay", route ? { deviceKey: route.key } : {}));
        // Android: the system names the route (speaker, wired, Bluetooth) and reports its delay.
        if (route) { record.deviceKey = route.key; record.label = route.label; record.kind = route.kind; record.systemDelayMs = route.latencyMs; }
        // The host cannot always see the output (Android, Windows, macOS): the webview's own audio stack can.
        if (record.systemDelayMs == null && (capabilities().tauri || capabilities().embedded || capabilities().remoteServer && capabilities().browserAudio)) record.systemDelayMs = webSystemDelayMs(webAudioContext());
      } else {
        record = loadWebRecord(localStorage, webDeviceKey(activeWebAudio()?.sinkId), "This browser", webSystemDelayMs(webAudioContext()));
      }
    } catch (error) { if (surface) outputDelayError = humanMessage(error instanceof Error ? error.message : String(error)); return false; }
    const changed = !outputDelay || outputDelay.deviceKey !== record.deviceKey;
    outputDelay = record;
    if (changed) {
      let manual = record.manualAdjustMs;
      try {
        // The earlier single "Beat latency offset" becomes the first output's fine adjustment, once.
        if (manual === 0 && !localStorage.getItem("burrata.output-delay-migrated.v1")) {
          manual = clampManual(npBeatLatency);
          localStorage.setItem("burrata.output-delay-migrated.v1", "1");
          if (manual !== 0) record.manualAdjustMs = manual;
        }
      } catch {}
      npBeatLatency = manual;
      if (manual !== record.manualAdjustMs || manual !== 0) void persistOutputDelay({ manualAdjustMs: manual });
    }
    return true;
  }
  async function persistOutputDelay(patch: { manualAdjustMs?: number; measuredDelayMs?: number | null; method?: MeasureMethod; reset?: boolean }) {
    const current = outputDelay;
    if (!current) return;
    try {
      if (nativeOutputDelay()) {
        const saved = recordFromHost(await call("set_output_delay", { deviceKey: current.deviceKey, ...patch }));
        outputDelay = { ...saved, systemDelayMs: saved.systemDelayMs ?? current.systemDelayMs };
      } else {
        const next: OutputDelayRecord = { ...current };
        if (patch.reset) { next.measuredDelayMs = null; next.measuredAt = null; next.manualAdjustMs = 0; }
        if (patch.manualAdjustMs !== undefined) next.manualAdjustMs = clampManual(patch.manualAdjustMs);
        if (patch.measuredDelayMs !== undefined) { next.measuredDelayMs = patch.measuredDelayMs; next.measuredAt = patch.measuredDelayMs == null ? null : Date.now(); next.measuredMethod = patch.measuredDelayMs == null ? null : patch.method ?? "mic"; }
        saveWebRecord(localStorage, next);
        outputDelay = next;
      }
    } catch (error) { outputDelayError = humanMessage(error instanceof Error ? error.message : String(error)); }
  }
  $effect(() => {
    const manual = npBeatLatency;
    if (!outputDelay || outputDelay.manualAdjustMs === manual) return;
    const timer = setTimeout(() => void persistOutputDelay({ manualAdjustMs: manual }), 300);
    return () => clearTimeout(timer);
  });
  $effect(() => {
    if (!playingTrack) return;
    // untrack: outside the native app refresh runs synchronously and reads/writes outputDelay, which would re-trigger this effect forever.
    untrack(() => { void refreshOutputDelay(); });
    const timer = setInterval(() => { if (!document.hidden) void refreshOutputDelay(); }, 15000);
    return () => clearInterval(timer);
  });
  async function measureOutputDelayNow(method: "signal" | "music") {
    outputDelayBusy = true; outputDelayError = ""; outputDelayPending = null;
    try {
      if (!(await refreshOutputDelay(true))) return;
      const measuredKey = outputDelay?.deviceKey ?? "";
      if (nativeOutputDelay()) {
        if (!(await ensureAndroidMic())) { outputDelayError = "Microphone access was not allowed — use the slider"; return; }
        const result = await call<{ delayMs: number; confidence: number }>("measure_output_delay", { method });
        outputDelayPending = { deviceKey: measuredKey, delayMs: result.delayMs, confidence: result.confidence, method: "mic" };
      } else {
        const audio = activeWebAudio();
        if (!audio) { outputDelayError = "Play some music in this browser, then measure"; return; }
        const result = await measureInBrowser(audio, method, () => !paused && activeWebAudio() === audio);
        if (result.ok) outputDelayPending = { deviceKey: measuredKey, delayMs: Math.round(result.delayMs), confidence: result.confidence, method: "mic" };
        else outputDelayError = result.message;
      }
    } catch (error) {
      const text = error instanceof Error ? error.message : String(error);
      outputDelayError = /denied|NotAllowed|Permission/i.test(text) ? "Microphone access was not allowed — use the slider" : humanMessage(text);
    } finally { outputDelayBusy = false; }
  }
  async function acceptOutputDelay() {
    const pending = outputDelayPending;
    outputDelayPending = null;
    if (!pending) return;
    const refreshed = await refreshOutputDelay(true);
    // The route may have changed (or be unknown) since the measurement: never store it against a different or unidentified output.
    const blocked = acceptBlockReason(pending.deviceKey, refreshed, outputDelay?.deviceKey);
    if (blocked) { outputDelayError = blocked; return; }
    await persistOutputDelay({ measuredDelayMs: pending.delayMs, method: pending.method });
  }

  // Tap to the beat / Tap to clicks: no microphone; works on plain HTTP, phones and guests.
  const tapClock = new PositionClock();
  $effect(() => { tapClock.update(playerPosition, performance.now(), !paused && !bufferingAudio); });
  const tapGrid = $derived.by(() => parseBeatGrid((expandedPlayingTrack ?? playingTrack)?.provenance));
  const tapBeatNote = $derived.by(() => !playingTrack ? "Play a song first." : paused ? "Start the song first." : !tapGrid || tapGrid.confidence < 0.5 ? "This song has no confident beat grid; use Tap to clicks." : "");
  let tapSession = $state<{ mode: "beat" | "clicks"; count: number; waiting: boolean; error: string } | null>(null);
  let tapTimes: number[] = [], tapNearest: ((t: number) => number) | null = null, tapPeriod = 500, tapPrior = 0, tapStopClicks: (() => void) | null = null, tapResume = false, tapFirstAt = 0, tapDeviceKey = "";
  function tapNow() { return tapSession?.mode === "beat" ? tapClock.at(performance.now()) * 1000 : performance.now(); }
  function endTap(resume = true) {
    tapStopClicks?.(); tapStopClicks = null; tapSession = null; tapNearest = null;
    if (tapResume && resume) { tapResume = false; void nativeCommand({ action: "resume" }); }
  }
  function finishTap() {
    const session = tapSession; const nearest = tapNearest;
    if (!session || !nearest) return;
    const result = estimateTapDelay(tapTimes, nearest, tapPeriod, tapPrior);
    if (!result.ok) { tapTimes = []; tapSession = { ...session, count: 0, error: result.message, waiting: false }; if (session.mode === "clicks") endTap(); return; }
    const method: MeasureMethod = session.mode === "beat" ? "tap-beat" : "tap-clicks";
    endTap();
    outputDelayPending = { deviceKey: tapDeviceKey, delayMs: result.delayMs, spreadMs: result.spreadMs, method };
  }
  function onTapPressed() {
    const session = tapSession;
    if (!session || session.waiting) return;
    const t = tapNow();
    if (session.mode === "clicks" && t < tapFirstAt - 400) return;
    tapTimes.push(t);
    tapSession = { ...session, count: tapTimes.length, error: "" };
    if (session.mode === "beat" && tapTimes.length >= TAPS_WANTED) finishTap();
  }
  function startTapBeat() {
    const grid = tapGrid;
    if (!grid || tapBeatNote) return;
    outputDelayError = ""; outputDelayPending = null; tapTimes = []; tapDeviceKey = outputDelay?.deviceKey ?? "";
    tapNearest = (t) => gridBeatTimeMs(grid, Math.round(gridBeatPosition(grid, t)));
    tapPeriod = 60000 / grid.bpm; tapPrior = outputDelay ? recordDeviceDelayMs(outputDelay) : 0; tapResume = false;
    tapSession = { mode: "beat", count: 0, waiting: false, error: "" };
  }
  async function startTapClicks() {
    const ctx = webAudioContext();
    if (!ctx) { outputDelayError = "This browser cannot play the clicks — use the slider"; return; }
    outputDelayError = ""; outputDelayPending = null; tapTimes = []; tapDeviceKey = outputDelay?.deviceKey ?? "";
    tapResume = !paused;
    if (tapResume) await nativeCommand({ action: "pause" });
    try { await ctx.resume(); } catch {}
    const clicks = playClickTrack(ctx);
    tapNearest = periodicBeats(clicks.startMs, CLICK_PERIOD_MS); tapPeriod = CLICK_PERIOD_MS;
    tapPrior = outputDelay ? recordDeviceDelayMs(outputDelay) : 0; tapFirstAt = clicks.startMs + tapPrior;
    tapStopClicks = clicks.stop;
    tapSession = { mode: "clicks", count: 0, waiting: true, error: "" };
    setTimeout(() => { if (tapSession?.mode === "clicks") tapSession = { ...tapSession, waiting: false }; }, Math.max(0, clicks.startMs + tapPrior - 400 - performance.now()));
    void clicks.done.then(() => setTimeout(() => { if (tapSession?.mode === "clicks") finishTap(); }, tapPrior + 800));
  }
  const outputDelayControlProps = $derived({
    record: outputDelay, busy: outputDelayBusy, pending: outputDelayPending, error: outputDelayError, measureNote: outputDelayMeasureNote, tapBeatNote, onTapBeat: startTapBeat, onTapClicks: () => void startTapClicks(),
    onMeasure: (method: "signal" | "music") => void measureOutputDelayNow(method), onAccept: () => void acceptOutputDelay(), onDiscard: () => { outputDelayPending = null; },
    onReset: () => { outputDelayError = ""; npBeatLatency = 0; void persistOutputDelay({ reset: true }); },
  });
  let liveBpmReceivedAt = 0;
  let npMovement = $state<BackgroundMovement>((() => { try { return parseBackgroundMovement(localStorage.getItem(backgroundMovementKey)); } catch { return "drift"; } })());
  $effect(() => { try { localStorage.setItem(backgroundMovementKey, npMovement); } catch {} });
  let npHideControls = $state((() => { try { return parseHideControls(localStorage.getItem(hideControlsKey)); } catch { return true; } })());
  $effect(() => { try { localStorage.setItem(hideControlsKey, npHideControls ? "1" : "0"); } catch {} });
  /** Controls fade out after ~3 s without input in the artwork view; any pointer, touch, key or focus brings them back. */
  let npControlsHidden = $state(false);
  let npPointerDown = false;
  let npIdleHide: IdleHide | null = null;
  $effect(() => {
    if (!showFullNowPlaying || !npHideControls || npGridMode) { npControlsHidden = false; return; }
    const blocked = () => {
      const active = document.activeElement;
      return paused || npPointerDown || showQueue || showPlayingInfo || inlineLyrics || phoneMoreOpen
        || (active instanceof HTMLElement && /^(INPUT|TEXTAREA|SELECT)$/.test(active.tagName))
        || Boolean(document.querySelector('dialog[open], [role="menu"], .player-overflow-menu, .phone-sheet, .phone-actions'));
    };
    const idle: IdleHide = createIdleHide({ blocked, onChange: hidden => { npControlsHidden = hidden; } });
    npIdleHide = idle;
    const poke = () => idle.poke();
    const down = () => { npPointerDown = true; idle.poke(); };
    const up = () => { npPointerDown = false; idle.poke(); };
    const events = ["pointermove", "keydown", "focusin", "touchstart", "wheel"] as const;
    for (const name of events) window.addEventListener(name, poke, { passive: true });
    window.addEventListener("pointerdown", down, { passive: true }); window.addEventListener("pointerup", up, { passive: true }); window.addEventListener("pointercancel", up, { passive: true });
    return () => {
      for (const name of events) window.removeEventListener(name, poke);
      window.removeEventListener("pointerdown", down); window.removeEventListener("pointerup", up); window.removeEventListener("pointercancel", up);
      npPointerDown = false; idle.stop(); npIdleHide = null;
    };
  });
  let npSideLyrics = $state((() => { try { return parseSideBySide(localStorage.getItem(sideBySideKey)); } catch { return false; } })());
  $effect(() => { try { localStorage.setItem(sideBySideKey, npSideLyrics ? "1" : "0"); } catch {} });
  // Display menu: one config over the separate settings above; presets are saved in the synced setting npDisplayPresets, the active one per device.
  const npConfig = $derived<NpDisplayConfig>({ background: npBackground, movement: npMovement, style: npArtworkStyle, recordLabel: npRecordLabel, spinSpeed: npSpinSpeed, grid: npGridBar, gridPlacement: npGridPlacement, gridVertical: npGridVertical, pulse: npBeatPulse, ring: npBeatRing, sideBySide: npSideLyrics, slimKeep: npSlimKeep });
  function applyNpConfig(patch: Partial<NpDisplayConfig>) {
    if (patch.background !== undefined) npBackground = patch.background;
    if (patch.movement !== undefined) npMovement = patch.movement;
    if (patch.style !== undefined) npArtworkStyle = patch.style;
    if (patch.recordLabel !== undefined) npRecordLabel = patch.recordLabel;
    if (patch.spinSpeed !== undefined) npSpinSpeed = patch.spinSpeed;
    if (patch.grid !== undefined) npGridBar = patch.grid;
    if (patch.gridPlacement !== undefined) npGridPlacement = patch.gridPlacement;
    if (patch.gridVertical !== undefined) npGridVertical = patch.gridVertical;
    if (patch.pulse !== undefined) npBeatPulse = patch.pulse;
    if (patch.ring !== undefined) npBeatRing = patch.ring;
    if (patch.sideBySide !== undefined) npSideLyrics = patch.sideBySide;
    if (patch.slimKeep !== undefined) npSlimKeep = patch.slimKeep;
  }
  const npUserPresets = $derived(parseUserPresets(settings.npDisplayPresets));
  let npActivePreset = $state<string | null>(readNpSetting(activePresetKey));
  $effect(() => { try { if (npActivePreset) localStorage.setItem(activePresetKey, npActivePreset); else localStorage.removeItem(activePresetKey); } catch {} });
  const npActiveId = $derived(matchingPresetId(npConfig, npUserPresets, npActivePreset));
  /** Library and verified whole-track grids take precedence over a provisional grid and live tempo. */
  type AheadPreview = Pick<WholeTrackAnalysisDto, "beatGrid"> & { bins: WaveformSnapshot["bins"]; complete: boolean };
  let aheadPreview = $state.raw<{ owner: string; data: AheadPreview } | null>(null);
  const currentAhead = $derived.by(() => aheadPreview?.owner === cachedStreamAnalysisCurrentOwnerKey ? aheadPreview.data : null);
  const npBeatGrid = $derived.by(() => {
    if (!playingTrack) return { track: null as Track | null, origin: null as "library" | "stream" | null };
    const analysis = cachedStreamAnalysis && cachedStreamAnalysisOwnerKey === cachedStreamAnalysisCurrentOwnerKey ? cachedStreamAnalysis : null;
    return trackWithStreamGrid(expandedPlayingTrack ?? playingTrack, streamGridForPlayback(
      analysis, currentPlaybackAnalysisEstimate?.resource.kind === "stream" ? currentPlaybackAnalysisEstimate : null, currentAhead));
  });
  const npBeatInfo = $derived.by((): { kind: "grid" | "live" | "tempo" | "analyzing" | "none"; bpm?: number | null; origin?: "library" | "stream" } | null => {
    if (!playingTrack) return null;
    if (npBeatGrid.origin) return { kind: "grid", origin: npBeatGrid.origin };
    const est = liveBpmEstimate && liveBpmEstimate.trackId === playingTrack.id ? liveBpmEstimate : null;
    if (est) return { kind: liveBeatFrom(est, 0) ? "live" : "tempo", bpm: est.bpm };
    return { kind: settings.liveBpmEnabled === true ? "analyzing" : "none" };
  });
  const sideBySideCapable = $derived.by(() => sideBySideActive(true, phone, screenWidth));
  let showDisplayMenu = $state(false);
  let showTimingMenu = $state(false);
  function openTimingMenu(rect?: DOMRect | null) { displayMenuAnchor = rect ? { left: rect.left, top: rect.top, right: rect.right, bottom: rect.bottom, width: rect.width, height: rect.height } : null; showTimingMenu = true; }
  let displayMenuAnchor = $state<{ left: number; top: number; right: number; bottom: number; width: number; height: number } | null>(null);
  function openDisplayMenu(rect?: DOMRect | null) { displayMenuAnchor = rect ? { left: rect.left, top: rect.top, right: rect.right, bottom: rect.bottom, width: rect.width, height: rect.height } : null; showDisplayMenu = true; }
  function applyNpPreset(id: string) { const preset = findPreset(npUserPresets, id); if (!preset) return; applyNpConfig(preset.config); npActivePreset = preset.id; }
  async function saveNpPresets(next: ReturnType<typeof parseUserPresets>, message: string) {
    settings = { ...settings, npDisplayPresets: serializeUserPresets(next) };
    await saveSettingsFields(["npDisplayPresets"], message);
  }
  function saveCurrentNpPreset(name: string) { const { presets, saved } = saveNpPreset(npUserPresets, name, npConfig); npActivePreset = saved.id; void saveNpPresets(presets, `Preset “${saved.name}” saved`); }
  function renameCurrentNpPreset(id: string, name: string) { void saveNpPresets(renameNpPreset(npUserPresets, id, name), "Preset renamed"); }
  function deleteCurrentNpPreset(id: string) { if (npActivePreset === id) npActivePreset = null; void saveNpPresets(deleteNpPreset(npUserPresets, id), "Preset deleted"); }
  function openNowPlayingSettings() { showFullNowPlaying = false; void (phone ? phoneSettings("playback") : navigate("settings").then(() => openSettingsCategory("playback"))); }
  const landscapeSeekFull = $derived(landscapeSeek !== "compact");
  $effect(() => { try { localStorage.setItem(landscapeSeekKey, landscapeSeek); } catch {} });
  let bookmarksDialogTrack = $state<Track | null>(null);
  setContext<TrackBookmarksContext>(TRACK_BOOKMARKS, {
    count: async track => {
      const page = await call<TrackBookmark[] | { items: TrackBookmark[] }>("list_track_bookmarks", { track });
      return (Array.isArray(page) ? page : page?.items ?? []).length;
    },
    open: track => { bookmarksDialogTrack = track; },
  });
  // "Tracks in this set": chapters (queue/imported candidates) merged with saved detections, shared by every track list.
  const setEntryMemo = new Map<string, { chapters: unknown; observations: unknown; entries: readonly SetEntry[] }>();
  function setEntriesFor(track: Track): readonly SetEntry[] {
    const chapters = (candidateForQueue(track)?.chapters ?? (track.id === playingTrack?.id ? playingCandidate?.chapters : null)) ?? undefined;
    const observations = detectionsByTrack[track.id];
    if (!chapters?.length && !observations?.length) return NO_SET_ENTRIES;
    const memo = setEntryMemo.get(track.id);
    if (memo && memo.chapters === chapters && memo.observations === observations) return memo.entries;
    const entries = mergeSetEntries(chapters ?? [], observations ?? []);
    if (setEntryMemo.size > 256) setEntryMemo.delete(setEntryMemo.keys().next().value!);
    setEntryMemo.set(track.id, { chapters, observations, entries });
    return entries;
  }
  function playSetEntry(parent: Track, entry: SetEntry) {
    const candidate = candidateForQueue(parent);
    if (entry.chapter && candidate) { playChapter(parent, candidate, entry.chapter); return; }
    void (async () => {
      if (parent.id !== playingTrack?.id) await startPreview(parent, false, false);
      if (playingTrack?.id === parent.id) seekChapter(entry.seconds);
    })();
  }
  setContext<SetTracksContext>(SET_TRACKS, {
    entries: setEntriesFor,
    request: track => { if (desktop() && isSetLike(track)) loadSavedTrackDetections(track); },
    play: playSetEntry,
  });
  setContext<TrackMenuDefaults>(TRACK_MENU_DEFAULTS, {
    play: track => void startPreview(track, false, false),
    playlist: track => void addArtistTrack(track),
    details: track => openPlayerPanel("info", track),
    artist: track => void discoverArtist(track),
    album: track => trackAlbumTarget(track) ? () => void openTrackAlbum(track) : undefined,
    favorite: track => void favorite(track),
    download: track => void openDownloadChooser(track, undefined, undefined, currentSavedPlaylistContext()),
    radio: track => void startSongRadio(track),
    searchYouTube: track => void openRegularYouTubeSearch(youtubeSearchText(track.title, track.artist, track.version)),
    note: track => openNoteEditor({ track, playlistId: null, position: null }),
    next: track => queueArtistTracks([track], "next"),
    queue: track => queueArtistTracks([track], "append"),
  });
  let shortcutSlot = $state<number|null>(null);
  let persistedMusicDirectory = $state("");
  let automationPermissions = $state({ control: true, manage: false, uiControl: false });
  let playerHeight = $state(96);
  let playerWidth = $state(0);
  const playbarLayout = $derived(playbarTier(playerWidth));
  const barShows = (control: Parameters<typeof playbarInline>[1]) => phoneNowPlaying ? phoneNowPlayingInline.has(control) : playbarInline(playbarLayout, control);
  const playbarOverflowItems = $derived.by<OverflowItem[]>(() => {
    const t = playbarLayout, items: OverflowItem[] = [];
    const add = (control: Parameters<typeof playbarInline>[1], item: OverflowItem) => { if (!barShows(control)) items.push(item); };
    add("shuffle", { id: "shuffle", icon: "⤨", label: shuffleEnabled ? "Shuffle: on" : "Shuffle: off", pressed: shuffleEnabled, keepOpen: true, onSelect: toggleShuffle });
    add("autoplayRadio", { id: "autoplayRadio", icon: "∞", label: "Autoplay radio after queue", pressed: autoQueueRadio, keepOpen: true, onSelect: () => { autoQueueRadio = !autoQueueRadio; } });
    add("previous", { id: "previous", icon: "⏮", label: "Previous recording", onSelect: () => { void advanceQueue(-1); } });
    add("repeat", { id: "repeat", icon: "↻", label: `Repeat: ${repeatMode}`, pressed: repeatMode !== "off", keepOpen: true, onSelect: cycleRepeat });
    if (!liveRadioPlayback) add("waveform", { id: "waveform", icon: "〰", label: "Waveform seek bar", pressed: waveformEnabled, disabled: !playingTrack, keepOpen: true, onSelect: toggleWaveformSeek });
    add("fullscreen", phone && showFullNowPlaying
      // Now Playing is already full screen on a phone: this action enters the immersive artwork view instead of closing it.
      ? { id: "fullscreen", icon: "⤢", label: immersedNowPlaying ? "Exit full-screen artwork" : "Full-screen artwork", pressed: immersedNowPlaying, disabled: !playingTrack, onSelect: () => { openPlayerPanel(null); void toggleImmersiveNowPlaying(); } }
      : { id: "fullscreen", icon: "⤢", label: "Full-screen Now Playing", pressed: showFullNowPlaying, disabled: !playingTrack, onSelect: () => { const open = !showFullNowPlaying; openPlayerPanel(null); showFullNowPlaying = open; } });
    if (!capabilities().guest) add("heart", { id: "heart", icon: "♡", label: playbackActionTrack?.favorite ? "Remove playing track from favorites" : "Add playing track to favorites", pressed: playbackActionTrack?.favorite ?? false, disabled: !playbackActionTrack || Boolean(liveRadioPlayback && !currentRadioSong), keepOpen: true, onSelect: () => { const track = playbackActionTrack; if (track) void favorite(track); } });
    add("queue", { id: "queue", icon: "☰", label: "Queue and chapters", pressed: showQueue, onSelect: () => openPlayerPanel(showQueue ? null : "queue") });
    add("lyrics", { id: "lyrics", icon: "🎤", label: "Fullscreen lyrics", disabled: !playingTrack, onSelect: () => { showFullscreenLyrics = true; } });
    add("info", { id: "info", icon: "ⓘ", label: "Track info", disabled: !playingTrack, onSelect: () => openPlayerPanel("info") });
    if (webDevice.active && webDevice.allowed.saveToDevice && !inAndroidApp() && playingTrack && !playingRadioStation) { const id = playingTrack.id; items.push({ id: "downloadHere", icon: "↓", label: "Download to this device", onSelect: () => { void webDevice.downloadTrack(id); } }); }
    if (playingTrack && !liveRadioPlayback && !playingRadioStation && playingBookmarks.length) {
      const here = playerPosition;
      const previous = [...playingBookmarks].reverse().find(item => item.positionSeconds < here - 2);
      const next = playingBookmarks.find(item => item.positionSeconds > here + 0.5);
      items.push({ id: "previousBookmark", icon: "◂", label: "Previous bookmark", disabled: !previous, onSelect: () => { if (previous) void seekPlayer(previous.positionSeconds); } });
      items.push({ id: "nextBookmark", icon: "▸", label: "Next bookmark", disabled: !next, onSelect: () => { if (next) void seekPlayer(next.positionSeconds); } });
    }
    if (showFullNowPlaying && playingTrack && partyScreenAvailable) items.push({ id: "partyScreen", icon: "🎉", label: kioskOpen ? "Close party screen" : "Party screen", pressed: kioskOpen, onSelect: () => { if (kioskOpen) closeKiosk(); else void openPartyScreen(); } });
    if (showFullNowPlaying && playingTrack) items.push({ id: "translation", icon: "文", label: "Translate lyrics", onSelect: () => { void toggleLyricsTranslation(); } });
    if (showFullNowPlaying && playingTrack && !capabilities().guest) items.push({ id: "display", icon: "◐", label: "Display…", onSelect: () => openDisplayMenu(document.querySelector(".player-overflow-trigger")?.getBoundingClientRect() ?? null) });
    if (showFullNowPlaying && playingTrack && !capabilities().guest) items.push({ id: "timing", icon: "⏱", label: "Timing & controls…", onSelect: () => openTimingMenu(document.querySelector(".player-overflow-trigger")?.getBoundingClientRect() ?? null) });
    if (playingTrack && !liveRadioPlayback && !playingRadioStation && !capabilities().guest) items.push({ id: "addBookmark", icon: "🔖", label: "Add bookmark", onSelect: () => { void addPlayingBookmark(playerPosition); } });
    return items;
  });
  function readLayoutWidth(kind: "sidebar" | "info", fallback: number) {
    try {
      const width = Number(backupStartupReadStorage.getItem(`burrata.layout.${kind}.v1`));
      const [minimum, maximum] = kind === "sidebar" ? [160, 320] : [280, 420];
      return width >= minimum && width <= maximum ? width : fallback;
    } catch { return fallback; }
  }

  function readSidebarCollapsed(fallback: boolean) {
    try { return backupStartupReadStorage.getItem(SIDEBAR_COLLAPSED_KEY) === "true"; }
    catch { return fallback; }
  }

  let sidebarWidth = $state(readLayoutWidth("sidebar", 200));
  let infoPanelWidth = $state(readLayoutWidth("info", 340));
  let screenWidth = $state(1440);
  let sourceCapabilities = $state<Record<string, boolean>>({ soulseek: false, discogs: false });
  type SoulseekConnectionStatus = {
    settings?: { slskd?: { enabled?: boolean; baseUrl?: string } };
    slskdCredential?: { present?: boolean };
  };
  function isSoulseekConfigured(status: SoulseekConnectionStatus | null | undefined) {
    const config = status?.settings?.slskd;
    if (!config?.enabled || status?.slskdCredential?.present !== true || !config.baseUrl?.trim()) return false;
    try {
      const url = new URL(config.baseUrl.trim());
      return (url.protocol === "http:" || url.protocol === "https:") &&
        Boolean(url.hostname) && !url.username && !url.password && !url.search && !url.hash;
    } catch {
      return false;
    }
  }
  function updateSoulseekConfiguration(status: SoulseekConnectionStatus) {
    soulseekConfigured = isSoulseekConfigured(status);
    if (!soulseekConfigured) showSavedSoulseekSearches = false;
  }
  let availableSources = $state<{id:string;name:string;kinds?:string[];enabled?:boolean;detail?:string;playbackEnabled?:boolean}[]>([]);
  const bandcampDownloadsAvailable = $derived.by(() => {
    const bandcamp = availableSources.find(source => source.id === "bandcamp");
    return bandcamp?.enabled !== false && bandcamp?.playbackEnabled !== false;
  });
  const downloadSourceOptions = $derived([
    { id: "youtube", name: "YouTube" }, { id: "soundcloud", name: "SoundCloud" },
    ...(soulseekConfigured ? [{ id: "slskd", name: "Soulseek" }] : []),
    { id: "monochrome", name: "Monochrome" },
    ...(bandcampDownloadsAvailable ? [{ id: "bandcamp", name: "Bandcamp", note: "MP3 · 128 kbps stream" }] : []),
  ]);
  const visiblePreferredDownloadSource = $derived(
    !soulseekConfigured && settings.preferredDownloadSource === "slskd" ? "youtube" : preferredSource(settings),
  );
  let searchSourcesRevision = 0;
  async function refreshSearchSources(stillCurrent: () => boolean = () => true) {
    const revision = ++searchSourcesRevision;
    try {
      const sources = await call<typeof availableSources>("list_search_sources");
      if (revision === searchSourcesRevision && stillCurrent()) availableSources = sources;
    } catch { /* Retain the last known capabilities when discovery is unavailable. */ }
  }
  let queueCandidates = $state<Record<string, Candidate>>({});
  let autotagJobs = $state<AutotagJob[]>([]), autotagReviewId = $state<string | null>(null);
  let autotagSettings = $state({enabled:true,shazamFallback:true,fpcalcAvailable:false,songrecAvailable:false,acoustidConfigured:false});

  let sidebarCollapsed = $state(readSidebarCollapsed(false));
  const sidebarNarrow = $derived(screenWidth <= 900);
  const sidebarCompact = $derived(sidebarNarrow || sidebarCollapsed);

  function toggleSidebarCollapsed() {
    sidebarCollapsed = !sidebarCollapsed;
    try { localStorage.setItem(SIDEBAR_COLLAPSED_KEY, String(sidebarCollapsed)); } catch {}
  }

  function saveLayoutWidth(kind: "sidebar"|"info", width:number) {
    if (kind === "sidebar") sidebarWidth=Math.max(160,Math.min(320,width)); else infoPanelWidth=Math.max(280,Math.min(420,width));
    try {localStorage.setItem(`burrata.layout.${kind}.v1`,String(kind === "sidebar" ? sidebarWidth : infoPanelWidth));}catch{}
  }
  function resizeQueuePanel(event: PointerEvent) {
    if (event.button !== 0) return;
    event.preventDefault();
    const startX=event.clientX, startWidth=infoPanelWidth;
    const move=(next: PointerEvent)=>saveLayoutWidth("info",startWidth+startX-next.clientX);
    const end=()=>{window.removeEventListener("pointermove",move);window.removeEventListener("pointerup",end);window.removeEventListener("pointercancel",end);};
    window.addEventListener("pointermove",move);window.addEventListener("pointerup",end,{once:true});window.addEventListener("pointercancel",end,{once:true});
  }

  let latestSeekRequest = 0;
  function sendSeek(position: number) {
    cancelPendingArtistPlayback();
    const expectedEntryId = nativeSnapshot?.entryId ?? undefined;
    return nativeBridge.command({ action: "seek", position, expectedEntryId, ...playbackOperationTrace() });
  }
  async function seekPlayer(relative: number) {
    const request = ++latestSeekRequest;
    const owner = seekIdentity;
    try {
      await sendSeek(relative);
    } catch (failure) {
      if (request === latestSeekRequest && owner === seekIdentity) error = String(failure);
    }
  }
  function rememberQueueCandidate(parent:Track,candidate:Candidate) {queueCandidates={...queueCandidates,[parent.id]:candidate};}
  function playChapter(parent:Track,candidate:Candidate,chapter:Chapter) {
    rememberQueueCandidate(parent,candidate);const track=virtualChapterTrack(parent,candidate,chapter);
    if(track) void startPreview(track,false,false,[track],0);
  }
  function searchMoreInfo(track:Track,candidate:Candidate|null=null,chapterTitle?:string) {
    infoSearchTarget={track,candidate,chapterTitle};
  }
  async function openCatalogInfoSearch(value:string) {
    rememberRoute();
    infoSearchTarget=null;query=value;catalogSearchSource="musicbrainz";catalogSearchKind="all";catalogSearchRequest++;
    await navigate("search", false);
  }
  function openWebInfoSearch(value:string) {
    void call("open_external_url",{url:`https://www.google.com/search?q=${encodeURIComponent(value)}`});
  }
  function openInfoSource(url:string) {
    if(!/^https?:\/\//i.test(url))return;
    const track=infoSearchTarget?.track;
    if(track)void openTrackSource(track,url);
    else void call("open_external_url",{url});
  }
  async function queueChapter(parent:Track,candidate:Candidate,chapter:Chapter,mode:"next"|"append") {
    rememberQueueCandidate(parent,candidate);const track=virtualChapterTrack(parent,candidate,chapter);
    if(track) { try {const registered=desktop()?await call<Track>("register_chapter_track",{track}):track;queueArtistTracks([registered],mode);}catch(failure){error=String(failure);} }
  }
  async function downloadChapter(parent:Track,candidate:Candidate,chapter:Chapter) {
    rememberQueueCandidate(parent,candidate);
    await openDownloadChooser(parent,candidate,chapter.id);
  }
  async function addChapterToPlaylist(parent:Track,chapter:Chapter) {
    const generation=++playlistPickerGeneration, request=navigationRequest;
    const isCurrent=()=>generation===playlistPickerGeneration&&request===navigationRequest;
    const candidate=queueCandidates[parent.id] ?? importedAudioCandidate(parent) ?? (playingTrack?.id===parent.id ? playingCandidate : null);
    if(!candidate){if(isCurrent())error="This chapter's audio source is unavailable. Refresh the chapter list and try again.";return;}
    const virtual=virtualChapterTrack(parent,candidate,chapter);
    if(!virtual){if(isCurrent())error="This chapter has an invalid source range and cannot be added to a playlist.";return;}
    try {
      const registered=desktop()?await call<Track>("register_chapter_track",{track:virtual}):virtual;
      if(!isCurrent())return;
      await addArtistTrack(registered,false);
    } catch(failure) { if(isCurrent())error=safePreviewError(failure); }
  }
  function candidateForQueue(parent:Track):Candidate|null {return queueCandidates[parent.id] ?? importedAudioCandidate(parent);}
  async function inspectQueueChapters(parent:Track) {
    if(parent.playbackRange || queueCandidates[parent.id]?.chapters) return;
    const candidate=importedAudioCandidate(parent);
    if(!candidate || !["youtube","soundcloud"].includes(candidate.provider))return;
    try {rememberQueueCandidate(parent,await call<Candidate>("inspect_youtube_source",{url:candidate.url}));}catch{}
  }
  async function queueAllChapters(parent:Track,chapters:Chapter[],mode:"next"|"append"="append") {
    const candidate=candidateForQueue(parent);if(!candidate)return;
    const list=chapters.map(ch=>virtualChapterTrack(parent,candidate,ch)).filter((t):t is Track=>Boolean(t));
    try {const registered=desktop()?await Promise.all(list.map(track=>call<Track>("register_chapter_track",{track}))):list;queueArtistTracks(registered,mode);}catch(failure){error=String(failure);}
  }
  let autotagStateRequest = 0;
  async function loadAutotagState() {
    if(!desktop())return;
    const request = ++autotagStateRequest;
    if (showDownloads) untrack(requestDownloadPresence);
    const [settings, taggingJobs] = await Promise.all([
      call<typeof autotagSettings>("get_autotag_settings"),
      call<AutotagJob[]>("get_autotag_jobs"),
    ]);
    if (request !== autotagStateRequest) return;
    autotagSettings = settings;
    autotagJobs = taggingJobs;
  }
  $effect(() => {
    if (!backupHydrationReady || !desktop()) return;
    if (view === "downloads" || showDownloads) {
      void loadAutotagState().catch(() => {});
    } else if (view === "settings" && settingsCategory === "downloads") {
      void call<typeof autotagSettings>("get_autotag_settings").then(value => { autotagSettings = value; }).catch(() => {});
    }
  });
  async function recoverDownloadSourceTags(assetId: string) {
    const result = await call<{ changed: boolean; fields: string[]; identityStatus: string }>("repair_download_source_tags", { assetId });
    autotagReviewAsset = await call<LocalAsset | null>("get_asset_by_id", { assetId });
    await loadAutotagState();
    return result;
  }
  async function openSearchAlbum(release:ArtistReleaseRef, artistHint?:ArtistRef|null, trackAlbumRequest?:number) {
    rememberRoute();
    const isSearchView = () => view === "search";
    if (!isSearchView()) {
      const ownerNavigation = navigationRequest;
      await navigate("search", false, true, { waitForSearchSources: false });
      if (!isSearchView() || (trackAlbumRequest !== undefined && (trackAlbumRequest !== trackAlbumLookupRequest || navigationRequest !== ownerNavigation + 1))) return;
    }
    clearSearchPanelInstance();
    const request=++searchReleaseRequest;
    searchRelease=release;searchReleaseTracks=[];searchReleaseError="";searchReleaseBusy=true;
    try {
      const rows = await loadSearchAlbumTracks(release, artistHint);
      if(request===searchReleaseRequest&&view==="search"&&searchRelease?.sourceUrl===release.sourceUrl&&searchRelease.release.id===release.release.id)searchReleaseTracks=rows;
    }catch(failure){if(request===searchReleaseRequest)searchReleaseError=String(failure);}finally{if(request===searchReleaseRequest)searchReleaseBusy=false;}
  }
  async function loadSearchAlbumTracks(release: ArtistReleaseRef, artistHint?: ArtistRef | null) {
    let artist = release.credits.find(credit => credit.artist)?.artist ?? artistHint;
    if (!artist && !["discogs", "bandcamp", "youtube-music", "spotify", "monochrome"].includes(release.release.provider)) {
      const name = release.credits.find(credit => credit.name.trim())?.name.trim();
      if (name && name.length <= 120) {
        const found = await searchArtists(name, 1);
        artist = found.results.find(result => result.name.toLowerCase() === name.toLowerCase())?.artist;
      }
      if (!artist) throw new Error("This release has no unambiguous artist identity. Open its source to inspect it.");
    }
    return getReleaseTracks(release, artist ?? undefined);
  }
  let searchAlbumDownloadPending = false;
  async function downloadSearchAlbum(release: ArtistReleaseRef) {
    if (searchAlbumDownloadPending) return;
    searchAlbumDownloadPending = true;
    const loadingMessage = `Loading tracks for ${release.title}…`;
    setNotice(loadingMessage, "persistent");
    try {
      const items = await loadSearchAlbumTracks(release);
      if (completeLibraryAlbumTrackCount(items, release.trackCount) == null) {
        throw new Error("The complete album tracklist is required.");
      }
      await queueReleaseDownload(items, release);
    } catch (failure) {
      setNotice(`Could not download ${release.title}. ${failure instanceof Error ? failure.message : String(failure)}`);
    } finally {
      if (notice === loadingMessage) setNotice("");
      searchAlbumDownloadPending = false;
    }
  }
  const soulseekAlbumSearchAvailable = $derived.by(() => {
    const source = availableSources.find(item => item.id === "soulseek");
    return soulseekConfigured && Boolean(source && source.enabled !== false && (!source.kinds?.length || source.kinds.includes("album")));
  });
  async function openSoulseekAlbumSearch(release: ArtistReleaseRef) {
    const credits = release.credits.filter(credit => credit.name.trim());
    const artist = credits.find(credit => /^(?:artist|primary artist|main artist|performer)$/i.test(credit.role.trim())) ?? credits.find(credit => credit.artist) ?? credits[0];
    if (!artist?.name.trim()) throw new Error("This release has no credited artist name to search.");
    await openSoulseekAlbumSearchByTitle(release.title, artist.name);
  }
  async function openSoulseekAlbumSearchByTitle(title: string, artistName: string) {
    if (!soulseekAlbumSearchAvailable) throw new Error("Soulseek is not enabled. Configure it in Settings → Connections and retry.");
    rememberRoute();
    await navigate("search", false);
    searchNavigationSnapshotKey = null;
    query = `${title.trim()} ${artistName.trim()}`.trim();
    catalogSearchSource = "soulseek";
    catalogSearchKind = "albums";
    catalogSearchRequest++;
    searchRelease = null;
    searchReleaseTracks = [];
    searchReleaseRequest++;
  }
  let trackAlbumLookupRequest = 0;
  let activeAlbumRead: string | null = null;
  let albumLookupTrackId = $state("");
  let albumChoiceAnchor = $state<DOMRect | null>(null);
  setContext<(id: string) => boolean>(ALBUM_LOOKUP_PENDING, id => albumLookupTrackId === id);
  type AlbumChoice = { release: ArtistReleaseRef; artist: ArtistRef; reason?: string };
  type AlbumLookup = { status: "resolved" | "ambiguous" | "unavailable"; destination?: AlbumChoice; choices?: AlbumChoice[]; reason?: string; sourceAlbumUrl?: string | null };
  let albumNavigationChoices = $state<AlbumChoice[]>([]);
  let albumChoiceTrack = $state<Track | null>(null);
  let albumLookupTimer: ReturnType<typeof setTimeout> | null = null;
  let albumLookupRetry: (() => void) | null = null;
  const clearAlbumLookupTimer = () => { if (albumLookupTimer) { clearTimeout(albumLookupTimer); albumLookupTimer = null; } };
  function cancelAlbumLookup() {
    clearAlbumLookupTimer();
    albumLookupRetry = null;
    if (noticeState.owner === "albumTimeout") setNotice("");
    if (activeAlbumRead) void call("cancel_remote_read", { requestId: activeAlbumRead }).catch(() => {});
    activeAlbumRead = null;
    albumLookupTrackId = "";
    albumChoiceAnchor = null;
    if (noticeState.owner === "albumLookup") setNotice("");
    albumNavigationChoices = [];
    albumChoiceTrack = null;
  }
  function chooseAlbum(choice: { release: ArtistReleaseRef; artist: ArtistRef }) {
    const track = albumChoiceTrack;
    albumNavigationChoices = [];
    albumChoiceTrack = null;
    if (track) void call("remember_track_album_choice", { track, release: choice.release.release }).catch(() => {});
    void openSearchAlbum(choice.release, choice.artist);
  }
  async function resolveSpotifyAlbum(title: string, artistName: string, sourceNavigationRequest: number, request = ++trackAlbumLookupRequest, fallbackToSearch = true, membershipTrack?: Track) {
    const albumTitle = albumHint(title), creditedArtist = albumHint(artistName);
    if (!albumTitle || !creditedArtist || sourceNavigationRequest !== navigationRequest) return;
    try {
      const page = await call<{ complete?: boolean; nextCursor?: string | null; results?: Array<{ id: string; kind: string; sourceId: string; title: string; subtitle?: string | null; url?: string | null }> }>("search_source", { query: `${albumTitle} ${creditedArtist}`, sourceIds: ["spotify"], kinds: ["album"], cursor: null });
      if (request !== trackAlbumLookupRequest || sourceNavigationRequest !== navigationRequest) return;
      const creditKey = (value: string) => {
        const normalized = normalizeArtistLookup(value);
        return membershipTrack
          ? normalized.replace(/(^|\s)['"‘“]([^'"’”]+)['"’”](?=\s|$)/gu, "$1$2")
          : normalized;
      };
      const exact = (page.results ?? []).filter(row => row.sourceId === "spotify" && row.kind === "album" && normalizeArtistLookup(row.title) === normalizeArtistLookup(albumTitle) && creditKey(row.subtitle ?? "") === creditKey(creditedArtist));
      const identities = exact.flatMap(row => {
        const id = row.url?.match(/open\.spotify\.com\/album\/([A-Za-z0-9]{22})/)?.[1] ?? row.id.match(/(?:spotify:album:|album:)([A-Za-z0-9]{22})$/)?.[1];
        return id ? [{ id, title: row.title }] : [];
      });
      const unique = [...new Map(identities.map(item => [item.id, item])).values()];
      // Generic search can paginate unrelated albums. A specific recording
      // still needs independent proof from the complete album tracklist below.
      if (unique.length === 1 && page.complete === true && (membershipTrack || !page.nextCursor)) {
        if (membershipTrack) {
          const readId = randomUuid();
          activeAlbumRead = readId;
          let verified = false;
          try {
            verified = await call<boolean>("verify_spotify_album_membership", { track: membershipTrack, albumId: unique[0]!.id, requestId: readId });
          } finally {
            if (activeAlbumRead === readId) activeAlbumRead = null;
          }
          if (request !== trackAlbumLookupRequest || sourceNavigationRequest !== navigationRequest) return false;
          if (!verified) return false;
        }
        await openSpotifyAlbum(unique[0]!.id, unique[0]!.title); return true;
      }
    } catch {
      if (request !== trackAlbumLookupRequest || sourceNavigationRequest !== navigationRequest) return;
    }
    if (fallbackToSearch) await openAlbumSearchByTitle(albumTitle, creditedArtist, "spotify", sourceNavigationRequest, request);
    return false;
  }
  async function openAlbumSearchByTitle(title: string, artistName: string, sourceId: "spotify" | "musicbrainz", sourceNavigationRequest: number, existingRequest?: number) {
    const album = albumHint(title), artist = albumHint(artistName);
    if (!album || sourceNavigationRequest !== navigationRequest) return;
    const searchText = [album, artist].filter(Boolean).join(" ");
    const request = existingRequest ?? ++trackAlbumLookupRequest;
    rememberRoute();
    await navigate("search", false);
    if (request !== trackAlbumLookupRequest || view !== "search" || navigationRequest !== sourceNavigationRequest + 1) return;
    searchNavigationSnapshotKey = null;
    query = searchText;
    catalogSearchSource = sourceId;
    catalogSearchKind = "albums";
    catalogSearchRequest++;
    searchRelease = null;
    searchReleaseTracks = [];
    searchReleaseRequest++;
  }
  async function openTrackAlbum(track: Track, { allowExternal = true, preferLocal = true } = {}) {
    leaveNowPlaying();
    if (track.provider === "subsonic" || track.provider === "jellyfin") return openSubsonicTrackScope(track, "album");
    cancelAlbumLookup();
    const request = ++trackAlbumLookupRequest, ownerNavigation = navigationRequest, ownerRoute = routeRestorationEpoch;
    const stillOnSourceRoute = () => request === trackAlbumLookupRequest && ownerNavigation === navigationRequest && ownerRoute === routeRestorationEpoch;
    let target = trackAlbumTarget(track);
    if (!target) return;
    if (target.kind === "server") return openSubsonicTrackScope(track, "album");
    const trigger = document.activeElement;
    const rowLink = trigger instanceof HTMLElement && trigger.matches(".shared-track-list .album-link");
    const anchor = rowLink ? trigger.getBoundingClientRect() : null;
    albumLookupTrackId = track.id;
    if (!rowLink && target.kind !== "catalog") setNotice("Finding album…", "persistent", "albumLookup");
    if (target.kind !== "catalog") {
      // A lookup that never answers must not leave the spinner up: after the timeout it becomes a retryable error.
      albumLookupTimer = setTimeout(() => {
        albumLookupTimer = null;
        if (request !== trackAlbumLookupRequest) return;
        cancelAlbumLookup();
        trackAlbumLookupRequest++;
        albumLookupRetry = () => void openTrackAlbum(track, { allowExternal, preferLocal });
        setNotice("Couldn't find the album", "persistent", "albumTimeout");
      }, albumLookupTimeout.ms);
    }

    async function showAlbumResult(result: AlbumLookup | null) {
      if (!result) return false;
      if (result.status === "resolved" && result.destination) {
        await openSearchAlbum(result.destination.release, result.destination.artist, request);
        return true;
      }
      if (result.status === "ambiguous" && result.choices?.length) {
        albumChoiceTrack = track;
        albumChoiceAnchor = anchor;
        albumNavigationChoices = result.choices;
        return true;
      }
      return false;
    }

    try {
      if (target.kind === "catalog") {
        await openSearchAlbum(target.release, target.artist, request);
        return;
      }
      if (preferLocal && target.kind === "search" && track.provider !== "catalog"
          && track.assetId && filePresence(track) === "present" && !track.playbackRange) {
        const albums = await call<LibraryAlbumTarget[]>("list_library_albums_for_track", { listingId: track.id }).catch(() => []);
        if (!stillOnSourceRoute()) return;
        if (albums.length === 1) {
          const [{ entity, familyListingId }] = albums;
          rememberRoute();
          libraryBrowser = { ...initialLibraryBrowserState(), tab: "albums", entity, familyListingId };
          if (view !== "library") await navigate("library", false);
          return;
        }
      }
      const sessionRead = () => call<{ running: boolean; spotifyAccountId?: string | null }>("get_managed_provider_session_status").catch(() => null);
      let session: Awaited<ReturnType<typeof sessionRead>> | undefined;
      if (target.kind === "spotify") {
        session = await sessionRead();
        if (!stillOnSourceRoute()) return;
        if (session?.running && session.spotifyAccountId) {
          await openSpotifyAlbum(target.albumId, track.album?.trim() || "");
          return;
        }
        const album = albumHint(track.album), artist = albumHint(albumLookupArtist(track));
        if (!album || !artist) {
          setNotice("Connect Spotify to open this album, or add album metadata to find a catalog release.");
          return;
        }
        target = { kind: "search", album, artist };
      }

      const cached = await call<AlbumLookup | null>("get_cached_track_album", { track }).catch(() => null);
      if (!stillOnSourceRoute() || await showAlbumResult(cached)) return;
      let spotifyLookupError: string | null = null;
      if (track.provider === "spotify") {
        const readId = randomUuid();
        activeAlbumRead = readId;
        try {
          const exact = await call<{ status: string; albumId?: string; title?: string }>("resolve_track_album", { track, requestId: readId, spotifyOnly: true });
          if (!stillOnSourceRoute()) return;
          if (exact?.status === "spotify" && exact.albumId && /^[A-Za-z0-9]{22}$/.test(exact.albumId)) {
            await openSpotifyAlbum(exact.albumId, exact.title || target.album);
            return;
          }
        } catch (failure) {
          if (!stillOnSourceRoute()) return;
          spotifyLookupError = safePreviewError(failure);
        } finally {
          if (activeAlbumRead === readId) activeAlbumRead = null;
        }
      }
      if (session === undefined && target.album) session = await sessionRead();
      if (!stillOnSourceRoute()) return;
      if (target.album && session?.running && session.spotifyAccountId) {
        let sources: typeof availableSources = [];
        try { sources = await call<typeof availableSources>("list_search_sources"); } catch { /* Continue with catalog lookup. */ }
        if (!stillOnSourceRoute()) return;
        availableSources = sources;
        if (sources.some(source => source.id === "spotify" && source.enabled && source.kinds?.includes("album"))) {
          if (track.provider === "spotify" && sources.some(source => source.id === "spotify" && source.enabled && source.kinds?.includes("track"))) {
            try {
              const page = await call<{results?: Array<{track?: Track | null}>}>("search_source", {
                query: `${track.title.trim()} ${albumLookupArtist(track)}`.trim(), sourceIds: ["spotify"], kinds: ["track"], cursor: null,
              });
              if (!stillOnSourceRoute()) return;
              const exact = (page.results ?? []).flatMap(row => row.track?.id === track.id ? [row.track] : []);
              const context = exact.length === 1 ? freshSpotifyAlbumContext(track, exact[0]!) : null;
              if (context) {
                await openSpotifyAlbum(context.albumId, track.album?.trim() || "");
                return;
              }
            } catch {
              if (!stillOnSourceRoute()) return;
            }
          }
          if (await resolveSpotifyAlbum(target.album, target.artist, ownerNavigation, request, false, track)) return;
        }
      }
      if (!stillOnSourceRoute()) return;
      const readId = randomUuid();
      activeAlbumRead = readId;
      const resolved = await call<AlbumLookup>("resolve_track_album", { track, requestId: readId });
      if (!stillOnSourceRoute()) return;
      activeAlbumRead = null;
      if (await showAlbumResult(resolved)) return;
      if (allowExternal && resolved.status === "unavailable" && resolved.sourceAlbumUrl) {
        await call("open_external_url", { url: resolved.sourceAlbumUrl });
        return;
      }
      const albumName = (target.album || track.album || "").trim(), artistName = albumLookupArtist(track).trim();
      if (albumName && artistName) {
        albumMissingSearch = `${artistName} ${albumName}`;
        setNotice(`Couldn't find "${albumName}" by ${artistName}${spotifyLookupError || resolved.reason ? `. ${spotifyLookupError || resolved.reason}` : ""}`, "persistent", "albumMissing");
      } else setNotice(`Couldn't find this album.${spotifyLookupError || resolved.reason ? ` ${spotifyLookupError || resolved.reason}` : ""}`);
    } catch (failure) {
      if (stillOnSourceRoute()) setNotice(`Couldn't find this album. ${safePreviewError(failure)}`);
    } finally {
      if (request === trackAlbumLookupRequest) {
        clearAlbumLookupTimer();
        activeAlbumRead = null;
        albumLookupTrackId = "";
        if (noticeState.owner === "albumLookup") setNotice("");
      }
    }
  }
  async function openSpotifyAlbum(albumId: string, title: string) {
    rememberRoute();
    spotifyNavigationSnapshotKey = null;
    spotifyArtistId = ""; spotifyAlbumId = albumId; spotifyArtistSearchFallback = null;
    activeArtistName = title; activeArtistRef = null; linkedArtistRefs = []; artistProviderOnly = false; activeArtistTrack = null; artistSection = "overview"; restoreArtistScroll(0);
    await navigate("artist", false);
  }
  let importDateFilter = $state("");
  let showFullNowPlaying = $state(false);
  let immersedNowPlaying = $state(false);
  let playerRevealed = $state(false);
  let fullscreenChangePending = false;
  let restoreFullscreen: (() => Promise<void>) | undefined;
  async function toggleImmersiveNowPlaying() {
    if (fullscreenChangePending) return;
    fullscreenChangePending = true;
    try {
      if (immersedNowPlaying) {
        await restoreFullscreen?.();
        restoreFullscreen = undefined;
        immersedNowPlaying = false;
        playerRevealed = false;
      } else if (showFullNowPlaying) {
        if (desktop()) {
          const wasFullscreen = await call<boolean>("set_now_playing_fullscreen", { fullscreen: true });
          if (!wasFullscreen) restoreFullscreen = async () => { await call("set_now_playing_fullscreen", { fullscreen: false }); };
        } else if (!document.fullscreenElement) {
          // Phone: the Fullscreen API hides the system bars where the shell supports it; otherwise the in-app immersive view still applies.
          try { await document.documentElement.requestFullscreen(); restoreFullscreen = async () => { if (document.fullscreenElement) await document.exitFullscreen(); }; }
          catch (failure) { if (!phone) throw failure; }
        }
        immersedNowPlaying = true;
        playerRevealed = false;
        await tick();
        if (document.activeElement instanceof HTMLElement) document.activeElement.blur();
        if (!showFullNowPlaying) {
          await restoreFullscreen?.();
          restoreFullscreen = undefined;
          immersedNowPlaying = false;
        }
      }
    } catch (failure) {
      error = String(failure);
    } finally {
      fullscreenChangePending = false;
    }
  }
  $effect(() => {
    if (!showFullNowPlaying && immersedNowPlaying) void toggleImmersiveNowPlaying();
  });
  function revealImmersivePlayer(event: PointerEvent) {
    if (immersedNowPlaying) playerRevealed = event.clientY >= window.innerHeight - Math.max(24, playerHeight);
  }
  let showFullscreenLyrics = $state(false);
  let lyricsButton = $state<HTMLButtonElement | null>(null);
  const trackArtistInformation = createTrackArtistInformationLoader({
    searchArtists: name => searchArtists(name, 1),
    getArtistProfile: artist => call<ArtistProfile>("get_artist_profile", {artist}),
    lookupSpotifyArtist: artistId => call<ArtistRef | null>("cached_spotify_artist_ref", {artistId}),
    corroborateArtist: async (track, candidates) => {
      const releasesByArtist = await Promise.all(candidates.map(async artist => {
        const page = await call<ArtistReleasePage>("get_artist_releases", { artist, cursor: null }).catch(() => null);
        return { artist, titles: (page?.items ?? []).map(item => item.title) };
      }));
      return artistCorroboratedByAlbum(track.album, releasesByArtist);
    },
    lookupRecordingArtist: async (track, name) => {
      // This bounded lookup is cached by trackArtistInformation. A plain
      // artist/title string searches MusicBrainz's default recording field.
      const lookup = createRecordingInformationLoader({searchSource: request => call("search_source", {
        ...request, query: artistRecordingSearchQuery(track, name), cursor: null,
      })});
      const result = await lookup.load(track);
      return artistFromRecordingInformation(track, name, result);
    },
  });
  async function loadNowPlayingArtist(track: Track): Promise<ArtistProfile | null> {
    if (track.provider === "radio" && !(track.provenance as {radioMetadata?:unknown}|null)?.radioMetadata) return null;
    const profile = (await trackArtistInformation.load(track))?.profile ?? null;
    if (!profile) return null;
    const key = `${profile.artist.artist.provider}:${profile.artist.artist.id}`;
    return applyArtistSources(profile, {
      biographyOrder: settings.artistBiographySourceOrder, imageOrder: settings.artistImageSourceOrder,
      biographyChoice: readArtistSourceChoice(key, "biography"), imageChoice: readArtistSourceChoice(key, "image"),
    });
  }
  const recordingInformation = createRecordingInformationLoader({searchSource: request => call("search_source", {...request, cursor:null})});
  async function browseRecordingRelease(release: RecordingReleaseInfo, artist: ArtistRef | null) {
    leaveNowPlaying();
    showFullNowPlaying = false;
    openPlayerPanel(null);
    await openSearchAlbum({release:{provider:"musicbrainz",id:release.id},title:release.title,
      releaseDate:release.date,country:release.country,sourceUrl:release.sourceUrl,credits:release.credits ?? [],tracks:[]},artist);
  }
  let showPlayingInfo = $state(false);
  let infoTrack = $state<Track | null>(null);
  let trackLibrarySummary = $state<TrackLibrarySummary | null>(null);
  let trackLibrarySummaryTrackId = $state<string | null>(null);
  let trackLibrarySummaryLoading = $state(false);
  let trackLibrarySummaryRequest = 0;
  let lastNativeHistorySummaryOwner = "";
  let pendingNativeHistorySummaryOwner = "";
  let nativeHistorySummaryTimer: ReturnType<typeof setTimeout> | null = null;
  let infoSearchTarget = $state<{ track: Track; candidate: Candidate | null; chapterTitle?: string } | null>(null);
  let catalogSearchRequest = $state(0);
  let catalogSearchSource = $state("musicbrainz");
  let catalogSearchKind = $state<SearchKind>("all");
  let automationSearch = $state<AutomationSearchRequest | null>(null);
  let automationSearchCancelled = $state<string | null>(null);
  function completeAutomationSearch(report: AutomationSearchReport) {
    if (automationSearch?.requestId !== report.requestId) return;
    automationSearch = null;
    automationSearchCancelled = null;
    void call("automation_search_ui_complete", report).catch(() => {});
  }
  let showDownloads = $state(false);
  let pausedMirrors = $state<string[]>([]), localPlaylistIds = $state<string[]>([]);
  let albumQuery = $state("");
  let searchReleaseRequest=0;
  type SearchReleaseControls={filter:string;sort:TrackSortField;sortDirection:SortDirection;minDuration:string;maxDuration:string;scroll:number};
  let searchReleaseComponent=$state<{captureNavigationState:()=>SearchReleaseControls;restoreNavigationState:(state:SearchReleaseControls)=>Promise<void>;captureLoadedAlbumSnapshot:()=>{identity:string;revision:string;trackCount:number;loaded:boolean};downloadLoadedAlbum:(identity:string,revision:string,onReceipt?:(receipt:unknown)=>void|Promise<void>)=>unknown|Promise<unknown>}|undefined>();
  type SearchReleaseSnapshot={release:ArtistReleaseRef;tracks:Track[];error:string;controls:SearchReleaseControls|null;needsReload:boolean};
  function captureSearchRelease():string|null {
    if(!searchRelease)return null;
    const key=`route-release:${++navigationSnapshotSequence}`;
    const rows=searchReleaseTracks.length+searchRelease.tracks.length;
    const stripRows=(saved:SearchReleaseSnapshot):SearchReleaseSnapshot=>({...saved,release:{...saved.release,tracks:[]},tracks:[],needsReload:true});
    let snapshot:SearchReleaseSnapshot={release:searchRelease,tracks:searchReleaseTracks,error:searchReleaseBusy?"Album loading was interrupted. Return to search and reopen it to load tracks.":searchReleaseError,controls:searchReleaseComponent?.captureNavigationState()??null,needsReload:false};
    if(rows>10000)snapshot=stripRows(snapshot);
    providerNavigationSnapshots.put({kind:"search-release",key,accountScope:"public-catalog",snapshot,rows:snapshot.needsReload?0:rows,stripRows});
    return key;
  }
  let searchRelease = $state<ArtistReleaseRef | null>(null), searchReleaseTracks = $state<Track[]>([]), searchReleaseBusy = $state(false), searchReleaseError = $state("");
  let librarySource = $state("all"), libraryAddedFrom = $state(""), searchCategory = $state("tracks"), showQueue = $state(false);
  const sidebarLayoutWidth = $derived(sidebarCompact ? 64 :
    Math.min(sidebarWidth, Math.max(160, screenWidth - ((showPlayingInfo || showQueue) ? 280 : 0) - 320)));
  let historyQuery = $state(""), historyProvider = $state(""), historyStationId = $state(""), historyFrom = $state(""), historyTo = $state(""), historyOrder = $state("newest"), historyBusy = $state(false), historyHasMore = $state(false), historyTotal = $state(0);
  let historyAppliedOptions = $state("");
  let historyRequest = 0;
  let includeRadioHistory = $state(true), currentRadioSong = $state<Track|null>(null);
  let radioOccurrence: { session:string; key:string; identity:string; at:string } | null = null;
  let radioQueueHistory = $state<{id:string;track:Track;playedAt:string;stationName:string}[]>([]);
  let sessionRadioQueueHistory = $state<import("./lib/radio-queue").RadioQueueOccurrence<Track>[]>([]);
  let radioSessionId = $state<string|null>(null), radioSessionStationId = $state<string|null>(null), radioOccurrenceId = $state<string|null>(null);
  let radioRecognizing = $state(false), radioIdentifyProgress = $state(0), mpvAvailable = $state(false);
  let radioIdentifyAbort: AbortController | null = null;
  let radioIdentifyCaptureId: string | null = null;
  let playingTrackDetectionView = $state<PlayingTrackDetectionView | null>(null);
  let playbackDisplayOverride = $state<PlaybackDisplayPreference | null>(null);
  const playbackDisplay = $derived.by(() => playbackDisplayOverride ?? defaultPlaybackDisplay(activeDisplayDetectionEnabled));
  let playbackDisplayMenu = $state<HTMLDetailsElement>();
  let playbackDisplayAnchor = $state<number | null>(null);
  function setPlaybackDisplay(change: Partial<PlaybackDisplayPreference>) {
    const next = { ...playbackDisplay, ...change };
    playbackDisplayOverride = next;
    try { localStorage.setItem(PLAYBACK_DISPLAY_KEY, JSON.stringify(next)); }
    catch { /* Display choices are optional when browser storage is unavailable. */ }
  }
  function selectPlaybarDisplay(change: Partial<PlaybackDisplayPreference>) {
    setPlaybackDisplay(change);
    if (playbackDisplayMenu) {
      playbackDisplayMenu.open = false;
      playbackDisplayMenu.querySelector<HTMLElement>("summary")?.focus();
    }
  }
  function openPlaybarDisplay(event: MouseEvent) {
    if (!playbackDisplayMenu || !(event.target instanceof Element) || !event.target.closest(".mini-art")) return;
    event.preventDefault();
    playbackDisplayAnchor = Math.max(8, Math.min(event.clientX, window.innerWidth - 252));
    playbackDisplayMenu.open = true;
    void tick().then(() => playbackDisplayMenu?.querySelector<HTMLElement>(".dropdown-option")?.focus());
  }
  const fullscreenArtworkFitKey = "burrata.fullscreen-artwork-fit";
  let showFullArtwork = $state(false);
  onMount(() => {
    try {
      playbackDisplayOverride = readPlaybackDisplay(localStorage);
      showFullArtwork = localStorage.getItem(fullscreenArtworkFitKey) === "contain";
    }
    catch { /* Optional display preference. */ }
  });
  function changeFullscreenArtworkFit(show: boolean) {
    showFullArtwork = show;
    try { localStorage.setItem(fullscreenArtworkFitKey, show ? "contain" : "cover"); }
    catch { /* Optional display preference. */ }
  }

  let detectionsByTrack = $state<Record<string, import("./lib/playing-track-detection").DetectedTrackObservation[]>>({});
  let savedDetectionViewsByTrack = $state<Record<string, PlayingTrackDetectionView>>({});
  const savedDetectionCache = new Map<string, { signature: string; bytes: number }>();
  const savedDetectionPending = new Map<string, { track: Track; signature: string }>();
  const savedDetectionInFlight = new Map<string, string>();
  let savedDetectionCacheBytes = 0;
  let savedDetectionDisposed = false;
  onDestroy(() => { savedDetectionDisposed = true; savedDetectionPending.clear(); });
  function detectionTrackSignature(track: Track): string {
    const provenance = track.provenance as Record<string, unknown> | undefined;
    return JSON.stringify([track.id, track.provider, track.providerId, track.assetId,
      track.localPath, track.durationSeconds, track.playbackRange, provenance?.localAudioFactsHash, provenance?.audioCandidate]);
  }
  function rememberDetectionView(trackId: string, signature: string, view: PlayingTrackDetectionView): void {
    const bytes = JSON.stringify(view).length * 2 + signature.length * 2;
    savedDetectionCacheBytes -= savedDetectionCache.get(trackId)?.bytes ?? 0;
    savedDetectionCache.delete(trackId); savedDetectionCache.set(trackId, { signature, bytes });
    savedDetectionCacheBytes += bytes;
    savedDetectionViewsByTrack[trackId] = view;
    detectionsByTrack[trackId] = view.observations;
    for (const [id, entry] of savedDetectionCache) {
      if (savedDetectionCache.size <= 64 && savedDetectionCacheBytes <= 4 * 1024 * 1024) break;
      if (id === playingTrack?.id || id === infoTrack?.id) continue;
      savedDetectionCache.delete(id); savedDetectionCacheBytes -= entry.bytes;
      delete savedDetectionViewsByTrack[id]; delete detectionsByTrack[id];
    }
  }
  function drainSavedDetectionRequests(): void {
    if (savedDetectionDisposed) return;
    while (savedDetectionInFlight.size < 2) {
      const next = [...savedDetectionPending.entries()].find(([id]) => !savedDetectionInFlight.has(id));
      if (!next) return;
      const [id, request] = next; savedDetectionPending.delete(id);
      savedDetectionInFlight.set(id, request.signature);
      void call<PlayingTrackDetectionView>("get_saved_track_detections", { track: request.track }).then(view => {
        if (savedDetectionDisposed || !Array.isArray(view?.observations) || id === playingTrack?.id ||
            savedDetectionPending.has(id) && savedDetectionPending.get(id)?.signature !== request.signature) return;
        rememberDetectionView(id, request.signature, view);
      }).catch(() => {}).finally(() => { savedDetectionInFlight.delete(id); drainSavedDetectionRequests(); });
    }
  }
  function loadSavedTrackDetections(track: Track): void {
    if (!desktop() || track.id === playingTrack?.id) return;
    const signature = detectionTrackSignature(track);
    if (savedDetectionCache.get(track.id)?.signature === signature || savedDetectionInFlight.get(track.id) === signature) return;
    if (savedDetectionPending.size >= 64) savedDetectionPending.delete(savedDetectionPending.keys().next().value!);
    savedDetectionPending.set(track.id, { track, signature });
    drainSavedDetectionRequests();
  }
  $effect(() => {
    const trackId = playingTrackDetectionOwner?.trackId;
    const view = playingTrackDetectionView;
    if (trackId && view) untrack(() => rememberDetectionView(trackId,
      playingTrack ? detectionTrackSignature(playingTrack) : view.resourceKey ?? trackId, view));
  });
  $effect(() => {
    const track = showPlayingInfo ? infoTrack : null;
    const queueVisible = showQueue;
    untrack(() => {
      if (!queueVisible) savedDetectionPending.clear();
      if (track) loadSavedTrackDetections(track);
    });
  });
  let playingTrackDetectionOwner = $state<PlayingTrackDetectionOwner | null>(null);
  let playingTrackDetectionBusy = $state(false);
  let keepTrackDetectionForQueue = $state(false);
  let playingTrackDetectionStatus = $state("");
  let playingTrackDetectionDisabledReason = $state("");
  let playingTrackDetectionCaptureId: string | null = null;
  let lastPlayingTrackDetectionAt = 0;
  let lastPlayingTrackDetectionReadAt = 0;
  let playingTrackDetectionNeedsRead = false;
  let nativeIdentifyCaptureId: string | null = null;
  function cancelRadioIdentification(expectedCaptureId?:string) {
    const captureId=radioIdentifyCaptureId;
    if(expectedCaptureId && expectedCaptureId!==captureId)return;
    radioIdentifyAbort?.abort();
    if(captureId && desktop()) void call("cancel_playing_track_identification",{captureId}).catch(()=>{});
  }
  function currentPlayingTrackDetectionOwner():PlayingTrackDetectionOwner|null {
    if (!playingTrack || playingRadioStation || currentRadioSong || isStationPlaybackTrack(playingTrack)
      || (playingTrack.provenance as Record<string,unknown>|undefined)?.sourceKind==="radio") return null;
    const generation=(nativeSnapshot?.generation);
    if (!Number.isSafeInteger(generation) || generation == null || !Number.isSafeInteger(seekSerial)) return null;
    return {trackId:playingTrack.id,generation,seekSerial:((nativeSnapshot?.seekSerial??0))};
  }
  function trackDetectionOwnerIsCurrent(owner:PlayingTrackDetectionOwner):boolean {
    return samePlayingTrackDetectionOwner(owner,currentPlayingTrackDetectionOwner()) && !playingRadioStation;
  }
  function trackDetectionCanCapture():boolean {
    return !paused&&!playbackLoading&&!bufferingAudio&&!resolvingPlayback;
  }
  function cancelPlayingTrackDetection() {
    const captureId=playingTrackDetectionCaptureId;
    if (!captureId) return;
    if (radioIdentifyCaptureId===captureId) cancelRadioIdentification(captureId);
    playingTrackDetectionCaptureId=null;
  }
  async function runPlayingTrackDetection(owner:PlayingTrackDetectionOwner) {
    if (playingTrackDetectionBusy || radioRecognizing || !trackDetectionOwnerIsCurrent(owner) || !trackDetectionCanCapture() || !playingTrackDetectionView?.enabled || playingTrackDetectionView.retentionLimitReached) return;
    const captureId=randomUuid();
    const controller=new AbortController();
    playingTrackDetectionBusy=true;
    playingTrackDetectionCaptureId=captureId;
    radioIdentifyCaptureId=captureId;
    radioIdentifyAbort=controller;
    nativeIdentifyCaptureId=captureId;
    radioRecognizing=true;
    radioIdentifyProgress=0;
    lastPlayingTrackDetectionAt=Date.now();
    playingTrackDetectionStatus="Listening for tracks in this recording…";
    try {
      const result=await call<PlayingTrackDetectionView>("detect_playing_track_segment",{trackId:owner.trackId,generation:owner.generation,seekSerial:owner.seekSerial,captureId,...(capabilities().browserAudio?{position:Math.max(0,position)}:{})});
      if(!controller.signal.aborted&&trackDetectionOwnerIsCurrent(owner)){
        playingTrackDetectionView=result;
        playingTrackDetectionStatus=result.observations.length?"":"No tracks detected in that sample yet.";
      }
    } catch(failure) {
      if(!controller.signal.aborted&&trackDetectionOwnerIsCurrent(owner)) {
        const message=String(failure);
        playingTrackDetectionStatus=/not enough audio|not enough.*identify/i.test(message)
          ? "There was not enough audio at this position. Detection will try again later."
          : /resume/i.test(message)
            ? "Detection will continue when playback resumes."
            : "Could not check this audio. Detection will try again later.";
      }
    } finally {
      if(playingTrackDetectionCaptureId===captureId)playingTrackDetectionCaptureId=null;
      if(radioIdentifyCaptureId===captureId)radioIdentifyCaptureId=null;
      if(nativeIdentifyCaptureId===captureId)nativeIdentifyCaptureId=null;
      if(radioIdentifyAbort===controller)radioIdentifyAbort=null;
      if(playingTrackDetectionBusy&&playingTrackDetectionCaptureId==null)playingTrackDetectionBusy=false;
      if(radioRecognizing&&radioIdentifyCaptureId==null)radioRecognizing=false;
      // Keep the start timestamp: waiting another full interval after the
      // capture/service delay would exceed the deduplication cadence.
    }
  }
  async function refreshPlayingTrackDetection() {
    const owner=currentPlayingTrackDetectionOwner();
    const key=playingTrackDetectionOwnerKey(owner);
    const oldKey=playingTrackDetectionOwnerKey(playingTrackDetectionOwner);
    if(key!==oldKey) {
      const sameSource = owner && playingTrackDetectionOwner && owner.trackId===playingTrackDetectionOwner.trackId
        && owner.generation===playingTrackDetectionOwner.generation;
      cancelPlayingTrackDetection();
      playingTrackDetectionOwner=owner;
      // Seeking invalidates captures, not the recording's persisted opt-in.
      if(!sameSource)playingTrackDetectionView=null;
      playingTrackDetectionStatus=sameSource&&playingTrackDetectionView?.enabled ? "Detection will continue when playback is ready." : "";
      playingTrackDetectionDisabledReason="";
      lastPlayingTrackDetectionAt=0;
      lastPlayingTrackDetectionReadAt=0;
      playingTrackDetectionNeedsRead=Boolean(owner);
    }
    if(owner&&desktop()&&playingTrackDetectionNeedsRead) {
      if(Date.now()-lastPlayingTrackDetectionReadAt<1000)return;
      lastPlayingTrackDetectionReadAt=Date.now();
      try {
        let result=await call<PlayingTrackDetectionView>("get_playing_track_detections",{...owner});
        if (trackDetectionOwnerIsCurrent(owner) && keepTrackDetectionForQueue && !result.enabled) {
          result=await call<PlayingTrackDetectionView>("set_playing_track_detection_enabled",{...owner,enabled:true});
        }
        if(trackDetectionOwnerIsCurrent(owner)){
          playingTrackDetectionView=result;
          playingTrackDetectionNeedsRead=false;
          playingTrackDetectionDisabledReason="";
          playingTrackDetectionStatus="";
        }
      } catch {
        if(trackDetectionOwnerIsCurrent(owner)) {
          if(playingTrackDetectionView)playingTrackDetectionStatus="Detection will continue when playback is ready.";
          else playingTrackDetectionDisabledReason="Track detection needs a prepared audio source with a stable identity.";
        }
      }
      return;
    }
    if(!owner||!desktop()||!playingTrackDetectionView?.enabled||playingTrackDetectionView.retentionLimitReached||!trackDetectionCanCapture()||radioRecognizing||playingTrackDetectionBusy) return;
    if(Date.now()-lastPlayingTrackDetectionAt>=PLAYING_TRACK_DETECTION_INTERVAL_MS) await runPlayingTrackDetection(owner);
  }
  async function togglePlayingTrackDetection(enabled:boolean) {
    if (!enabled) keepTrackDetectionForQueue=false;
    const owner=currentPlayingTrackDetectionOwner();
    if(!owner||!desktop())return;
    if(!enabled)cancelPlayingTrackDetection();
    try {
      const result=await call<PlayingTrackDetectionView>("set_playing_track_detection_enabled",{...owner,enabled});
      if(!trackDetectionOwnerIsCurrent(owner))return;
      playingTrackDetectionView=result;
      playingTrackDetectionNeedsRead=false;
      playingTrackDetectionDisabledReason="";
      playingTrackDetectionStatus=enabled?(!trackDetectionCanCapture()?"Detection will start when playback is ready.":"Listening for tracks in this recording…"):"Detection is off. Saved detections are kept.";
      if(enabled&&trackDetectionCanCapture()&&!radioRecognizing)await runPlayingTrackDetection(owner);
    } catch {
      if(trackDetectionOwnerIsCurrent(owner))playingTrackDetectionDisabledReason="Track detection needs a prepared audio source with a stable identity.";
    }
  }
  onMount(()=>{
    void refreshPlayingTrackDetection();
    const timer=window.setInterval(()=>{void refreshPlayingTrackDetection();},1000);
    return ()=>{window.clearInterval(timer);cancelPlayingTrackDetection();};
  });
  $effect(()=>{
    const currentKey=playingTrackDetectionOwnerKey(currentPlayingTrackDetectionOwner());
    const boundKey=playingTrackDetectionOwnerKey(playingTrackDetectionOwner);
    if(currentKey!==boundKey)untrack(()=>{void refreshPlayingTrackDetection();});
  });
  const previousRadioQueue = $derived(previousRadioDetections(sessionRadioQueueHistory, radioSessionId, radioSessionStationId, radioOccurrenceId).map(item=>({...item,track:{...item.track,favorite:favoriteTrackIds.includes(item.track.id)}})));
  onMount(()=>{if(desktop())afterStartup(()=>{for(const provider of ["spotify","youtube"] as const)void call<{writeSyncEnabled?:boolean;connected?:boolean}>("remote_playlist_connection_status",{provider}).then(status=>{remotePlaylistWriteSyncEnabled={...remotePlaylistWriteSyncEnabled,[provider]:status?.writeSyncEnabled===true};if(status?.connected===true&&!signedInSidebarSources.includes(provider))signedInSidebarSources=[...signedInSidebarSources,provider];}).catch(()=>{});});});
  // Online sources appear in the sidebar only after an import or sign-in.
  let signedInSidebarSources = $state<string[]>([]);
  let mpvStatusRequested = false;
  $effect(() => {
    if (!backupHydrationReady || !desktop() || (!actionTrack && !showPlayingInfo) || mpvStatusRequested) return;
    mpvStatusRequested = true;
    void call<{available:boolean}>("get_mpv_status").then(status => { mpvAvailable = status?.available === true; })
      .catch(() => { mpvStatusRequested = false; });
  });

  let lastRadioAudioAttempt:{stationId:string;generation:number|undefined;at:number}|null=null;
  async function identifyPlayingRadio(automatic=false) {
    const station=playingRadioStation;if(!station || !playingTrack || radioRecognizing)return;
    const trackId=playingTrack.id, session=playbackSession, serial=seekSerial, chapterId=false;
    const nativeIdentification=true, sourceGeneration=preview?.sourceGeneration, nativeGeneration=nativeSnapshot?.generation;
    const sourceUrl=playingTrack?.sourceUrl ?? "";
    const current=()=>playingTrack?.id===trackId && playingRadioStation?.id===station.id && playbackSession===session &&
      seekSerial===serial && false===chapterId && preview?.sourceGeneration===sourceGeneration && true===nativeIdentification &&
      ((nativeSnapshot?.generation===nativeGeneration)) && (true);
    radioRecognizing=true;radioIdentifyProgress=0;
    lastRadioAudioAttempt={stationId:station.id,generation:sourceGeneration,at:Date.now()};
    const controller=new AbortController();radioIdentifyAbort=controller;
    const captureId=randomUuid();
    if(captureId){nativeIdentifyCaptureId=captureId;radioIdentifyCaptureId=captureId;}
    try {
      let result:{nowPlaying:RadioTrackMetadata|null;note?:string};
      result=await call("identify_radio_station",{stationId:station.id,captureId});
      if(controller.signal.aborted || !current())return;if(!automatic)setNotice(result.nowPlaying?`Identified: ${result.nowPlaying.artist} — ${result.nowPlaying.title}`:result.note||"No song identified. Try again during music.");
    }catch(failure){if(!automatic && current() && !controller.signal.aborted && !/cancelled|canceled|AbortError/i.test(String(failure)))error=String(failure);}
    finally{
      if(captureId && nativeIdentifyCaptureId===captureId)nativeIdentifyCaptureId=null;
      if(captureId && radioIdentifyCaptureId===captureId)radioIdentifyCaptureId=null;
      if(radioIdentifyAbort===controller){radioIdentifyAbort=null;radioRecognizing=false;}
    }
  }
  async function openTrackSource(track:Track,url:string) {
    const sourceKey=(raw:string)=>{try{const parsed=new URL(raw);return ["http:","https:"].includes(parsed.protocol)?parsed.href:null;}catch{return null;}};
    const currentTrack=playingTrack, range=currentTrack?.playbackRange;
    const parentChapter=Boolean(currentTrack && range && range.parentTrackId===track.id &&
      sourceKey(url)!==null && sourceKey(url)===sourceKey(range.sourceUrl));
    const active=Boolean(currentTrack && (sameTrackIdentity(track,currentTrack)||parentChapter));
    const activeTrackId=currentTrack?.id, session=playbackSession, native=true;
    const nativeGeneration=nativeSnapshot?.generation;
    const positionAtOpen = playerPosition;
    const positionTrack=parentChapter ? currentTrack! : track;
    if (active && settings.pauseOnSourceOpen && !paused) {
      await nativeCommand({action:"pause"});
      if (playbackSession!==session || playingTrack?.id!==activeTrackId || true!==native ||
        (nativeSnapshot?.generation!==nativeGeneration)) return;
    }
    await call("open_external_url", {url: active && settings.sourceOpenAtPosition ? sourcePositionUrl(url, positionTrack, positionAtOpen) : url});
  }
  setContext<SourceOpener>(SOURCE_OPENER, openTrackSource);
  function focusPlaylistSearch(node: HTMLInputElement) { void tick().then(() => node.focus()); }
  type RecognitionTimingAnchor = { shazamMatchOffsetSeconds:number; capturedAudioStartPositionSeconds:number; capturedAudioDurationSeconds:number; sourceGeneration:number; seekSerial:number; trackId:string; entryId:string };
  type PlayingTrackIdentification = { trackId:string; title?:string|null; artist?:string|null; note?:string; timingAnchor?:RecognitionTimingAnchor|null };
  async function identifyPlayingTrack(): Promise<PlayingTrackIdentification|null> {
    if (playingRadioStation) { await identifyPlayingRadio(); return null; }
    if (!playingTrack || radioRecognizing) return null;
    const id = playingTrack.id;
    const nativeIdentification = true;
    const session = playbackSession, serial = seekSerial, chapterId=false;
    const sourceGeneration = preview?.sourceGeneration, nativeGeneration = nativeSnapshot?.generation;
    const sourceUrl=playingTrack?.sourceUrl ?? "";
    const current = () => playingTrack?.id === id && playbackSession === session && seekSerial === serial && false===chapterId &&
      preview?.sourceGeneration === sourceGeneration && true === nativeIdentification && ((nativeSnapshot?.generation === nativeGeneration)) && (true);
    radioRecognizing = true;
    radioIdentifyProgress=0;
    const controller=new AbortController();radioIdentifyAbort=controller;
    const captureId = randomUuid();
    if (captureId) { nativeIdentifyCaptureId=captureId; radioIdentifyCaptureId=captureId; }
    try {

      let result:PlayingTrackIdentification;
      result=await call("identify_playing_track",{captureId});
      if (controller.signal.aborted || !current()) return null;
      setNotice(result.title ? `Identified: ${result.artist ?? "Unknown artist"} — ${result.title}` : result.note || "No song identified. Try again during music.");
      return result;
    } catch (failure) { if (current() && !controller.signal.aborted && !/cancelled|canceled|AbortError/i.test(String(failure))) error = safePreviewError(failure); return null; }
    finally {
      if(captureId && nativeIdentifyCaptureId===captureId)nativeIdentifyCaptureId=null;
      if(captureId && radioIdentifyCaptureId===captureId)radioIdentifyCaptureId=null;
      if(radioIdentifyAbort===controller){radioIdentifyAbort=null;radioRecognizing=false;}
    }
  }
  async function syncLyricsWithAudio(trackId:string):Promise<{offsetSeconds:number}|null> {
    if (!playingTrack || playingTrack.id!==trackId || !true || nativeSnapshot?.status!=="playing" || paused || playingRadioStation || playingTrack.playbackRange) return null;
    const track=playingTrack, generation=nativeSnapshot.generation, serial=seekSerial, entryId=nativeSnapshot?.entryId ?? null;
    if (!entryId) return null;
    const result=await identifyPlayingTrack();
    const anchor=result?.timingAnchor;
    if (!result || !anchor || playingTrack?.id!==track.id || !true || nativeSnapshot?.status!=="playing" || nativeSnapshot?.generation!==generation || seekSerial!==serial || paused || playingRadioStation || playingTrack.playbackRange || (nativeSnapshot?.entryId ?? null)!==entryId) return null;
    if (result.trackId!==trackId || anchor.trackId!==trackId || anchor.entryId!==entryId || anchor.sourceGeneration!==generation || anchor.seekSerial!==serial ||
        !Number.isFinite(anchor.shazamMatchOffsetSeconds) || !Number.isFinite(anchor.capturedAudioStartPositionSeconds) ||
        !Number.isFinite(anchor.capturedAudioDurationSeconds) || anchor.capturedAudioDurationSeconds<=0) return null;
    const offsetSeconds=anchor.shazamMatchOffsetSeconds-anchor.capturedAudioStartPositionSeconds;
    return Number.isFinite(offsetSeconds) && Math.abs(offsetSeconds)<=30 ? {offsetSeconds} : null;
  }
  async function openTrackInMpv(track:Track) {
    if (!mpvAvailable) return;
    await run(async()=>{
      const provenance=track.provenance as Record<string,unknown>|null;
      let source=track.localPath && track.localAvailability!=="missing" ? track.localPath : typeof provenance?.radioStreamUrl==="string" ? provenance.radioStreamUrl : candidateForQueue(track)?.url || (playingTrack?.id===track.id?playingCandidate?.url:undefined);
      if(!source && ["youtube","soundcloud"].includes(track.provider))source=track.sourceUrl;
      if(!source){const found=await call<Candidate[]>("find_candidates",{track,providerIds:["youtube","soundcloud"]});source=found[0]?.url;}
      if(!source)throw new Error("No playable source found for mpv.");
      const localSource=Boolean(track.localPath && source===track.localPath);
      const current=track.id===playingTrack?.id && Boolean(preview?.canSeek);
      await call("open_in_mpv",{source,startSeconds:current?(localSource?playerPosition:position):localSource?null:track.playbackRange?.startTime??null,endSeconds:localSource?null:track.playbackRange?.endTime??null,video:true});
      if(resolvingPlayback)await closePreview();
      else await nativeBridge.command({action:"pause"});

      paused=true;bufferingAudio=false;
      setNotice("Opened in mpv");
    });
  }
  let historySortField = $state<TrackSortField>("sourceOrder"), historySortDirection = $state<SortDirection>("desc"), historyMinDuration = $state(""), historyMaxDuration = $state("");
  let historyItems = $state<{ id: string; track: Track; provider: string; sessionId: string; playedAt: string; chapter?: unknown }[]>([]);
  let historyFocusedSessionId = $state<string | null>(null);
  let focusedPlaylistRowKey = $state<string | null>(null);
  const displayedHistoryItems = $derived(historyItems.filter(item=>historyDownloadAvailability === "all" || (historyDownloadAvailability === "downloaded" ? isTrackDownloaded(item.track) : !isTrackDownloaded(item.track))));
  let historyScroll = $state(0);
  let historyPage = $state<HTMLElement>();
  let mainElement = $state<HTMLElement>();
  let queueIndex = $state(-1);
  let queueTracks = $state<Track[]>([]), repeatMode = $state<"off" | "all" | "one">("off"), shuffleEnabled = $state(false);
  let queueOffset = $state(0), queueTotal = $state(0), queueLimit = $state(50), queuePageRequest = 0;
  let playbackQueueSaveError = $state("");
  const automationQueueProjection = $derived.by(() => {
    const queue=queueTracks.map(track=>({id:track.id,artist:track.artist,title:track.title}));
    const entryIds=nativeSnapshot?.queueEntryIds?.length===queueTracks.length?[...nativeSnapshot.queueEntryIds]:[];
    const page={offset:queueOffset,total:queueTotal,limit:queueLimit,hasMore:queueOffset+queueTracks.length<queueTotal};
    return {queue,entryIds,...page,revision:`${queueProjectionRevision(queue,entryIds)}:${page.offset}:${page.total}:${page.limit}`,sourceKey:JSON.stringify([page,queueTracks.map(queueRadioSeedKey)])};
  });
  const automationPlaybackPublisher = createAutomationPlaybackPublisher(
    globalThis.crypto?.randomUUID?.() ?? "page-" + Date.now().toString(36) + "-" + Math.random().toString(36).slice(2),
  );
  let autoQueueRadio = $state(false), queueRadioPreferenceReady = $state(false);
  let nativePlaybackStatus = $state("idle"), nativePlaybackGeneration = $state(0), nativeNaturalQueueEnd = $state(false), nativeEngineEnabled = $state(false);
  let preparedRadioKey = "", consumingRadio = false;
  let playbackRunGeneration = 0, playbackQueueGeneration = 0;
  function canonicalQueueRadioSeed(track:Track):Track {
    if(!track.playbackRange)return track;
    const provenance=track.provenance&&typeof track.provenance==="object"?track.provenance as Record<string,unknown>:{};
    const parent=provenance.parentTrack;
    return parent&&typeof parent==="object"&&!Array.isArray(parent)&&
      (parent as Track).id===track.playbackRange.parentTrackId ? parent as Track : track;
  }
  const queueRadio = new QueueRadioController(async (seed, signal, playedSource) => {
    const canonicalSeed=canonicalQueueRadioSeed(seed);
    let candidate=playedSource ?? (seed.playbackRange?importedAudioCandidate(seed):linkedSearchCandidate(seed));
    if(candidate?.provider!=="youtube") {
      const found = await call<Candidate[]>("find_candidates",{track:canonicalSeed,providerIds:["youtube"]});
      if(signal.aborted)return [];
      candidate=choosePreviewCandidate(canonicalSeed,found,"youtube");
    }
    if(!candidate||signal.aborted)return [];
    const result=await call<{tracks:Track[]}>("get_song_radio",{track:canonicalSeed,candidate,limit:25,persist:false});
    return signal.aborted?[]:result.tracks;
  });
  function hydrateStoredFrontendFlags() {
    try { autoQueueRadio=backupStartupReadStorage.getItem("burrata.queue-end-radio.v1")==="true"; } catch {}
    try { waveformEnabled=backupStartupReadStorage.getItem("burrata.waveform-enabled.v1")==="true"; } catch {}
    try { detectionMarkersEnabled=backupStartupReadStorage.getItem("burrata.detection-markers-enabled.v1")==="true"; } catch {}
    try { streamMediaAnalysisEnabled=backupStartupReadStorage.getItem("burrata.stream-media-analysis-enabled.v1")==="true"; } catch {}
    try { includeYtdlpSearchDefault=backupStartupReadStorage.getItem("burrata.playlist.include-ytdlp-search.v1")==="true"; } catch {}
    ytdlpSearchPreferenceReady=true;
    waveformPreferenceReady=true;
    detectionMarkersPreferenceReady=true;
    streamMediaAnalysisPreferenceReady=true;
    queueRadioPreferenceReady=true;
  }
  onMount(() => () => queueRadio.cancel());
  function loadStreamMediaAnalysisRestorePolicy() {
    if (!desktop()) {
      streamMediaAnalysisRestorePolicyReady = true;
      streamMediaAnalysisRestorePaused = false;
      return;
    }
    void refreshStreamMediaAnalysisRestorePolicy();
  }
  $effect(()=>{if(queueRadioPreferenceReady){try{localStorage.setItem("burrata.queue-end-radio.v1",String(autoQueueRadio));}catch{}}});
  $effect(()=>{if(waveformPreferenceReady){try{localStorage.setItem("burrata.waveform-enabled.v1",String(waveformEnabled));}catch{}}});
  $effect(()=>{if(detectionMarkersPreferenceReady){try{localStorage.setItem("burrata.detection-markers-enabled.v1",String(detectionMarkersEnabled));}catch{}}});
  $effect(()=>{if(streamMediaAnalysisPreferenceReady){try{localStorage.setItem("burrata.stream-media-analysis-enabled.v1",String(streamMediaAnalysisEnabled));}catch{}}});
  $effect(()=>{if(ytdlpSearchPreferenceReady){try{localStorage.setItem("burrata.playlist.include-ytdlp-search.v1",String(includeYtdlpSearchDefault));}catch{}}});
  let nativeSnapshot = $state.raw<NativePlaybackSnapshot | null>(null);
  const radioQueueKey = $derived(JSON.stringify([queueTotal,nativeSnapshot?.queueRevision??null,queueOffset,queueTracks.map(queueRadioSeedKey)]));
  $effect(()=>{
    const enabled=autoQueueRadio, seed=playingTrack, queue=queueTracks, index=queueIndex, repeat=repeatMode;
    const status=nativeEngineEnabled?nativePlaybackStatus:preview?(paused?"paused":"playing"):"idle";
    const generation=nativeEngineEnabled?nativePlaybackGeneration:0;
    const playedSource=playingCandidate?.provider==="youtube"?playingCandidate:undefined;
    const key=JSON.stringify([generation,radioQueueKey,seed?queueRadioSeedKey(seed):"",playedSource?.id,playedSource?.url]);
    if(!enabled||!seed||repeat!=="off"||index!==queueTotal-1||["idle","failed"].includes(status)){
      untrack(()=>{preparedRadioKey="";queueRadio.cancel();});return;
    }
    if(status==="playing"&&key!==preparedRadioKey)untrack(()=>{
      preparedRadioKey=key;queueRadio.prepare(seed,queue,historyItems.slice(0,200).map(item=>item.track),playedSource);
    });
    if(status==="ended"&&nativeNaturalQueueEnd)untrack(()=>void continueQueueRadio(seed,true));
  });
  async function continueQueueRadio(seed:Track,natural:boolean):Promise<boolean> {
    if(!autoQueueRadio||consumingRadio||repeatMode!=="off")return false;
    consumingRadio=true;
    const generation=nativePlaybackGeneration;
    const runGeneration=playbackRunGeneration;
    const queueGeneration=playbackQueueGeneration;
    const queueKey=radioQueueKey;
    try{
      const more=await queueRadio.take(seed,queueTracks,historyItems.slice(0,200).map(item=>item.track),natural,repeatMode);
      if(!more.length||!autoQueueRadio||repeatMode!=="off"||playingTrack?.id!==seed.id||
        ((nativePlaybackStatus!=="ended"||!nativeNaturalQueueEnd))||
        generation!==nativePlaybackGeneration||runGeneration!==playbackRunGeneration||queueGeneration!==playbackQueueGeneration||queueKey!==radioQueueKey)return false;
      if(queueTotal>queueTracks.length){
        await nativeCommand({action:"queue",tracks:more,mode:"append"});
        await nativeCommand({action:"next"});
      }else{
        const index=queueTracks.length,list=[...queueTracks,...more];
        await startPreview(more[0],false,false,list,index);
      }
      return true;
    }finally{consumingRadio=false;}
  }
  const playbackQueue = new PlaybackQueue();
  let playbackSession = "", recordedSession = "";
  const PLAYBACK_POSITION_KEY = "burrata.playback-position.v1";
  let lastNativeBookmarkOwner: NativePositionOwner | null = null;
  let lastNativeQueueCheckpoint: {
    revision: number | null;
    index: number;
    entryId: string | null;
    repeat: string;
    trackIds: string[];
    entryIds: string[];
    contextEntryIds: string[];
  } | null = null;
  let recentTrackFailures = $state<PlaybackTrackFailure[]>([]);
  let failureHistoryQueueRevision = "", failureHistorySourceKey = "", failureHistoryRevision = 0;
  function resetTrackFailureHistoryForQueue(revision: string, sourceKey: string) {
    // New occurrences and source edits reset history; position/index changes retain it.
    if (failureHistoryQueueRevision !== revision || failureHistorySourceKey !== sourceKey) {
      failureHistoryQueueRevision = revision;
      failureHistorySourceKey = sourceKey;
      recentTrackFailures = [];
      failureHistoryRevision++;
    }
  }
  type FailedQueueRun = {entryIds: string[]; sourceKey: string; visited: Set<string>; sourceRefreshRetries: Set<string>};

  let resumeTrackId = "", resumePosition = 0, pendingResumePosition = 0;
  let resumeDuration = $state<number | undefined>();

  let playingCandidate = $state<Candidate | null>(null), splitChapters = $state(false), selectedChapterIds = $state<string[]>([]);
  let focusedDownloadChapterId = $state<string | null>(null);
  let mirrorStatus = $state("");
  let spotifyArtistId = $state("");
  let spotifyAlbumId = $state("");
  let spotifyTrackArtistChoices = $state<SpotifyTrackArtistRef[]>([]);
  type SpotifyArtistSearchFallback = { id: string; title: string; url: string | null; artworkUrl: string | null };
  let spotifyArtistSearchFallback = $state<SpotifyArtistSearchFallback | null>(null);
  let artistScroll = $state(0);
  // Shared Artist receives a new restore request only when navigating.
  let artistScrollRestore = $state.raw({ top: 0 });

  function restoreArtistScroll(top: number) {
    artistScroll = top;
    artistScrollRestore = { top };
  }
  let artistSection = $state<"overview" | "releases" | "tracks" | "collaborations" | "local" | "history">("overview");
  type Route = { settingsHome?: boolean; phoneHome?: boolean; phoneListing?: Section; radioStationId?: string; settingsCategory?: SettingsCategory; libraryBrowser?: LibraryBrowserState; searchReleaseSnapshotKey?:string|null; searchNavigationSnapshotKey?:string|null; nativeArtistSnapshotKey?:string|null; spotifyNavigationSnapshotKey?:string|null; directorySnapshot?: DirectoryBrowserSnapshot; directoryLocation?: {rootId:string;relativePath:string}|null; view: View; collectionId: string; provider: string; genreUrl: string; query: string; filter: string; localFilter: "all" | "local" | "not-local" | "missing"; sort: string; descending: boolean; librarySource: string; searchCategory: string; searchMode: typeof searchMode; importId?: string; artistName: string; artistRef: ArtistRef | null; linkedArtistRefs?: readonly ArtistRef[]; artistProviderOnly?: boolean; artistTrack: Track | null; artistSection: typeof artistSection; artistScroll: number; loadedTrackCount?:number; durationMinimum?:string; durationMaximum?:string; spotifyArtistId?:string; spotifyAlbumId?:string; spotifyArtistSearchFallback?: SpotifyArtistSearchFallback | null; remoteOwner?:string; remotePlaylistUrl?:string; chartId?: string; historyQuery?: string; historyProvider?: string; historyStationId?: string; historyFrom?: string; historyTo?: string; historyOrder?: string; historySortField?: TrackSortField; historySortDirection?: SortDirection; historyMinDuration?: string; historyMaxDuration?: string; historyDownloadAvailability?: "all" | "downloaded" | "not-downloaded"; historyLoadedCount?: number; historyScroll?: number; historyFocusedSessionId?: string | null; focusedPlaylistRowKey?: string | null; selected: Track | null; scroll: number };
  type WorkspaceTabState = {
    route: Route;
    back: Route[];
    forward: Route[];
    viewContexts: typeof contexts;
  };
  let workspaceTabs = $state([{ id: 0, label: "Library" }]);
  let activeWorkspaceTab = $state(0);
  let workspaceTabSequence = 0;
  const inactiveWorkspaceTabs = new Map<number, WorkspaceTabState>();
  let backRoutes = $state<Route[]>([]), forwardRoutes = $state<Route[]>([]);
  let restoringRoute = $state(false);
  let restoringNativeArtistSnapshot = $state(false);
  let routeRestorationEpoch = 0;
  const artworkCache = new Map<string, { path: string; url: string }>();
  const embeddedArtworkCache = new Map<string, {
    cover?: { path: string; url: string };
    request: Promise<{ path: string; url: string } | undefined>;
  }>();
  const artworkFilePaths = new Map<string, string>();
  let radioBusy = $state<string | null>(null);
  let radioRequest = 0;
  let failedArtwork = $state<Record<string, boolean>>({});
  const artworkDisplayCache = new ArtworkDisplayCache(()=>[
    playingTrack?.artworkUrl,showPlayingInfo?(infoTrack??playingTrack)?.artworkUrl:undefined,
  ].filter((url):url is string=>typeof url==="string"));
  let artworkDisplayActive = true;
  let artworkDisplayUrls = $state<Record<string,string>>({});
  let playingTrack = $state<Track | null>(null),
    preview = $state<Preview | null>(null),
    previewStatus = $state(""),
    paused = $state(true),
    position = $state(0),
    duration = $state(0),
    volume = $state(0.8),
    table = $state<HTMLDivElement>();
  const activeDisplayDetectionEnabled = $derived(playingTrackDetectionView?.enabled === true
    && samePlayingTrackDetectionOwner(playingTrackDetectionOwner, currentPlayingTrackDetectionOwner()));
  const activeDisplayDetection = $derived(activeDisplayDetectionEnabled && playingTrackDetectionView
    ? activeDetectedTrack(playingTrackDetectionView.observations, currentDetectionPositionSeconds())
    : null);
  const activeDetectedArtwork = $derived(activeDisplayDetection?.artworkUrl ?? null);
  type LoudnessSettingsValue = {
    mode: "off" | "track" | "album";
    targetLufs: number;
    ceilingDbtp: number;
    maximumBoostDb: number;
    albumTrackFallback: boolean;
    analyzeWhenIdle: boolean;
  };

  let loudnessSettings = $state<LoudnessSettingsValue>({
    mode: "off", targetLufs: -18, ceilingDbtp: -1, maximumBoostDb: 6, albumTrackFallback: true, analyzeWhenIdle: false,
  });
  let loudnessSettingsLoaded = false;

  let queueUiController = $state<AbortController|null>(null);
  let queueUiRequestId:string|null=null;
  let queueUiMove=$state<((from:number,to:number)=>Promise<void>)|null>(null);
  const seekSerial = $derived(nativeSnapshot?.seekSerial ?? 0);
  const seekIdentity = $derived(nativeSnapshot?.entryId ?? playingTrack?.id ?? null);
  const currentLyricsTrack = $derived.by(() => {
    if (capabilities().web && isStationPlaybackTrack(playingTrack)) return playingTrack;
    const owner=currentPlayingTrackDetectionOwner(), view=playingTrackDetectionView;
    const observation=owner && view?.enabled && samePlayingTrackDetectionOwner(owner,playingTrackDetectionOwner)
      ? activeDetectedTrack(view.observations,currentDetectionPositionSeconds()) : null;
    const detectedLyrics=playingTrack && observation
      ? {...playingTrack,id:`${playingTrack.id}:detected:${observation.detectedAtSeconds}`,title:observation.title,artist:observation.artist,album:null,durationSeconds:0,localPath:null,assetId:null,playbackRange:undefined,provenance:{...((playingTrack.provenance as Record<string,unknown>|undefined)??{}),activeLyricsDetection:{detectedAtSeconds:observation.detectedAtSeconds}}}
      : null;
    if(detectedLyrics)return detectedLyrics;
    const chapter=(nativeCanonicalChapter);
    const detected=playingTrack && !playingRadioStation && !playingTrack.playbackRange && playingCandidate && chapter
      ? virtualChapterTrack(playingTrack,playingCandidate,chapter)
      : null;
    return lyricsTrackWithPlaybackDuration(currentRadioSong ?? detected ?? playingTrack, nativeSnapshot);
  });
  let liveBpmEstimate = $state<LiveBpmEstimate | null>(null);
  const npSpinSeconds = $derived(spinSecondsWith(spinRpm(npSpinSpeed, trackTempo(playingTrack, liveBpmEstimate && liveBpmEstimate.trackId === playingTrack?.id ? liveBpmEstimate : null)), npSpinMultiplier));
  let liveKeyEstimate = $state<LiveKeyEstimate | null>(null);
  let persistedLiveMeasurements = $state<LiveMeasurementCacheRecord | null>(null);
  const lastLiveBpm = $derived(persistedLiveMeasurements?.bpm && persistedLiveMeasurements.bpm.positionSeconds !== null
    ? { value: persistedLiveMeasurements.bpm.value.bpm, measuredAt: persistedLiveMeasurements.bpm.measuredAt, positionSeconds: persistedLiveMeasurements.bpm.positionSeconds }
    : null);
  const lastLiveKey = $derived(persistedLiveMeasurements?.key && persistedLiveMeasurements.key.positionSeconds !== null
    ? { value: persistedLiveMeasurements.key.value.key, measuredAt: persistedLiveMeasurements.key.measuredAt, positionSeconds: persistedLiveMeasurements.key.positionSeconds }
    : null);
  let activeLiveMeasurementResourceToken: string | null = null;
  let lastNativeQueue: Track[] | null = null;
  const nativeBridge = new NativePlaybackBridge(call, listen);

  let playbackControlsOwned = $state(false);
  let playbackStartupError = $state<string | null>(null);
  let retryPlaybackStartup = $state<(() => void) | null>(null);

  const liveBpmTrackId = $derived(playingTrack?.id ?? null);
  const liveBpmGeneration = $derived(nativeSnapshot?.generation ?? null);
  const liveBpmNativeSeekSerial = $derived(nativeSnapshot?.seekSerial ?? 0);
  const liveBpmCanPoll = $derived(settings.liveBpmEnabled === true && nativeSnapshot?.engine === "native" && nativeSnapshot.status === "playing" && !paused && Boolean(liveBpmTrackId));
  function currentLiveMeasurementResource(): LiveMeasurementResource | null {
    const track = playingTrack;
    if (!track || track.playbackRange) return null;
    const activeAssetId = (nativeSnapshot?.quality?.sourceKind === "localAsset")
      ? nativeSnapshot.quality.assetId
      : (null);
    if (activeAssetId) {
      const asset = scopedAssetsById.get(activeAssetId) ?? trackAsset(track);
      if (asset?.id === activeAssetId && /^[a-f0-9]{64}$/i.test(asset.hash)) {
        return { kind: "localAsset", assetId: asset.id, fileHash: asset.hash, durationSeconds: asset.durationSeconds ?? undefined, recordingId: asset.recordingId };
      }
      return null;
    }
    const stream = currentObservedStreamIdentity();
    const durationSeconds = (nativeSnapshot?.duration || nativeSnapshot?.candidate?.durationSeconds || track.durationSeconds || 0);
    return stream && Number.isFinite(durationSeconds) && durationSeconds > 0
      ? { kind: "stream", provider: stream.provider as "youtube" | "soundcloud" | "bandcamp" | "monochrome", sourceId: stream.sourceId, durationSeconds, recordingId: track.id }
      : null;
  }
  const liveMeasurementResource = $derived.by(() => currentLiveMeasurementResource());
  const liveMeasurementResourceToken = $derived.by(() => liveMeasurementResource ? JSON.stringify(liveMeasurementResource) : null);
  const liveMeasurementCacheApi: LiveMeasurementCacheApi = {
    read: (namespace, key) => call<unknown>("read_analysis_cache_record", { namespace, key }),
    write: (namespace, key, payload, recordingId) => call("write_analysis_cache_record", { namespace, key, payload, recordingId: recordingId ?? null }),
  };
  $effect(() => {
    // Snapshot objects change with native position pulses; only a different
    // stable audio identity should clear the retained display or reload it.
    const token = liveMeasurementResourceToken;
    const resource = untrack(() => liveMeasurementResource);
    activeLiveMeasurementResourceToken = token;
    persistedLiveMeasurements = null;
    if (!resource || !token) return;
    let active = true;
    void readLiveMeasurementCache(resource, liveMeasurementCacheApi).then(record => {
      if (active && activeLiveMeasurementResourceToken === token) persistedLiveMeasurements = record;
    });
    return () => { active = false; if (activeLiveMeasurementResourceToken === token) activeLiveMeasurementResourceToken = null; };
  });
  async function persistLiveMeasurementUpdate(
    resource: LiveMeasurementResource | null,
    estimates: { bpm?: LiveBpmEstimate | null; key?: LiveKeyEstimate | null },
    positionSeconds: number | null,
  ): Promise<void> {
    if (!resource || (!estimates.bpm && !estimates.key)) return;
    const resourceToken = JSON.stringify(resource);
    const now = Date.now();
    // Save only metrics accepted in this window. Throttling the pair together
    // can lose a first key arriving shortly after BPM, or re-date an older key.
    const saved = await saveLiveMeasurements(resource, estimates, new Date(now).toISOString(), positionSeconds, liveMeasurementCacheApi);
    if (!saved || activeLiveMeasurementResourceToken !== resourceToken) return;
    const record = await readLiveMeasurementCache(resource, liveMeasurementCacheApi);
    if (activeLiveMeasurementResourceToken === resourceToken) persistedLiveMeasurements = record;
  }
  const waveformTrackId = $derived(playingTrack?.id ?? null);
  // A browser or Android web player has no native playback generation; its waveform comes from the server's file analysis.
  const webWaveform = $derived(!nativeSnapshot && capabilities().webPlayback === true);
  const waveformGeneration = $derived(nativeSnapshot?.generation ?? (webWaveform ? 0 : null));
  const cachedStreamAnalysisTrackId = $derived(playingTrack?.id ?? null);
  const cachedStreamAnalysisGeneration = $derived(nativeSnapshot?.engine === "native" ? nativeSnapshot.generation : null);
  const cachedStreamAnalysisResource = $derived(currentStreamMediaResource());
  const cachedStreamAnalysisCurrentOwnerKey = $derived(`${cachedStreamAnalysisTrackId ?? ""}:${cachedStreamAnalysisGeneration ?? ""}:${cachedStreamAnalysisResource?.key ?? ""}`);
  const cachedStreamAnalysisEligible = $derived.by(() => {
    const track = playingTrack;
    const provider = track?.provider;
    const radioTrack = provider === "radioparadise" || provider === "internet-radio" ||
      provider === "radio" && (track?.provenance as { sourceKind?: string } | undefined)?.sourceKind === "radio";
    return nativeSnapshot?.engine === "native" &&
      ["buffering", "playing", "paused", "ended"].includes(nativeSnapshot.status) &&
      !radioTrack && !track?.playbackRange;
  });
  async function readCachedStreamAnalysis(trackId: string, generation: number, resource: ActiveStreamMediaResource, expectedRevision?: number) {
    try {
      const result = await call<WholeTrackAnalysisDto | null>("get_cached_stream_analysis", { trackId, generation });
      const active = currentStreamMediaResource();
      if (expectedRevision !== undefined && cachedStreamAnalysisEventRevision !== expectedRevision) return;
      if (!result || active?.key !== resource.key || playingTrack?.id !== trackId || nativeSnapshot?.generation !== generation) return;
      const digest = await streamSourceIdentitySha256(resource.provider, resource.sourceId);
      const activeVariantDigest = await streamAudioVariantSha256(resource.audioVariant);
      if (expectedRevision !== undefined && cachedStreamAnalysisEventRevision !== expectedRevision) return;
      if (currentStreamMediaResource()?.key !== resource.key || playingTrack?.id !== trackId ||
          nativeSnapshot?.generation !== generation || result.scope !== "wholeTrack" || result.resource?.kind !== "stream" ||
          result.resource.recordingId !== trackId || result.resource.provider !== resource.provider ||
          result.resource.sourceIdentitySha256 !== digest || (result.resource.audioVariantSha256 ?? null) !== activeVariantDigest || !Number.isFinite(result.durationSeconds) ||
          !(8 <= result.durationSeconds && result.durationSeconds <= 900) || (!result.bpm && !result.key && !result.beatGrid)) return;
      cachedStreamAnalysis = result;
      cachedStreamAnalysisOwnerKey = `${trackId}:${generation}:${resource.key}`;
    } catch {
      // An optional cache read must not interrupt playback or track changes.
    }
  }
  async function applyStreamAnalysisUpdated(event: StreamAnalysisUpdatedEvent) {
    const resource = currentStreamMediaResource();
    if (!resource || event.trackId !== playingTrack?.id || event.generation !== nativeSnapshot?.generation ||
        event.provider !== resource.provider || event.sourceId !== resource.sourceId || !event.resourceIdentity) return;
    const digest = await streamSourceIdentitySha256(resource.provider, resource.sourceId);
    const activeVariantDigest = await streamAudioVariantSha256(resource.audioVariant);
    if (currentStreamMediaResource()?.key !== resource.key || playingTrack?.id !== event.trackId ||
        nativeSnapshot?.generation !== event.generation || event.sourceIdentitySha256 !== digest ||
        (event.audioVariantSha256 ?? null) !== activeVariantDigest) return;
    // Only an event proven to belong to the active resource may fence a cache
    // read. Unrelated stale events must not strand the current initial lookup.
    const revision = ++cachedStreamAnalysisEventRevision;
    const ownerKey = `${event.trackId}:${event.generation}:${resource.key}`;
    if (event.state === "started") {
      cachedStreamAnalysis = null;
      cachedStreamAnalysisOwnerKey = ownerKey;
      return;
    }
    if (event.analysis) {
      const analysis = event.analysis;
      if (analysis.scope === "wholeTrack" && analysis.resource?.kind === "stream" &&
          analysis.resource.recordingId === event.trackId && analysis.resource.provider === event.provider &&
          analysis.resource.sourceIdentitySha256 === event.sourceIdentitySha256 &&
          (analysis.resource.audioVariantSha256 ?? null) === activeVariantDigest && (analysis.bpm || analysis.key || analysis.beatGrid)) {
        cachedStreamAnalysis = analysis;
        cachedStreamAnalysisOwnerKey = ownerKey;
        return;
      }
    }
    await readCachedStreamAnalysis(event.trackId, event.generation, resource, revision);
  }
  const waveformLocalAssetId = $derived(nativeSnapshot?.quality?.sourceKind === "localAsset" ? nativeSnapshot.quality.assetId ?? null : webWaveform ? playingTrack?.assetId ?? null : null);
  const playbackWaveformForDisplay = $derived.by(() => {
    if (playbackWaveform?.source === "local-analysis") {
      const binding = verifiedLocalWaveformBinding;
      if (!binding || binding.trackId !== waveformTrackId || binding.assetId !== waveformLocalAssetId) return null;
    }
    if (playbackWaveform?.source === "stream-analysis") {
      const resource = currentStreamMediaResource();
      const binding = playbackWaveform.resource;
      if (!resource || !binding || resource.trackId !== waveformTrackId || resource.trackId !== playbackWaveform.trackId ||
          resource.provider !== binding.provider || resource.sourceId !== binding.sourceId || binding.bindingKey !== resource.key) return null;
    }
    if (playbackWaveform?.source === "observed-playback" && currentAhead &&
        playbackWaveform.trackId === waveformTrackId && playbackWaveform.generation === waveformGeneration) {
      const bins = preferAhead(playbackWaveform.bins, currentAhead.bins);
      if (bins !== playbackWaveform.bins) return { ...playbackWaveform, bins, source: "stream-ahead" as const, complete: currentAhead.complete && bins.every(Boolean) };
    }
    return playbackWaveform;
  });
  function currentStreamWaveformMatchesPlayback(): boolean {
    const waveform = playbackWaveform;
    const resource = currentStreamMediaResource();
    return Boolean(waveform?.source === "stream-analysis" && waveform.complete && waveform.resource && resource &&
      waveform.trackId === resource.trackId && waveform.resource.provider === resource.provider && waveform.resource.sourceId === resource.sourceId &&
      waveform.resource.bindingKey === resource.key);
  }
  const completeStreamWaveformVisible = $derived.by(() => waveformEnabled && playbackWaveformForDisplay?.source === "stream-analysis" &&
    playbackWaveformForDisplay.complete && currentStreamWaveformMatchesPlayback());
  const playbackDetectionMarkers = $derived.by(() => {
    const owner = currentPlayingTrackDetectionOwner();
    const view = playingTrackDetectionView;
    if (!detectionMarkersEnabled || !owner || !samePlayingTrackDetectionOwner(owner, playingTrackDetectionOwner) || !view) return [];
    return view.observations;
  });
  // Detection records use the parent source clock for both playback engines,
  // while an excerpt scrubber starts at zero.
  const playbackDetectionMarkerSourceOffset = $derived(playingTrack?.playbackRange?.startTime ?? 0);
  let liveBpmPollStatus = $state<"warming" | "estimating" | "insufficient" | "unavailable" | "unsupported" | "waiting">("warming");
  let liveBpmPollReason = $state<string | null>(null);
  /** Locked live tempo for the beat views: follows slow drift, survives dropouts (see lib/tempo-lock.ts). Reset with every poll session. */
  const npTempoLock = new TempoLock();
  let npLocked = $state<{ estimate: LiveBpmEstimate; atMs: number } | null>(null);
  let npLockBase: LiveBpmEstimate | null = null;
  function feedTempoLock(estimate: LiveBpmEstimate | null) {
    if (estimate) npLockBase = estimate;
    const locked = npTempoLock.feed(estimate, performance.now());
    npLocked = locked && npLockBase ? lockedAsEstimate(locked, npLockBase) : null;
  }

  $effect(() => {
    const trackId = liveBpmTrackId;
    const generation = liveBpmGeneration;
    const measurementToken = liveMeasurementResourceToken;
    const measurementResource = untrack(() => liveMeasurementResource);
    const serial = seekSerial;
    const nativeSerial = liveBpmNativeSeekSerial;
    const shouldPoll = liveBpmCanPoll;
    npTempoLock.reset(); npLocked = null; npLockBase = null;
    if (!shouldPoll || generation === null || trackId === null) {
      liveBpmEstimate = null;
      liveKeyEstimate = null;
      liveBpmPollStatus = "warming";
      liveBpmPollReason = null;
      return;
    }
    let active = true;
    let inFlight = false;
    const startedAt = Date.now();
    liveBpmPollStatus = "warming";
    liveBpmPollReason = null;
    const poll = async () => {
      if (!active || inFlight) return;
      inFlight = true;
      try {
        const estimates = await call<LivePlaybackEstimates | null>("get_live_playback_estimates");
        const latestTrackId = playingTrack?.id ?? null;
        const latestGeneration = nativeSnapshot?.generation ?? null;
        const latestOwner = { generation: latestGeneration ?? -1, seekSerial: nativeSnapshot?.seekSerial ?? 0, trackId: latestTrackId ?? "" };
        if (!active || latestTrackId !== trackId || latestGeneration !== generation || seekSerial !== serial || (nativeSnapshot?.seekSerial ?? 0) !== nativeSerial || paused || !true || nativeSnapshot?.status !== "playing") return;
        const bpm = estimates?.bpm ?? null;
        const key = estimates?.key ?? null;
        const validBpm = isCurrentLiveBpmEstimate(bpm, latestOwner) ? bpm : null;
        const validKey = isCurrentLiveKeyEstimate(key, latestOwner) ? key : null;
        liveBpmEstimate = validBpm;
        liveBpmReceivedAt = performance.now();
        feedTempoLock(validBpm);
        liveKeyEstimate = validKey;
        if (validBpm || validKey) {
          void persistLiveMeasurementUpdate(measurementResource, { bpm: validBpm, key: validKey }, nativeSnapshot?.position ?? null);
        }
        liveBpmPollStatus = validBpm || validKey ? "estimating"
          : Date.now() - startedAt < 15000 ? "warming" : "insufficient";
      } catch {
        if (active) { liveBpmEstimate = null; feedTempoLock(null); liveKeyEstimate = null; liveBpmPollStatus = "unavailable"; }
      } finally { inFlight = false; }
    };
    void poll();
    // Twelve-second analysis windows need only half-window refreshes.
    const timer = window.setInterval(() => void poll(), 6000);
    return () => {
      active = false;
      window.clearInterval(timer);
      liveBpmEstimate = null;
      liveKeyEstimate = null;
    };
  });
  let lastSourceFailureKey="";
  const autoplayMetadataLookup = createAutoplayMetadataLookup(id => call<Track[]>("get_tracks", {ids:[id]}));
  let lastSkippedTrackFailureKey="";
  function safeNativeFailurePart(value: unknown, fallback: string): string {
    if (typeof value !== "string" || !value.trim()) return fallback;
    return truncateAtSentence(value.replace(/[\u0000-\u001f\u007f]/g, " ")
      .replace(/\b(?:https?|ftp):\/\/[^\s<>"']+/gi, "[source]")
      .replace(/\b(bearer|token|access[_-]?token|refresh[_-]?token|password|authorization|api[_-]?key)\b\s*[:=]?\s*[^\s,;]+/gi, "$1=[redacted]")
      .replace(/(?:[A-Za-z]:\\|\/(?:home|Users|tmp|var|private|Volumes)\/)[^\s<>"']+/g, "[path]")
      .trim()) || fallback;
  }
  function nativeFailureMessage(failure: NativePlaybackFailure | null | undefined): string {
    if (!failure) return "";
    const artist = safeNativeFailurePart(failure.artist, "Unknown artist");
    const title = safeNativeFailurePart(failure.title, "Unknown recording");
    if (failure.provider === "radio_song" && /^(No audio results were returned|Audio results were found)/.test(failure.reason)) {
      return `Could not play ${artist} — ${title}. Burrata couldn't verify a standalone recording from the radio identification.`;
    }
    const reason = safeNativeFailurePart(failure.reason, "No playable audio source was found. Check local files or choose another source.");
    return `Could not play ${artist} — ${title}: ${reason}`;
  }
  function nativeSkipMessage(failure: NativePlaybackFailure): string {
    const artist = safeNativeFailurePart(failure.artist, "");
    const title = safeNativeFailurePart(failure.title, "Unknown recording");
    const reason = safePreviewError(failure.terminalMessage ?? failure.reason, "No playable audio source was found.");
    return plainSkipMessage(title, artist || null, reason);
  }
  function failedRecordingSearch(failure: NativePlaybackFailure | null | undefined) {
    if (!failure || !failure.title.trim()) return "";
    const category = classifyPlaybackFailure(failure.reason).category;
    if (category !== "no_match" && category !== "recording_identity_mismatch") return "";
    const track = failure.trackId ? queueTracks.find(track => track.id === failure.trackId) : undefined;
    return youtubeSearchText(failure.title, failure.artist, track?.version);
  }
  // Timeouts and refused access: let the user pick a different source for the track.
  function anotherSourceQuery(failure: NativePlaybackFailure | null | undefined) {
    if (!failure || !failure.title.trim() || !failureOffersAnotherSource(failure.reason)) return "";
    const track = failure.trackId ? queueTracks.find(track => track.id === failure.trackId) : undefined;
    return youtubeSearchText(failure.title, failure.artist, track?.version);
  }
  const currentFailureAnotherSource = $derived(anotherSourceQuery(nativeSnapshot?.diagnostics?.lastSourceFailure));
  const skippedFailureAnotherSource = $derived(anotherSourceQuery(nativeSnapshot?.diagnostics?.lastSkippedTrackFailure));
  function youtubeSearchText(title: string, artist?: string | null, version?: string | null) {
    const safeTitle = safeNativeFailurePart(title, "");
    const safeVersion = safeNativeFailurePart(version, "");
    return [
      safeNativeFailurePart(artist, ""),
      safeTitle,
      safeVersion && !safeTitle.toLowerCase().includes(safeVersion.toLowerCase()) ? safeVersion : "",
    ].filter(Boolean).join(" ");
  }
  async function openRegularYouTubeSearch(searchText: string) {
    if (!searchText) return;
    showFullNowPlaying = false;
    const request = navigationRequest;
    rememberRoute();
    const youtubeReady = availableSources.some(source => source.id === "youtube"
      && source.enabled === true && source.kinds?.includes("track"));
    await navigate("search", false, true, { waitForSearchSources: !youtubeReady });
    if (view !== "search" || navigationRequest !== request + 1) return;
    searchNavigationSnapshotKey = null;
    query = searchText;
    catalogSearchSource = "youtube";
    catalogSearchKind = "all";
    catalogSearchRequest++;
    searchRelease = null;
    searchReleaseTracks = [];
    searchReleaseRequest++;
  }
  const currentFailureYouTubeQuery = $derived(failedRecordingSearch(nativeSnapshot?.diagnostics?.lastSourceFailure));
  const skippedFailureYouTubeQuery = $derived(failedRecordingSearch(nativeSnapshot?.diagnostics?.lastSkippedTrackFailure));
  let skipNoticeNeedsYtDlp = $state(false);
  let snapshotSkippedTrackId: string | null = null;
  let skipNoticePlayAnyway = $state<{trackId:string;offer:PlayAnywayOffer}|null>(null);
  let playAnywayBusy = $state(false);
  const playerErrorPlayAnyway = $derived.by(() => {
    const failure = nativeSnapshot?.diagnostics?.lastSourceFailure;
    const offer = playAnywayOffer(failure);
    return offer && failure?.trackId ? { trackId: failure.trackId, offer } : null;
  });
  // Explicit user override: remember the offered, unverified source for this
  // recording, then play it. The backend rejects offers it did not make.
  async function playAnyway(trackId: string, offer: PlayAnywayOffer, fromSkip: boolean) {
    if (playAnywayBusy) return;
    playAnywayBusy = true;
    try {
      await call("choose_play_anyway_source", { trackId, candidateId: offer.candidateId });
      if (fromSkip) {
        skipNoticePlayAnyway = null;
        const index = queueTracks.findIndex(track => track.id === trackId);
        if (index >= 0) playQueueIndex(index);
        else setNotice("Saved your source choice. It plays the next time you play this recording.", "transient");
      } else if (playingTrack?.id === trackId) {
        await nativeCommand({action:"resume"});
      }
    } catch (failure) {
      error = failure instanceof Error ? failure.message : String(failure);
    } finally {
      playAnywayBusy = false;
    }
  }
  // YouTube support (yt-dlp) state: pushed by the backend after every check,
  // automatic install and manual change.
  let ytSupport = $state<YoutubeSupportStatus | null>(null);
  let ytUpdateBusy = $state(false);
  let ytUpdateProgress = $state<YoutubeUpdateProgress | null>(null);
  const settingsSummaries = $derived.by((): Partial<Record<SettingsCategory, string>> => {
    const on = (value: boolean | undefined, name: string) => `${name} ${value ? "on" : "off"}`;
    return {
      general: `Theme ${settings.theme ?? "system"}`,
      playback: [on(settings.crossfadeEnabled, "Crossfade"), `matching ${settings.matchingLevel === "flexible" ? "flexible" : "strict"}`].join(", "),
      library: settings.playlistMirroringEnabled ? "Playlist files kept in sync" : "Favorites, playlists, backup",
      downloads: settings.musicDirectory ? `Saving to ${settings.musicDirectory.split("/").filter(Boolean).pop() ?? settings.musicDirectory}` : "No music folder set",
      connections: [`Sharing ${sharing === "off" ? "off" : sharing === "party" ? "party" : "on"}`, settingsDeviceCount === null ? "" : `${settingsDeviceCount} ${settingsDeviceCount === 1 ? "device" : "devices"}`, soulseekConfigured ? "Soulseek connected" : ""].filter(Boolean).join(", "),
      advanced: ytSupportBadge ? "YouTube support update available" : "Tools, diagnostics, support",
    };
  });
  const ytSupportBadge = $derived(youtubeSupportNeedsAttention(ytSupport));
  const ytUpdateLabel = $derived(ytUpdateBusy ? youtubeProgressLabel(ytUpdateProgress) : "Update YouTube support");
  onMount(() => {
    if (!desktop()) return;
    let disposed = false;
    let unlisten: (() => void) | undefined;
    void listen<YoutubeSupportStatus>("youtube-support-state", ({ payload }) => { ytSupport = payload; })
      .then(stop => { if (disposed) stop(); else unlisten = stop; }).catch(() => {});
    return () => { disposed = true; unlisten?.(); };
  });
  /** Check, install the stable release, then retry what failed. No trip through Settings. */
  async function updateYoutubeSupportAndRetry(retry: () => void) {
    if (ytUpdateBusy) return;
    ytUpdateBusy = true;
    ytUpdateProgress = { stage: "checking" };
    try {
      const outcome = await updateYoutubeSupport({ call, listen, onProgress: progress => { ytUpdateProgress = progress; } });
      setNotice(youtubeOutcomeMessage(outcome), outcome.kind === "failed" ? "persistent" : "transient");
      if (outcome.kind === "updated") retry();
    } finally {
      ytUpdateBusy = false;
      ytUpdateProgress = null;
    }
  }
  function retrySkippedTrack() {
    const trackId = snapshotSkippedTrackId;
    const index = trackId ? queueTracks.findIndex(track => track.id === trackId) : -1;
    if (index >= 0) playQueueIndex(index);
  }
  function openYtDlpTroubleshooting() {
    showFullNowPlaying = false;
    settingsCategory = "advanced"; settingsHome = false;
    void navigate("settings");
  }
  function applyNativeSnapshot(snapshot: NativePlaybackSnapshot) {
    const previousNativeSnapshot = nativeSnapshot;
    // A state-only tick must not replace a selected queue page or fetch it again.
    // Keep the displayed occurrences and their IDs together until the queue changes.
    const preferredOffset = previousNativeSnapshot?.queueRevision === snapshot.queueRevision ? queueOffset : 0;
    const wantedQueueOffset = queuePageOffsetForSnapshot(preferredOffset, snapshot.queueTotal ?? snapshot.queue.length, snapshot.queueOffset ?? 0);
    if (previousNativeSnapshot && wantedQueueOffset > 0 && wantedQueueOffset === previousNativeSnapshot.queueOffset && !snapshot.queueOffset) {
      snapshot = {...snapshot, queue:previousNativeSnapshot.queue, queueEntryIds:previousNativeSnapshot.queueEntryIds,
        queueUserQueuedEntryIds:previousNativeSnapshot.queueUserQueuedEntryIds,
        queueLoudnessContexts:previousNativeSnapshot.queueLoudnessContexts,
        queueOffset:wantedQueueOffset, queueLimit:previousNativeSnapshot.queueLimit,
        queueHasMore:previousNativeSnapshot.queueHasMore};
    }
    nativeSnapshot = snapshot;
    announceQueueUndo(snapshot.queueUndo);
    const failure=snapshot.diagnostics?.lastSourceFailure;
    const skippedFailure=snapshot.diagnostics?.lastSkippedTrackFailure;
    const failureMessage=nativeFailureMessage(failure);
    if(failure){lastSourceFailureKey=failureMessage;if(snapshot.status === "failed")clearPlaybackSkipNotice();}
    else lastSourceFailureKey="";
    if(skippedFailure){
      const skippedMessage=nativeSkipMessage(skippedFailure);
      const isNew=skippedMessage!==lastSkippedTrackFailureKey;
      lastSkippedTrackFailureKey=skippedMessage;
      skipNoticeNeedsYtDlp=failureNeedsYtDlpUpdate(skippedFailure);snapshotSkippedTrackId=skippedFailure.trackId??null;
      {const offer=playAnywayOffer(skippedFailure);skipNoticePlayAnyway=offer&&skippedFailure.trackId?{trackId:skippedFailure.trackId,offer}:null;}
      if(!failure && isNew)setNotice(skippedMessage, "persistent", "playbackSkip");
    }else {lastSkippedTrackFailureKey="";skipNoticeNeedsYtDlp=false;skipNoticePlayAnyway=null;clearPlaybackSkipNotice();}
    nativeEngineEnabled=snapshot.engine==="native";nativePlaybackStatus=snapshot.status;nativePlaybackGeneration=snapshot.generation;nativeNaturalQueueEnd=snapshot.naturalQueueEnd===true;
    if (snapshot.engine !== "native") return;
    const snapshotTrack = snapshot.track ? {...autoplayMetadataLookup.peek(autoplayTrackWithLibraryMetadata(snapshot.track, tracks)),favorite:isFavorite(snapshot.track)} : null;
    const assetId = nativeCoverAssetId(snapshot);
    const previousAssetId = nativeCoverAssetId(previousNativeSnapshot);
    if (snapshotTrack) {
      const source = snapshotTrack.artworkUrl;
      const nativePath = snapshot.track?.artworkFilePath;
      const embedded = assetId ? embeddedArtworkCache.get(assetId)?.cover : undefined;
      const cached = nativePath ? { path: nativePath, url: playable(nativePath) }
        : embedded ?? (source ? artworkCache.get(source) : undefined);
      if (cached) {
        if (source && !embedded) artworkCache.set(source,cached);
        artworkFilePaths.set(snapshotTrack.id,cached.path);
        snapshotTrack.artworkUrl=cached.url;
      } else if (assetId !== previousAssetId) {
        artworkFilePaths.delete(snapshotTrack.id);
      }
    }
    if (snapshotTrack && !snapshotTrack.artist.trim()) {
      void autoplayMetadataLookup.load(snapshotTrack).then(hydrated => {
        if (!hydrated.artist.trim() || nativeSnapshot?.generation !== snapshot.generation || nativeSnapshot?.entryId !== snapshot.entryId || playingTrack?.id !== snapshotTrack.id) return;
        playingTrack = autoplayTrackWithLibraryMetadata(playingTrack, [hydrated]);
      });
    }
    const oldTrack = playingTrack?.id;
    if(oldTrack !== snapshotTrack?.id) { currentRadioSong=null; radioOccurrence=null; radioOccurrenceId=null; }
    const radio = snapshot.radioNowPlaying as {id?:string;title?:string;artist?:string;stationName?:string;track?:Track|null;metadata?:RadioTrackMetadata|null}|null|undefined;
    const radioMetadata = radio?.metadata;
    playingTrack = snapshotTrack && capabilities().web && isStationPlaybackTrack(snapshotTrack)
      ? webRadioTrack(snapshotTrack, snapshot.radioNowPlaying)
      : snapshotTrack && radioMetadata ? {
      ...snapshotTrack,
      title:radioMetadata.title || radio?.title || snapshotTrack.title, artist:radioMetadata.artist || radio?.artist || snapshotTrack.artist,
      album:radioMetadata.album ?? snapshotTrack.album, artworkUrl:radioMetadata.artworkUrl ?? snapshotTrack.artworkUrl,
      sourceUrl:radioMetadata.sourceUrl || snapshotTrack.sourceUrl,
      provenance:{...(snapshotTrack.provenance as Record<string,unknown>),radioStationName:radio?.stationName,radioMetadata,radioStationId:radioMetadata.stationId},
    } : snapshotTrack;
    const radioSong = typeof radio?.id === "string" ? radioSongTrackFromSnapshot({...radio, id: radio.id}) : null;
    currentRadioSong = snapshotTrack && isStationPlaybackTrack(snapshotTrack) && radioSong
      ? { ...radioSong, favorite: isFavorite(radioSong) }
      : null;
    radioSessionId = typeof snapshot.radioSessionId === "string" ? snapshot.radioSessionId : null;
    radioSessionStationId = typeof radioMetadata?.stationId === "string" ? radioMetadata.stationId : snapshot.radioQueueHistory?.[0]?.stationId ?? null;
    radioOccurrenceId = typeof snapshot.radioOccurrenceId === "string" ? snapshot.radioOccurrenceId : null;
    radioQueueHistory = (snapshot.radioHistory ?? []).flatMap((item) => {
      if (!item || typeof item !== "object") return [];
      const entry = item as {id?:unknown;track?:unknown;playedAt?:unknown;stationName?:unknown};
      if (typeof entry.id !== "string" || !entry.track || typeof entry.track !== "object") return [];
      return [{id:entry.id,track:entry.track as Track,playedAt:typeof entry.playedAt === "string" ? entry.playedAt : "",stationName:typeof entry.stationName === "string" ? entry.stationName : "Radio"}];
    });
    sessionRadioQueueHistory = (snapshot.radioQueueHistory ?? []).flatMap((item) => {
      if (!item || typeof item !== "object") return [];
      const entry = item as {id?:unknown;occurrenceId?:unknown;sessionId?:unknown;stationId?:unknown;track?:unknown;playedAt?:unknown;stationName?:unknown};
      if (typeof entry.id !== "string" || typeof entry.sessionId !== "string" || typeof entry.stationId !== "string" || !entry.track || typeof entry.track !== "object") return [];
      return [{id:entry.id,occurrenceId:typeof entry.occurrenceId === "string" ? entry.occurrenceId : entry.id,sessionId:entry.sessionId,stationId:entry.stationId,track:entry.track as Track,playedAt:typeof entry.playedAt === "string" ? entry.playedAt : "",stationName:typeof entry.stationName === "string" ? entry.stationName : "Radio"}];
    });
    playingCandidate = snapshot.candidate;
    const snapshotOffset=Number.isSafeInteger(snapshot.queueOffset)&&snapshot.queueOffset!>=0?snapshot.queueOffset!:0;
    if (lastNativeQueue !== snapshot.queue) {
      lastNativeQueue = snapshot.queue;
      queueTracks = snapshot.queue.map(track=>({...track,favorite:isFavorite(track)}));
    }
    queueTotal = Number.isSafeInteger(snapshot.queueTotal) && snapshot.queueTotal! >= 0 ? snapshot.queueTotal! : snapshot.queue.length;
    queueLimit=Number.isSafeInteger(snapshot.queueLimit)&&snapshot.queueLimit!>0?snapshot.queueLimit!:50;
    queueOffset = snapshotOffset;
    if (queueOffset === 0 && queueTotal === snapshot.queue.length && snapshot.currentIndex < snapshot.queue.length && Array.isArray(snapshot.queueEntryIds) && snapshot.queueEntryIds.length === snapshot.queue.length) {
      playbackQueue.restore({
        tracks: snapshot.queue, entryIds: snapshot.queueEntryIds, currentIndex: snapshot.currentIndex,
        repeat: snapshot.repeat === "all" || snapshot.repeat === "one" ? snapshot.repeat : "off",
        ...(snapshot.queueLoudnessContexts ? { queueLoudnessContexts: snapshot.queueLoudnessContexts } : {}),
      });
    }
    queueIndex = snapshot.currentIndex;
    persistNativeQueueCheckpoint(snapshot);
    paused = snapshot.paused; position = snapshot.position; duration = snapshot.duration;
    volume = snapshot.volume; repeatMode = (snapshot.repeat === "all" || snapshot.repeat === "one" ? snapshot.repeat : "off");
    shuffleEnabled = snapshot.shuffle;
    bufferingAudio = snapshot.status === "buffering";
    previewStatus = failureMessage || snapshot.playerMessage || (snapshot.status === "paused" ? "Paused" : snapshot.status === "playing" ? "Playing" : "");
    preview = snapshot.track ? { kind: "native", url: snapshot.track.sourceUrl, canSeek: snapshot.canSeek, canVolume: snapshot.canVolume, canAutoplay: true, isExcerpt: Boolean(snapshot.track.playbackRange), provider: snapshot.candidate?.provider, audioCodec: snapshot.quality?.codec, audioBitrateKbps: snapshot.quality?.bitrateKbps } : null;
    persistNativePositionBookmark(snapshot, previousNativeSnapshot);
    if (snapshot.track && !snapshot.track.artworkFilePath && (oldTrack !== snapshot.track.id || assetId !== previousAssetId)) {
      const track = snapshot.track;
      if (assetId || track.artworkUrl) {
        const isCurrent = () => playingTrack?.id === track.id && nativeCoverAssetId(nativeSnapshot) === assetId &&
          !nativeSnapshot?.track?.artworkFilePath;
        void cacheCover(track, assetId, isCurrent);
      }
    }
    if (snapshotTrack) selected = snapshotTrack;

    // Native history is recorded by Rust at the first real output audio frame.
    // Refresh once for this generation/queue occurrence, after the write has
    // had a chance to finish; the delayed callback rechecks the same owner.
    const firstAudioMs = snapshot.diagnostics?.firstAudioMs;
    const trackId = snapshot.trackId;
    const owner = snapshot.status === "playing" && !snapshot.paused && firstAudioMs != null && typeof trackId === "string"
      ? JSON.stringify([snapshot.generation, snapshot.entryId, trackId, snapshot.diagnostics?.operationId])
      : "";
    if (pendingNativeHistorySummaryOwner && owner !== pendingNativeHistorySummaryOwner) {
      if (nativeHistorySummaryTimer !== null) clearTimeout(nativeHistorySummaryTimer);
      nativeHistorySummaryTimer = null;
      pendingNativeHistorySummaryOwner = "";
    }
    if (owner && typeof trackId === "string" && owner !== lastNativeHistorySummaryOwner && owner !== pendingNativeHistorySummaryOwner) {
      const generation = snapshot.generation, entryId = snapshot.entryId, ownedTrackId = trackId;
      pendingNativeHistorySummaryOwner = owner;
      nativeHistorySummaryTimer = setTimeout(() => {
        nativeHistorySummaryTimer = null;
        if (pendingNativeHistorySummaryOwner !== owner) return;
        pendingNativeHistorySummaryOwner = "";
        lastNativeHistorySummaryOwner = owner;
        void refreshTrackLibrarySummaryFor(ownedTrackId, () => {
          const current = nativeSnapshot;
          return current?.engine === "native" &&
            current.generation === generation && current.entryId === entryId && current.trackId === ownedTrackId &&
            current.diagnostics?.firstAudioMs != null;
        });
      }, 200);
    }
  }
  async function loadQueuePage(offset: number) {
    const snapshot = nativeSnapshot;
    if (!snapshot || snapshot.queueRevision === undefined || queueTotal === 0) return;
    const limit = queueLimit;
    const bounded = Math.floor(Math.max(0, Math.min(offset, queueTotal - 1)) / limit) * limit;
    const request = ++queuePageRequest;
    if (bounded === queueOffset) return;
    try {
      const page = await call<NativePlaybackSnapshot>("playback_state", {offset: bounded, limit});
      const current = nativeSnapshot;
      if (request !== queuePageRequest || !current || current.queueRevision !== snapshot.queueRevision ||
          page?.engine !== "native" || page.queueRevision !== current.queueRevision ||
          page.queueOffset !== bounded || page.queueTotal !== queueTotal ||
          page.queue.length !== Math.min(limit, queueTotal - bounded) ||
          page.queueEntryIds?.length !== page.queue.length) return;
      // A page response may carry older playback state than the last event.
      nativeSnapshot = {...current, queue: page.queue, queueEntryIds: page.queueEntryIds,
        queueOffset: bounded, queueLimit: limit, queueHasMore: page.queueHasMore,
        queueUserQueuedEntryIds: page.queueUserQueuedEntryIds, queueLoudnessContexts: page.queueLoudnessContexts};
      queueOffset = bounded;
      lastNativeQueue = page.queue;
      queueTracks = page.queue.map(track => ({...track, favorite: isFavorite(track)}));
    } catch (failure) {
      if (request === queuePageRequest && nativeSnapshot?.queueRevision === snapshot.queueRevision) error = String(failure);
    }
  }
  function applyNativePosition(event: NativePositionEvent) {
    if (nativeSnapshot && (event.chapter !== undefined && JSON.stringify(event.chapter) !== JSON.stringify(nativeSnapshot.chapter) ||
        event.quality !== undefined && JSON.stringify(event.quality) !== JSON.stringify(nativeSnapshot.quality))) nativeSnapshot = {
      ...nativeSnapshot,
      ...(event.revision !== undefined ? {revision:event.revision} : {}),
      ...(event.chapter !== undefined ? {chapter:event.chapter} : {}),
      ...(event.quality !== undefined ? {quality:event.quality} : {}),
    };
    position = event.position;
    if (event.duration !== undefined) duration = event.duration;
    if (event.buffering !== undefined) bufferingAudio = event.buffering;
    if (nativeSnapshot?.engine === "native" && nativeSnapshot.generation === event.generation) {
      persistNativePositionBookmark({ ...nativeSnapshot, position: event.position, ...(event.duration !== undefined ? { duration: event.duration } : {}) });
    }
  }
  function persistNativeQueueCheckpoint(snapshot: NativePlaybackSnapshot) {
    // The host owns durable manifest queues. Never checkpoint a single page as the whole queue.
    if ((snapshot.queueTotal ?? snapshot.queue.length) > snapshot.queue.length) return;
    if (snapshot.engine !== "native" ||
        !Array.isArray(snapshot.queueEntryIds) || snapshot.queueEntryIds.length !== snapshot.queue.length ||
        !Number.isInteger(snapshot.currentIndex) || (snapshot.queue.length > 0
          ? snapshot.currentIndex < 0 || snapshot.currentIndex >= snapshot.queue.length
          : snapshot.currentIndex !== -1 && snapshot.currentIndex !== 0)) return;
    const isEmpty = snapshot.queue.length === 0;
    const currentEntryId = isEmpty ? null : snapshot.entryId ?? snapshot.queueEntryIds[snapshot.currentIndex];
    if (!isEmpty && (!currentEntryId || snapshot.queueEntryIds[snapshot.currentIndex] !== currentEntryId)) return;
    const revision = Number.isSafeInteger(snapshot.queueRevision) && Number(snapshot.queueRevision) >= 0
      ? Number(snapshot.queueRevision) : null;
    const repeat = snapshot.repeat === "all" || snapshot.repeat === "one" ? snapshot.repeat : "off";
    const previous = lastNativeQueueCheckpoint;
    const sameRevisionOwner = previous !== null && revision !== null && previous.revision === revision &&
      previous.index === snapshot.currentIndex && previous.entryId === currentEntryId && previous.repeat === repeat;
    if (sameRevisionOwner) return;
    const contextEntryIds = Object.keys(snapshot.queueLoudnessContexts ?? {}).sort();
    const sameLegacyOwner = previous !== null && revision === null && previous.revision === null &&
      previous.index === snapshot.currentIndex && previous.entryId === currentEntryId && previous.repeat === repeat &&
      previous.trackIds.length === snapshot.queue.length && previous.trackIds.every((id, index) => id === snapshot.queue[index]?.id) &&
      previous.entryIds.length === snapshot.queueEntryIds.length && previous.entryIds.every((id, index) => id === snapshot.queueEntryIds?.[index]) &&
      previous.contextEntryIds.length === contextEntryIds.length && previous.contextEntryIds.every((id, index) => id === contextEntryIds[index]);
    if (sameLegacyOwner) return;
    if (!savePlaybackQueue(playbackQueue)) return;
    lastNativeQueueCheckpoint = {
      revision, index: snapshot.currentIndex, entryId: currentEntryId, repeat,
      trackIds: snapshot.queue.map(track => track.id), entryIds: [...snapshot.queueEntryIds], contextEntryIds,
    };
  }
  function persistNativePositionBookmark(snapshot: NativePlaybackSnapshot, previous: NativePlaybackSnapshot | null = nativeSnapshot) {
    if (snapshot.engine !== "native" || !snapshot.track || playingRadioStation || snapshot.radioNowPlaying ||
        typeof snapshot.entryId !== "string" || !snapshot.entryId) return;
    const track = snapshot.track;
    // Native chapter positions are relative to their chapter; the WebView
    // startup bookmark is absolute within the source recording.
    const absolutePosition = chapterAbsolutePosition(track, snapshot.position);
    const now = Date.now();
    const nativeSeekSerial = Number.isSafeInteger(snapshot.seekSerial) && Number(snapshot.seekSerial) >= 0
      ? Number(snapshot.seekSerial) : 0;
    const checkpoint = {
      trackId: track.id, entryId: snapshot.entryId, generation: snapshot.generation,
      seekSerial: nativeSeekSerial, position: absolutePosition, now,
      paused: snapshot.paused, radio: false,
      // Chapter snapshots report the chapter's length; the bookmark describes the whole recording.
      duration: track.playbackRange ? undefined : snapshot.duration > 0 ? snapshot.duration : track.id === resumeTrackId ? resumeDuration : undefined,
    };
    const force = (snapshot.paused && previous?.paused !== true) ||
      (previous?.seekSerial !== undefined && nativeSeekSerial !== previous.seekSerial) ||
      (previous?.entryId !== undefined && snapshot.entryId !== previous.entryId);
    if (!shouldPersistNativePositionBookmark(checkpoint, lastNativeBookmarkOwner, force)) return;
    try {
      localStorage.setItem(PLAYBACK_POSITION_KEY, JSON.stringify(createNativePositionBookmark(checkpoint)));
      lastNativeBookmarkOwner = {
        trackId: track.id, entryId: snapshot.entryId, generation: snapshot.generation,
        seekSerial: nativeSeekSerial, savedAt: now, paused: snapshot.paused,
      };
      lastPersistedPlaybackPosition = { trackId: track.id, position: absolutePosition, savedAt: now };
    } catch { /* Storage quota must not interrupt native playback. */ }
  }
  // Starting a list that discards several upcoming tracks offers one Undo,
  // which restores the previous queue, current track and position exactly.
  let announcedQueueUndoToken = "";
  let queueUndoToken = $state("");
  function announceQueueUndo(undo: NativePlaybackSnapshot["queueUndo"]) {
    const token = undo && typeof undo.token === "string" ? undo.token : "";
    if (!token) {
      if (queueUndoToken && noticeState.owner === "queueUndo") setNotice("");
      queueUndoToken = "";
      return;
    }
    queueUndoToken = token;
    if (token === announcedQueueUndoToken) return;
    announcedQueueUndoToken = token;
    const added = undo?.addedCount ?? 0;
    if (Number.isSafeInteger(added) && added > 0) {
      setNotice(`Queued ${added} tracks.`, "transient", "queueUndo");
      return;
    }
    const count = undo?.droppedCount ?? 0;
    const from = undo!.contextName ? ` from ${undo!.contextName}` : "";
    setNotice(`Replaced ${count} upcoming ${count === 1 ? "track" : "tracks"}${from}.`, "transient", "queueUndo");
  }
  // With the queue open, its Undo notice is shown inside the panel so the
  // floating toast never covers queue rows.
  const queueUndoInPanel = $derived(showQueue && noticeState.owner === "queueUndo" && Boolean(notice));
  async function undoQueueReplacement() {
    const token = queueUndoToken;
    if (!token) return;
    queueUndoToken = "";
    setNotice("");
    const restored = await nativeCommand({ action: "restore_queue", token });
    const undo = nativeSnapshot?.queueUndo;
    if (!restored && announcedQueueUndoToken === token) {
      announcedQueueUndoToken = "";
      if (undo?.token === token && !notice) announceQueueUndo(undo);
    }
  }
  // A radio-identified song has no catalog credits; the shared service step resolves it to its catalog recording
  // before it is queued or played (cached per song, so repeated taps are instant).
  const radioSongResolutions = new Map<string, Track>();
  async function withCatalogRadioSongs(tracks: Track[]): Promise<Track[]> {
    if (!tracks.some(track => track.provider === "radio_song")) return tracks;
    return Promise.all(tracks.map(async track => {
      if (track.provider !== "radio_song" || (track.provenance as { catalog?: { verified?: boolean } } | null)?.catalog?.verified === true) return track;
      const cached = radioSongResolutions.get(track.id);
      if (cached) return cached;
      const result = await call<{ status: string; track?: Track }>("resolve_radio_song", { track }).catch(() => null);
      if (result?.status !== "resolved" || !result.track) return track;
      radioSongResolutions.set(track.id, result.track);
      return result.track;
    }));
  }
  async function nativeCommand(command: Parameters<NativePlaybackBridge["command"]>[0]) {
    if ((command.action === "play" || command.action === "queue") && Array.isArray((command as { tracks?: Track[] }).tracks)) {
      command = { ...command, tracks: await withCatalogRadioSongs((command as { tracks: Track[] }).tracks) } as typeof command;
    }
    const restoresReplacement = command.action === "restore_queue" && nativeSnapshot?.queueUndo?.token === command.token
      && Boolean(nativeSnapshot?.queueUndo?.droppedCount);
    if (["play", "select", "pause", "resume", "stop", "next", "previous", "seek", "restore"].includes(command.action)
      || restoresReplacement
      || (command.action === "queue" && command.mode === "replace")) {
      cancelPendingArtistPlayback();
    }
    try {
      await nativeBridge.command(command);
      return true;
    } catch (failure) {
      error = String(failure);
      return false;
    }
  }
  let scrollTop = $state(0),
    viewportHeight = $state(600),
    playlistIntroHeight = $state(0),
    playlistSearchHeight = $state(0);
  const phone = $derived(isPhone());
  const rowHeight = $derived(phone ? 56 : 60),
    overscan = 8;

  const previewRequests = new LatestRequest();
  let nativeResolutionGeneration = $state<number | null>(null);
  let audioStartupGeneration = 0;
  const ARTIST_LOCAL_MATCH_WAIT_MS = 125;
  let pendingArtistPlayback = $state<AbortController | null>(null);
  let artistPlaybackMatchRevision = 0;
  const preparedNoLocalArtistMatches = new Map<string, number>();
  function cancelPendingArtistPlayback() {
    const request = untrack(() => pendingArtistPlayback);
    if (!request) return;
    pendingArtistPlayback = null;
    request.abort();
  }
  function nextPreviewRequest() {

    cancelPendingArtistPlayback();
    const requestGeneration = previewRequests.next();
    nativeResolutionGeneration = null;
    audioStartupGeneration++;
    if (desktop()) void call("cancel_playback_resolution", {requestGeneration}).catch(() => {});
    return requestGeneration;
  }
  let audioRecovery: Promise<void> | null = null;
  let activeAutomationPlayback: string | null = null;
  const queuedPlaybackOwners = new Map<string, string>();
  const queuedPlaybackOutbox = createQueuedPlaybackOutbox((request, outcome) =>
    call<{ accepted: boolean }>("automation_queued_playback_update", {
      operationId: request.operationId,
      requestId: request.requestId,
      status: outcome.status,
      detail: outcome.detail,
    }),
  );
  type QueuedAcceptanceEnvelope = ReturnType<typeof automationPlaybackSnapshot>;
  const queuedAcceptanceWaiters = new Map<string, {
    requestId: string;
    resolve: (envelope: QueuedAcceptanceEnvelope) => void;
    reject: (error: Error) => void;
  }>();
  function rejectQueuedAcceptance(owner: string) {
    const waiter = queuedAcceptanceWaiters.get(owner);
    if (!waiter) return;
    queuedAcceptanceWaiters.delete(owner);
    waiter.reject(new Error("Playback acceptance was cancelled or superseded"));
  }

  let queuedPlaybackPrepareIntent: QueuedPlayRequest | null = null;
  let queuedPausedOwner: string | null = null;

  function retireQueuedPreparation(status: "cancelled" | "superseded") {
    const request = queuedPlaybackPrepareIntent;
    if (!request) return;
    queuedPlaybackPrepareIntent = null;
    void queuedPlaybackOutbox.publish(request, {
      status,
      detail: { currentGeneration: playbackRunGeneration },
    }).catch(() => {});
  }

  function queuedOwnerForResume(fallback: string | null = null): string | null {
    return activeAutomationPlayback && queuedPlaybackOwners.has(activeAutomationPlayback)
      ? activeAutomationPlayback : fallback;
  }

  function reportQueuedPlaybackPhase(status: "paused" | "playing" | "failed") {
    const owner = queuedOwnerForResume();
    if (!owner) return;
    const transport = queuedPlaybackOwners.get(owner)!;
    queuedPausedOwner = status === "paused" ? owner : null;
    void queuedPlaybackOutbox.publish({
      operationId: owner,
      requestId: transport,
      trackIds: [],
    }, {
      status,
      detail: {
        currentGeneration: playbackRunGeneration,
        entryId: nativeSnapshot?.entryId ?? null,
        reason: status === "failed" ? previewStatus : null,
      },
    }).catch(() => {});
  }

  function setAutomationPlaybackOwner(owner: string | null, preservePreparation = false) {
    const previous = activeAutomationPlayback;
    if (!preservePreparation && queuedPlaybackPrepareIntent &&
        owner !== queuedPlaybackPrepareIntent.operationId && (previous !== owner || owner === null)) {
      retireQueuedPreparation(owner ? "superseded" : "cancelled");
    }
    activeAutomationPlayback = owner;
    if (previous !== owner && queuedPausedOwner === previous) queuedPausedOwner = null;
    if (previous && previous !== owner) {
      rejectQueuedAcceptance(previous);
      const transport = queuedPlaybackOwners.get(previous);
      if (transport) {
        queuedPlaybackOwners.delete(previous);
        void queuedPlaybackOutbox.publish({
          operationId: previous,
          requestId: transport,
          trackIds: [],
        }, {
          status: owner ? "superseded" : "cancelled",
          detail: { currentGeneration: playbackRunGeneration },
        }).catch(() => {});
      }
    }
  }

  function cancelQueuedPlayback(request: { operationId: string; requestId?: string }) {
    const preparing = queuedPlaybackPrepareIntent;
    if (preparing?.operationId === request.operationId &&
        (!request.requestId || preparing.requestId === request.requestId)) {
      retireQueuedPreparation("cancelled");
    }
    const transport = queuedPlaybackOwners.get(request.operationId);
    if (!transport || request.requestId && request.requestId !== transport ||
        activeAutomationPlayback !== request.operationId) return;
    nextPreviewRequest();
    paused = true;
    const sessionId = preview?.sessionId;
    // Cancelling an older owner must preserve a separately validated preparation.
    setAutomationPlaybackOwner(null, true);
  }

  async function handleQueuedPlayback(request: QueuedPlayRequest) {

    return; // Native queued jobs are owned by the backend.

  }

  let selectionRequest = 0,
    navigationRequest = 0,
    searchRequest = 0,
    autoTimer: ReturnType<typeof setTimeout> | undefined;
  let activeContext = "0:charts:";
  let contexts = new Map<
    string,
    {
      tracks: Track[];
      selected: Track | null;
      filter: string;
      sort: string;
      descending: boolean;
      scroll: number;
    }
  >();
  const views: Exclude<View, "artist" | "history">[] = [
    "charts",
    "search",
    "favorites",
    "collections",
    "downloads",
    "library",
    "settings",
  ];
  let durationMinimum = $state(""), durationMaximum = $state("");
  // Tracks view "Classical works only": recognised on the loaded pages, so it
  // narrows what is loaded rather than querying the whole library.
  let classicalOnly = $state(false);
  let notedOnly = $state(false);
  const activeMainFilterCount = $derived(
    Number(parseDurationBound(durationMinimum) !== null || parseDurationBound(durationMaximum) !== null)
    + Number(localFilter !== "all")
    + Number(view === "library" && classicalOnly)
    + Number((view === "library" || view === "collections") && notedOnly)
    + Number(view === "library" && librarySource !== "all")
    + Number(view === "library" && settings.showLibraryCatalogFilter === true && Boolean(libraryAddedFrom)),
  );
  let localPageTotal = $state(0), localPageLoading = $state(false);
  /** True once the Library list has had its first answer (so the empty state never shows while the first page is loading); `localPageError` is set when the page failed. */
  let localPageAnswered = $state(false), localPageError = $state("");
  const MAX_INLINE_PLAYLIST_TRACKS = 10_000;
  let playlistPlaybackAction = $state<"play" | "queue" | "shuffle" | null>(null);
  let playlistPlaybackRequest = 0;
  let localSortPending = $state(false);
  let localSortAvailability = $state<TrackSortAvailability | null>(null);
  let localSortAvailabilityPending = $state(false);
  const pendingSortAvailabilityRefresh = new PendingSortAvailabilityRefresh<TrackSortAvailability>();
  let localPageRequest = 0, localPageQueryRevision = 0;
  let localPrefixRefreshRevision = 0, localPrefixRefreshHandled = 0, localPrefixRefreshRunning = false;
  let localPrefixRefreshAll = false;
  const localPrefixUpdatedTracks = new Map<string, Track>();
  async function getTracksInBatches(ids: string[], isCurrent: () => boolean = () => true) {
    const uniqueIds = [...new Set(ids)], byId = new Map<string, Track>();
    const chunks = Array.from({length: Math.ceil(uniqueIds.length / 200)}, (_, index) =>
      uniqueIds.slice(index * 200, (index + 1) * 200));
    for (let index = 0; index < chunks.length; index += 4) {
      if (!isCurrent()) return byId;
      const pages = await Promise.all(chunks.slice(index, index + 4).map(ids => call<Track[]>("get_tracks", {ids})));
      for (const track of pages.flat()) byId.set(track.id, track);
      if (!isCurrent()) return byId;
    }
    return byId;
  }
  function carryLocalPrefixRefresh(updated: Track[], refreshAll: boolean) {
    for (const track of updated) if (!localPrefixUpdatedTracks.has(track.id)) localPrefixUpdatedTracks.set(track.id, track);
    localPrefixRefreshAll ||= refreshAll;
  }
  function requestLocalPrefixRefresh(updated?: Track, refreshCachedRows = false) {
    if (updated) localPrefixUpdatedTracks.set(updated.id, updated);
    localPrefixRefreshAll ||= refreshCachedRows;
    localPrefixRefreshRevision++;
    if (!localPrefixRefreshRunning) void drainLocalPrefixRefreshes();
  }
  async function drainLocalPrefixRefreshes() {
    localPrefixRefreshRunning = true;
    let missingRetrySignature = "", missingRetryCount = 0;
    try {
      while (localPrefixRefreshHandled < localPrefixRefreshRevision) {
        const revision = localPrefixRefreshRevision;
        localPrefixRefreshHandled = revision;
        const options = localPageOptions();
        if (!desktop() || !["library", "favorites", "collections"].includes(options.view)) continue;
        const signature = JSON.stringify(options), context = activeContext, pageRequest = localPageRequest;
        const count = tracks.length;
        const updated = [...localPrefixUpdatedTracks.values()];
        localPrefixUpdatedTracks.clear();
        const refreshAll = localPrefixRefreshAll;
        localPrefixRefreshAll = false;
        if (count === 0) { localPageRequest++; await loadLocalPage(false, options); continue; }
        // The prefix refresh is a desktop-only read; a server connection reloads the page instead.
        if (serverClient()) { localPageRequest++; await loadLocalPage(false, options); continue; }
        if (localPageReads.size) {
          carryLocalPrefixRefresh(updated, refreshAll);
          await Promise.allSettled([...localPageReads.values()].map(read => read.promise));
          localPrefixRefreshRevision++;
          continue;
        }
        localPageLoading = true;
        const isCurrent = () => revision === localPrefixRefreshRevision && pageRequest === localPageRequest
          && JSON.stringify(localPageOptions()) === signature && activeContext === context;
        try {
          const prefix = await call<{rows:{listingId:string;playlistPosition:number|null}[];total:number}>("list_track_prefix", {...options,limit:count});
          if (revision !== localPrefixRefreshRevision) { carryLocalPrefixRefresh(updated, refreshAll); continue; }
          if (pageRequest !== localPageRequest) {
            carryLocalPrefixRefresh(updated, refreshAll);
            if (localPageReads.size) await Promise.allSettled([...localPageReads.values()].map(read => read.promise));
            localPrefixRefreshRevision++;
            continue;
          }
          if (JSON.stringify(localPageOptions()) !== signature || activeContext !== context || !Array.isArray(prefix?.rows)) continue;
          const cache = new Map(tracks.map(track => [track.id, track]));
          const refreshedById = new Map<string, Track>();
          const dirtyIds = new Set(updated.map(track => track.id));
          for (const row of prefix.rows) {
            const cached = cache.get(row.listingId);
            const changed = updated.find(track => track.id === row.listingId) ?? updated.find(track => cached && sameTrack(cached, track));
            if (changed) refreshedById.set(row.listingId, {...cached, ...changed, id: row.listingId});
          }
          const idsToFetch = prefix.rows.map(row => row.listingId).filter(id =>
            refreshAll || dirtyIds.has(id) || refreshedById.has(id) || !cache.has(id));
          const fetched = await getTracksInBatches(idsToFetch, isCurrent);
          if (revision !== localPrefixRefreshRevision) { carryLocalPrefixRefresh(updated, refreshAll); continue; }
          if (pageRequest !== localPageRequest) {
            carryLocalPrefixRefresh(updated, refreshAll);
            if (localPageReads.size) await Promise.allSettled([...localPageReads.values()].map(read => read.promise));
            localPrefixRefreshRevision++;
            continue;
          }
          if (JSON.stringify(localPageOptions()) !== signature || activeContext !== context) continue;
          for (const [id, track] of fetched) {
            const changed = updated.find(item => item.id === id) ?? updated.find(item => sameTrack(track, item));
            refreshedById.set(id, changed ? {...track, ...changed, id} : track);
          }
          const missing = idsToFetch.filter(id => !fetched.has(id));
          if (missing.length) {
            if (missingRetrySignature !== signature) { missingRetrySignature = signature; missingRetryCount = 0; }
            if (missingRetryCount === 0) {
              missingRetryCount++;
              carryLocalPrefixRefresh(updated, refreshAll);
              localPrefixRefreshRevision++;
              continue;
            }
            setNotice("The saved list changed during refresh; retry the view to restore its exact order.");
            missingRetryCount = 0;
            continue;
          }
          tracks = prefix.rows.map(row => {
            const track = refreshedById.get(row.listingId) ?? cache.get(row.listingId)!;
            const provenance: Record<string, unknown> = track.provenance && typeof track.provenance === "object" ? {...track.provenance as Record<string, unknown>} : {};
            if (row.playlistPosition == null) delete provenance.playlistPosition;
            else provenance.playlistPosition = row.playlistPosition;
            return {...track, provenance};
          });
          localPageTotal = prefix.total;
          missingRetryCount = 0;
          if (selected) {
            const selectedPosition = view === "collections" ? playlistPosition(selected) : null;
            selected = tracks.find(track => sameTrack(track, selected!) && (selectedPosition == null || playlistPosition(track) === selectedPosition))
              ?? tracks.find(track => sameTrack(track, selected!)) ?? selected;
          }
        } catch (failure) {
          if (revision !== localPrefixRefreshRevision) carryLocalPrefixRefresh(updated, refreshAll);
          else if (pageRequest !== localPageRequest) {
            carryLocalPrefixRefresh(updated, refreshAll);
            if (localPageReads.size) await Promise.allSettled([...localPageReads.values()].map(read => read.promise));
            localPrefixRefreshRevision++;
          } else error = String(failure);
        } finally {
          if (revision === localPrefixRefreshRevision && pageRequest === localPageRequest) localPageLoading = false;
        }
      }
    } finally {
      localPrefixRefreshRunning = false;
      if (localPrefixRefreshHandled < localPrefixRefreshRevision) void drainLocalPrefixRefreshes();
    }
  }
  function localPageOptions() { return {view,collectionId:view==="collections"?collectionId:null,query:appliedFilter,sortField:sort==="rank"?"sourceOrder":sort==="durationSeconds"?"duration":sort,direction:descending?"desc":"asc",minDurationSeconds:parseDurationBound(durationMinimum),maxDurationSeconds:parseDurationBound(durationMaximum),availability:localFilter,provider:view==="library"?normalizeLibraryTrackProviderFilter(librarySource):"all",...(view==="library"&&settings.showLibraryCatalogFilter===true&&libraryAddedFrom?{addedFrom:libraryAddedFrom}:{}),...((view==="library"||view==="collections")&&notedOnly?{hasNote:true}:{})}; }
  // Tests drive the filter synchronously; the pause only matters for real typing.
  const LIBRARY_FILTER_DEBOUNCE_MS = import.meta.env.MODE === "test" ? 0 : 220;
  let legacyArtistAssetsCache: LocalAsset[] | null = null;
  let legacyArtistAssetsPending: { revision: number; promise: Promise<LocalAsset[]> } | null = null;
  let legacyArtistAssetsRevision = 0;
  function invalidateLegacyArtistAssets() {
    legacyArtistAssetsRevision++;
    artistPlaybackMatchRevision++;
    preparedNoLocalArtistMatches.clear();
    legacyArtistAssetsCache = null;
  }
  async function legacyArtistAssets(): Promise<LocalAsset[]> {
    while (true) {
      if (legacyArtistAssetsCache) return legacyArtistAssetsCache;
      const revision = legacyArtistAssetsRevision;
      if (!legacyArtistAssetsPending || legacyArtistAssetsPending.revision !== revision) {
        const pending = { revision, promise: Promise.resolve([] as LocalAsset[]) };
        pending.promise = call<LocalAsset[]>("list_assets").then(items => {
          if (revision === legacyArtistAssetsRevision) legacyArtistAssetsCache = items;
          return items;
        }).finally(() => { if (legacyArtistAssetsPending === pending) legacyArtistAssetsPending = null; });
        legacyArtistAssetsPending = pending;
      }
      const pending = legacyArtistAssetsPending;
      const items = await pending.promise;
      if (pending.revision === revision && revision === legacyArtistAssetsRevision) return items;
    }
  }
  function isUnknownArtistCommand(failure: unknown, command: "list_artist_local_assets_page" | "match_artist_playback_sources") {
    return new RegExp(`(?:unknown|not found|does not exist).{0,80}(?:command|${command})|(?:command|${command}).{0,80}(?:unknown|not found|does not exist)`, "i").test(String(failure));
  }
  async function getLegacyArtistLocalAssetsPage(request: ArtistLocalAssetsPageRequest): Promise<ArtistLocalAssetsPage> {
    const names = new Set(request.names.map(normalizeArtistLookup).filter(Boolean));
    const matching = (await legacyArtistAssets()).filter(asset => names.has(normalizeArtistLookup(asset.track.artist)));
    const filtered = filterTracks(matching.map(asset => asset.track), {
      query: request.query,
      ...(request.minDurationSeconds === undefined ? {} : { minDurationSeconds: request.minDurationSeconds }),
      ...(request.maxDurationSeconds === undefined ? {} : { maxDurationSeconds: request.maxDurationSeconds }),
    }).filter(track => request.availability === "all"
      || (request.availability === "on-device" ? track.localAvailability === "available" || Boolean(track.localPath) : track.localAvailability !== "available" && !track.localPath));
    const items = sortTracks(filtered, request.sortField, request.direction);
    return {
      items: items.slice(request.offset, request.offset + request.limit),
      total: items.length,
      limit: Math.min(200, Math.max(1, request.limit)),
      offset: request.offset,
      sortAvailability: trackSortAvailability(filtered),
    };
  }
  let artistLibraryPlayFromView = false;
  function artistLibraryPageArguments(request: ArtistLocalAssetsPageRequest) {
    return {
      names: request.names.slice(0, 200),
      query: request.query, sortField: request.sortField, direction: request.direction,
      minDurationSeconds: request.minDurationSeconds, maxDurationSeconds: request.maxDurationSeconds,
      availability: request.availability, provider: request.provider,
    };
  }
  async function getArtistLocalAssetsPage(request: ArtistLocalAssetsPageRequest): Promise<ArtistLocalAssetsPage> {
    try {
      const page = await call<{ items: LocalAsset[]; total: number; limit: number; offset: number; sortAvailability?: ArtistLocalAssetsPage["sortAvailability"]; playFromView?: boolean }>("list_artist_local_assets_page", {
        ...artistLibraryPageArguments(request), limit: Math.min(200, Math.max(1, request.limit)),
        offset: Math.max(0, request.offset), scope: "library",
      });
      artistLibraryPlayFromView = page.playFromView === true;
      return { ...page, items: page.items.map(asset => asset.track) };
    } catch (failure) {
      if (!isUnknownArtistCommand(failure, "list_artist_local_assets_page")) throw failure;
      artistLibraryPlayFromView = false;
      return getLegacyArtistLocalAssetsPage(request);
    }
  }
  function playArtistLibraryView(track: Track, request: ArtistLocalAssetsPageRequest, shuffle: boolean) {
    if (!artistLibraryPlayFromView) return false;
    playViewOverride = {
      ...artistLibraryPageArguments(request), view: "artistLibrary",
      ...(shuffle ? { shuffle: true } : { startTrackId: track.id }),
    };
    selected = track;
    void startPreview(track, false, false, [track], 0);
    return true;
  }
  function artistPlaybackMatchKey(track: Track): string {
    return [track.provider, track.providerId ?? "", normalizeArtistLookup(track.artist), normalizeArtistLookup(track.title), normalizeArtistLookup(track.version ?? ""),
      Number.isFinite(track.durationSeconds) ? String(track.durationSeconds) : "", track.isrc ?? "",
      settings.matchingLevel ?? "balanced", JSON.stringify(settings.flexibleMatching ?? null)].join("\u001f");
  }
  function rememberNoLocalArtistMatch(key: string, revision: number) {
    if (revision !== artistPlaybackMatchRevision) return;
    preparedNoLocalArtistMatches.delete(key);
    preparedNoLocalArtistMatches.set(key, revision);
    while (preparedNoLocalArtistMatches.size > 4096) {
      const oldest = preparedNoLocalArtistMatches.keys().next().value;
      if (oldest === undefined) break;
      preparedNoLocalArtistMatches.delete(oldest);
    }
  }
  async function matchArtistPlaybackSources(sourceTracks: Track[], artistNames: string[] = []): Promise<Track[]> {
    if (!sourceTracks.length) return sourceTracks;
    const result: Track[] = [];
    for (let offset = 0; offset < sourceTracks.length; offset += 200) {
      const batch = sourceTracks.slice(offset, offset + 200);
      const resolved = new Map<number, Track>();
      const pending: { track: Track; index: number; key: string }[] = [];
      batch.forEach((track, index) => {
        if (track.localAvailability === "available" && track.localPath) resolved.set(index, track);
        else {
          const key = artistPlaybackMatchKey(track);
          if (preparedNoLocalArtistMatches.get(key) === artistPlaybackMatchRevision) resolved.set(index, track);
          else pending.push({ track, index, key });
        }
      });
      if (pending.length) {
        const batchRevision = artistPlaybackMatchRevision;
        const pendingTracks = pending.map(item => item.track);
        try {
          const matches = await call<Array<LocalAsset | null>>("match_artist_playback_sources", {
            artistNames: artistNames.slice(0, 200), sourceTracks: pendingTracks,
          });
          if (!Array.isArray(matches) || matches.length !== pending.length) throw new Error("Artist playback matcher returned an unaligned result.");
          pending.forEach((item, index) => {
            const asset = matches[index];
            if (asset) resolved.set(item.index, { ...item.track, localPath: asset.path, assetId: asset.id, localAvailability: "available", provenance: { ...(item.track.provenance && typeof item.track.provenance === "object" ? item.track.provenance as Record<string, unknown> : {}), localPlaybackMatch: "unique exact artist, title and version" } });
            else {
              rememberNoLocalArtistMatch(item.key, batchRevision);
              resolved.set(item.index, item.track);
            }
          });
        } catch (failure) {
          if (!isUnknownArtistCommand(failure, "match_artist_playback_sources")) throw failure;
          const fallback = artistPlaybackTracks(pendingTracks, await legacyArtistAssets());
          pending.forEach((item, index) => {
            const track = fallback[index] ?? item.track;
            if (!(track.localAvailability === "available" && track.localPath)) rememberNoLocalArtistMatch(item.key, batchRevision);
            resolved.set(item.index, track);
          });
        }
      }
      result.push(...batch.map((_track, index) => resolved.get(index)!));
    }
    return result;
  }
  async function spotifyArtistCall(command: string, args: Record<string, unknown>) {
    const result = await call<unknown>(command, args);
    if (!["browse_remote_album_tracks", "browse_remote_artist_tracks"].includes(command) || !result || typeof result !== "object" || Array.isArray(result)) return result;
    const page = result as { tracks?: unknown } & Record<string, unknown>;
    if (!Array.isArray(page.tracks)) return result;
    return { ...page, tracks: await matchArtistPlaybackSources(page.tracks as Track[]) };
  }
  function mergeAssetFiles(existing: LocalAsset[], incoming: LocalAsset[]) {
    const byId = new Map(existing.map(asset => [asset.id, asset]));
    for (const asset of incoming) byId.set(asset.id, asset);
    return [...byId.values()];
  }
  async function analysisStatusesForAssets(ids: string[]) {
    if (!ids.length) return [] as typeof analysisStatuses;
    const legacy = async () => (await call<typeof analysisStatuses>("get_analysis_status")).filter(status => ids.includes(status.assetId));
    if (!scopedAssetCommandsSupported) return legacy();
    const statuses: typeof analysisStatuses = [];
    try {
      for (let index = 0; index < ids.length; index += 200) {
        statuses.push(...await call<typeof analysisStatuses>("get_analysis_status_for_assets", { assetIds: ids.slice(index, index + 200) }));
      }
      return statuses;
    } catch (failure) {
      if (!isUnknownAssetCommand(failure)) throw failure;
      scopedAssetCommandsSupported = false;
      return legacy();
    }
  }
  async function loadAssetFilesForTracks(pageTracks: Track[], append: boolean, isCurrent: () => boolean) {
    const recordingIds = [...new Set(pageTracks.map(track => track.id))].slice(0, 200);
    if (!recordingIds.length) { if (!append && isCurrent()) { assets = []; pageFilesByTrack = {}; analysisStatuses = []; } return; }
    let groups: { trackId: string; files: LocalAsset[] }[];
    if (scopedAssetCommandsSupported) {
      try { groups = await call("list_track_files_for_recordings", { recordingIds }); }
      catch (failure) {
        if (!isUnknownAssetCommand(failure)) throw failure;
        scopedAssetCommandsSupported = false;
        const legacy = await call<LocalAsset[]>("list_assets");
        groups = pageTracks.map(track => ({ trackId: track.id, files: legacy.filter(asset => asset.recordingId === track.id || sameTrack(asset.track, track)) }));
      }
    } else {
      const legacy = await call<LocalAsset[]>("list_assets");
      groups = pageTracks.map(track => ({ trackId: track.id, files: legacy.filter(asset => asset.recordingId === track.id || sameTrack(asset.track, track)) }));
    }
    if (!isCurrent()) return;
    const files = groups.flatMap(group => group.files);
    pageFilesByTrack = append ? { ...pageFilesByTrack, ...trackFileGroupsByTrackId(groups) } : trackFileGroupsByTrackId(groups);
    const ids = [...new Set(files.map(asset => asset.id))];
    const statuses = await analysisStatusesForAssets(ids);
    if (!isCurrent()) return;
    assets = append ? mergeAssetFiles(assets, files) : files;
    analysisStatuses = append
      ? [...analysisStatuses.filter(status => !ids.includes(status.assetId)), ...statuses]
      : statuses;
  }
  let detailAssetRequest = 0;
  let detailAssetRevision = $state(0);
  let loadedDetailAssetSignature = "";
  let activeDetailAssetSignature = "";
  const detailAssetTrackSignature = $derived(`${detailAssetRevision}:${[...new Set([selected?.id, playingTrack?.id, infoTrack?.id].filter((id): id is string => Boolean(id)))].join("\u001f")}`);
  async function refreshDetailAssetFiles(detailTracks: Track[], request: number) {
    const recordingIds = [...new Set(detailTracks.flatMap(track => [track.id, track.playbackRange?.parentTrackId].filter((id): id is string => Boolean(id))))].slice(0, 200);
    const assetIds = [...new Set(detailTracks.map(track => track.assetId).filter((id): id is string => Boolean(id)))].slice(0, 200);
    let groups: { trackId: string; files: LocalAsset[] }[] = [];
    if (recordingIds.length && scopedAssetCommandsSupported) {
      try { groups = await call("list_track_files_for_recordings", { recordingIds }); }
      catch (failure) {
        if (!isUnknownAssetCommand(failure)) throw failure;
        scopedAssetCommandsSupported = false;
      }
    }
    if (recordingIds.length && !scopedAssetCommandsSupported) {
      const legacy = await call<LocalAsset[]>("list_assets");
      groups = detailTracks.flatMap(track => {
        const canonical = track.playbackRange?.parentTrackId ?? track.id;
        const files = legacy.filter(asset => asset.recordingId === canonical || sameTrack(asset.track, track));
        return files.length ? [{ trackId: track.id, files }] : [];
      });
    }
    if (request !== detailAssetRequest) return false;
    let explicitAssets: LocalAsset[] = [];
    if (assetIds.length && scopedAssetCommandsSupported) {
      try { explicitAssets = await call("list_assets_by_ids", { assetIds }); }
      catch (failure) {
        if (!isUnknownAssetCommand(failure)) throw failure;
        scopedAssetCommandsSupported = false;
      }
    }
    if (assetIds.length && !scopedAssetCommandsSupported && explicitAssets.length === 0) {
      const legacy = await call<LocalAsset[]>("list_assets");
      explicitAssets = legacy.filter(asset => assetIds.includes(asset.id));
    }
    if (request !== detailAssetRequest) return false;
    const files = [...new Map([...groups.flatMap(group => group.files), ...explicitAssets].map(asset => [asset.id, asset])).values()];
    const grouped = trackFileGroupsByTrackId(groups);
    for (const track of detailTracks) {
      if (track.playbackRange) {
        const inherited = grouped[track.playbackRange.parentTrackId] ?? [];
        const direct = explicitAssets.filter(asset => asset.id === track.assetId);
        grouped[track.id] = [...new Map([...inherited, ...direct].map(asset => [asset.id, asset])).values()];
      }
    }
    detailFilesByTrack = grouped;
    const ids = [...new Set(files.map(asset => asset.id))];
    const statuses = await analysisStatusesForAssets(ids);
    if (request !== detailAssetRequest) return false;
    const previousIds = new Set(detailAssets.map(asset => asset.id));
    detailAssets = files;
    analysisStatuses = [...analysisStatuses.filter(status => !previousIds.has(status.assetId) && !ids.includes(status.assetId)), ...statuses];
    return true;
  }
  async function refreshCurrentAssetFiles() {
    const extras = [selected, playingTrack].filter((track): track is Track => Boolean(track));
    const tracksToRefresh = [...new Map([...extras, ...tracks.slice(0, 200)].map(track => [track.id, track])).values()].slice(0, 200);
    const request = localPageRequest;
    try { await loadAssetFilesForTracks(tracksToRefresh, true, () => request === localPageRequest); }
    catch (failure) { error = String(failure); }
  }
  const localPageReads=new Map<string,{request:number;promise:Promise<void>}>();
  async function loadLocalPage(append = false, options = localPageOptions()) {
    const key=JSON.stringify([options,append?tracks.length:0]);
    const existing=localPageReads.get(key);
    if(existing?.request===localPageRequest)return existing.promise;
    const promise=loadLocalPageOnce(append,options);
    localPageReads.set(key,{request:localPageRequest,promise});
    try{await promise;}finally{if(localPageReads.get(key)?.promise===promise)localPageReads.delete(key);}
  }
  async function refreshLocalSortAvailability(options: ReturnType<typeof localPageOptions>, queryRevision: number, context: string) {
    const signature = JSON.stringify(options);
    const isCurrent = () => queryRevision === localPageQueryRevision && activeContext === context
      && JSON.stringify(localPageOptions()) === signature && desktop()
      && ["library", "favorites", "collections"].includes(options.view);
    try {
      await pendingSortAvailabilityRefresh.refresh(
        `${queryRevision}:${context}:${signature}`,
        () => localSortAvailabilityPending,
        isCurrent,
        () => call<{sortAvailability?:TrackSortAvailability|null;sortAvailabilityPending?:boolean;sortPending?:boolean}>("list_tracks_page", {...options,limit:1,offset:0}),
        page => {
          if (page.sortPending === true) {
            localSortPending = true;
            return;
          }
          if (page.sortAvailabilityPending === false) {
            localSortAvailabilityPending = false;
            localSortAvailability = page.sortAvailability ?? null;
          } else if (page.sortAvailabilityPending === true) {
            localSortAvailability = null;
          }
        },
      );
    } catch (failure) {
      if (isCurrent()) error = String(failure);
    }
  }
  /** Rows the host has prepared for sorting so far, shown while a sort is pending. */
  let sortPreparedRows = $state(0);
  function handleSortAvailabilityUpdated() {
    pendingSortAvailabilityRefresh.noteUpdated();
    if (localSortPending) {
      void loadLocalPage(false, localPageOptions());
      return;
    }
    if (localSortAvailabilityPending) {
      void refreshLocalSortAvailability(localPageOptions(), localPageQueryRevision, activeContext);
    }
  }
  async function loadLocalPageOnce(append = false, options = localPageOptions()) {
    if (!["library","favorites","collections"].includes(options.view)) return;
    if (options.view === "library" && guestLibraryAccess) return;
    const request = ++localPageRequest;
    if (!append) { localPageQueryRevision++; selectedLocalOccurrences = []; localPlaylistSelectionMode = false; }
    const queryRevision = localPageQueryRevision;
    const offset = append ? tracks.length : 0;
    const availabilityEventRevision = pendingSortAvailabilityRefresh.revision;
    const requestContext = activeContext;
    localPageLoading = true;
    if (!append) localPageError = "";
    if (!append) { localSortAvailability = null; localSortAvailabilityPending = false; }
    const firstPageSignature = !append && options.view === "library" ? librarySignature(options, requestContext) : "";
    // Show the last Library page at once while the real one loads; the live result replaces it.
    if (firstPageSignature && tracks.length === 0) {
      const cached = readLibraryFirstPage<Track>(typeof localStorage === "undefined" ? undefined : localStorage, firstPageSignature);
      if (cached) { tracks = cached.tracks; localPageTotal = cached.total; }
    }
    try {
      const result = await requestLocalTrackPage<Track>(
        args => call<LocalTrackPage<Track>>("list_tracks_page", args),
        options,
        offset,
        () => request === localPageRequest,
        phone ? PHONE_TRACK_PAGE_SIZE : undefined,
      );
      if (result.kind === "stale" || result.kind === "invalid") return;
      if (result.kind === "sortPending") {
        localSortPending = true;
        if (!append) {
          localSortAvailabilityPending = result.page.sortAvailabilityPending === true;
          localSortAvailability = null;
        }
        if (pendingSortAvailabilityRefresh.revision !== availabilityEventRevision) {
          setTimeout(() => {
            if (localSortPending && requestContext === activeContext && request === localPageRequest) {
              void loadLocalPage(false, options);
            }
          }, 0);
        }
        return;
      }
      const page = result.page;
      localPageError = "";
      const applied = applyLocalTrackPage(tracks, localPageTotal, page, append);
      localSortPending = false;
      tracks = applied.tracks;
      localPageTotal = applied.total;
      if (firstPageSignature) writeLibraryFirstPage(typeof localStorage === "undefined" ? undefined : localStorage, firstPageSignature, applied.tracks, applied.total);
      if (!append && acceptsStartupLibraryPage(options.view, requestContext) && !startupLibraryPageSettled) {
        startupLibraryPageMs = performance.now();
        startupMark("library.firstPage");
      }
      if (!append) {
        localSortAvailabilityPending = sortAvailabilityIsPending(page);
        localSortAvailability = localSortAvailabilityPending ? null : page.sortAvailability ?? null;
        if (localSortAvailabilityPending && pendingSortAvailabilityRefresh.revision !== availabilityEventRevision) {
          void refreshLocalSortAvailability(options, queryRevision, requestContext);
        }
      }
      void loadAssetFilesForTracks(page.tracks, append, () => request === localPageRequest && requestContext === activeContext)
        .catch(failure => { if (request === localPageRequest && requestContext === activeContext) error = String(failure); });
    } catch (failure) { if(request===localPageRequest){ if (append || tracks.length) error=String(failure); else localPageError=cleanErrorText(String(failure)); } }
    finally {
      if (request === localPageRequest) {
        localPageLoading = false;
        localPageAnswered = true;
        if (!append && acceptsStartupLibraryPage(options.view, requestContext)) startupLibraryPageSettled = true;
      }
    }
  }
  function acceptsStartupLibraryPage(requestView: View, context: string) {
    return requestView === "library" && context === activeContext && view === "library" && showsLocalTrackTable(view);
  }
  let assetCountRequest = 0;
  $effect(() => {
    const shouldCount = view === "library" && desktop();
    const request = ++assetCountRequest;
    if (!shouldCount || startupLibraryPagePending) return;
    untrack(() => {
      void (scopedAssetCommandsSupported ? call<number>("count_assets").catch(async failure => {
        if (!isUnknownAssetCommand(failure)) throw failure;
        scopedAssetCommandsSupported = false;
        return (await call<LocalAsset[]>("list_assets")).length;
      }) : call<LocalAsset[]>("list_assets").then(items => items.length)).then(count => {
        if (request === assetCountRequest && view === "library") assetTotal = count;
      }).catch(failure => { if (request === assetCountRequest) error = String(failure); });
    });
    return () => { if (request === assetCountRequest) assetCountRequest++; };
  });
  // Typing in the library filter used to send one full backend scan per keystroke.
  // Apply it after a short pause; clearing it applies immediately.
  $effect(()=>{
    const value = filter;
    if (value === untrack(()=>appliedFilter)) return;
    if (!value.trim() || LIBRARY_FILTER_DEBOUNCE_MS === 0) { appliedFilter = value; return; }
    const timer = setTimeout(()=>{ appliedFilter = value; }, LIBRARY_FILTER_DEBOUNCE_MS);
    return ()=>clearTimeout(timer);
  });
  $effect(()=>{
    const options = localPageOptions();
    if (desktop() && showsLocalTrackTable(options.view)) untrack(()=>void loadLocalPage(false,options));
    else untrack(()=>{localPageRequest++;});
  });
  $effect(() => {
    const signature = detailAssetTrackSignature;
    if (signature === loadedDetailAssetSignature || signature === activeDetailAssetSignature) return;
    activeDetailAssetSignature = signature;
    const ids = signature.split(":").slice(1).join(":").split("\u001f").filter(Boolean).slice(0, 200);
    const detailTracks = ids.map(id => [selected, playingTrack, infoTrack].find(track => track?.id === id)).filter((track): track is Track => Boolean(track));
    const request = ++detailAssetRequest;
    untrack(() => { void refreshDetailAssetFiles(detailTracks, request).then(completed => {
      if (completed && request === detailAssetRequest) loadedDetailAssetSignature = signature;
      if (activeDetailAssetSignature === signature) activeDetailAssetSignature = "";
    }).catch(failure => { if (request === detailAssetRequest) error = String(failure); if (activeDetailAssetSignature === signature) activeDetailAssetSignature = ""; }); });
    return () => {
      if (request === detailAssetRequest) detailAssetRequest++;
      if (activeDetailAssetSignature === signature) activeDetailAssetSignature = "";
    };
  });

  const sorted = $derived.by(() => {
    if (view === "library" && classicalOnly) return tracks.filter(track => classicalWorkPlacement(track) !== null);
    if (["library","favorites","collections"].includes(view)) return tracks;
    const q = searchFold(filter);
    const list = filterTracks(tracks, {minDurationSeconds:parseDurationBound(durationMinimum)??undefined,maxDurationSeconds:parseDurationBound(durationMaximum)??undefined}).filter((t) => {
      const presence = filePresence(t);
      const isLocal = presence === "present" || (presence === "unverified" && Boolean(t.localPath));
      const matchesLocal = localFilter === "all"
        || (localFilter === "local" ? isLocal : localFilter === "missing" ? presence === "missing" : !isLocal);
      const matchesSource = view !== "library" || librarySource === "all" || (librarySource === "local" ? isLocal : librarySource === "personal" ? true : matchesLibraryCopySource(t.provider, librarySource));
      return matchesLocal && matchesSource && searchFold(`${t.artist} ${t.title} ${t.album ?? ""} ${t.version ?? ""} ${t.label ?? ""} ${t.genre ?? ""}`).includes(q);
    });
    if (sort === "rank") {
      if (!descending) return list;
      return [...list].reverse();
    }
    return sortTracks(list, (sort === "durationSeconds" ? "duration" : sort) as TrackSortField, descending ? "desc" : "asc");
  });
  const playlistHeroVisible = $derived(view === "collections" || view === "favorites" || (view === "charts" && Boolean(activeBrowserImport || chart)));
  const virtualized = $derived(sorted.length > (phone ? 100 : 1000));
  const windowRows = $derived(
    rowWindow(
      sorted.length,
      Math.max(0, scrollTop - (playlistHeroVisible ? playlistIntroHeight + playlistSearchHeight : 0)),
      Math.max(rowHeight, viewportHeight),
      rowHeight,
      overscan,
      // The same threshold as `virtualized`: on the phone 101..1000 rows used to be rendered whole.
      phone ? 100 : 1000,
    ),
  );
  const startRow = $derived(windowRows.start);
  const endRow = $derived(windowRows.end);
  const visibleTracks = $derived(sorted.slice(startRow, endRow));
  let selectedLocalOccurrences = $state<string[]>([]);
  let localPlaylistSelectionMode = $state(false);
  const localOccurrenceRows = $derived.by(() => {
    // Ordinals are the n-th copy in STORED playlist order (what the server resolves), never the sorted/filtered display order.
    const displayIsStored = sort === "rank" && !descending && !appliedFilter.trim() && localFilter === "all" && !durationMinimum && !durationMaximum && !notedOnly;
    const stored = view === "collections" ? storedPlaylistOrdinals(sorted, displayIsStored) : sorted.map(() => null);
    const counts = new Map<string, number>();
    return sorted.map((track, index) => {
      const displayOrdinal = counts.get(track.id) ?? 0;
      counts.set(track.id, displayOrdinal + 1);
      const ordinal = stored[index];
      return { key: JSON.stringify([track.id, ordinal ?? `d${displayOrdinal}`]), track, ordinal };
    });
  });
  const selectedLocalOccurrenceSet = $derived(new Set(selectedLocalOccurrences));
  const selectedLocalOccurrenceTracks = $derived(localOccurrenceRows.filter(row => selectedLocalOccurrenceSet.has(row.key)).map(row => row.track));
  /** Every selected row of the loaded list, in list order, independent of which rows are currently rendered (virtualized windows). */
  const selectionPickedTracks = $derived.by(() => {
    if (view === "collections") return selectedLocalOccurrenceTracks;
    if (!checked.length) return [];
    const ids = new Set(checked);
    return sorted.filter(track => ids.has(track.id));
  });
  function toggleLocalOccurrence(index: number, checked: boolean) {
    const key = localOccurrenceRows[index]?.key;
    if (!key) return;
    const next = new Set(selectedLocalOccurrences);
    if (checked) next.add(key); else next.delete(key);
    selectedLocalOccurrences = [...next];
  }
  $effect(() => {
    const scope = JSON.stringify(localPageOptions());
    untrack(() => { selectedLocalOccurrences = []; localPlaylistSelectionMode = false; batchSelectionMode = false; });
  });

  const currentCollection = $derived(
    collections.find((c) => c.id === collectionId),
  );
  const legacyChapterPlaylist = $derived(Boolean(currentCollection
    && /^.+ — Chapters \([a-f0-9]{8}\)$/i.test(currentCollection.name)));
  // The phone's Playlists page shows the same art as the desktop sidebar: custom/account image, else a 2x2 collage of covers.
  let phonePlaylistArtwork = $state<Record<string, string[]>>({});
  $effect(() => {
    if (!(phone && phoneRoot === "playlists")) return;
    const ids = namedCollections.filter(item => item.trackCount > 0 && item.id !== DOWNLOADS_PLAYLIST_ID && !(item as { artworkUrl?: string | null }).artworkUrl).map(item => item.id);
    void namedCollections.length;
    let alive = true;
    void (async () => {
      const next: Record<string, string[]> = {};
      try {
        for (let offset = 0; offset < ids.length; offset += 200) {
          const part = ids.slice(offset, offset + 200);
          const result = await call<Record<string, string[]>>("get_playlist_artwork", { collectionIds: part });
          for (const id of part) if (Array.isArray(result?.[id])) next[id] = result[id];
        }
      } catch { /* Artwork is optional */ }
      if (alive) phonePlaylistArtwork = next;
    })();
    return () => { alive = false; };
  });
  const playlistHeroArtwork = $derived(playlistHeroVisible
    ? safeArtworkUrls([...new Set(tracks.slice(0, 16).map(track => track.artworkUrl))], 4)
    : []);
  const playlistHeroCount = $derived(view === "collections" ? currentCollection?.trackCount ?? 0 : view === "favorites" ? favoriteTrackIds.length : activeBrowserImport?.capturedCount ?? tracks.length);
  function savedPlaylistContext(id: string): PlaylistContext | undefined {
    // Imported and synced playlists count once they are present as saved local collections.
    // Remote source IDs that were never saved have no matching local collection.
    return savedLocalPlaylistContext(collections, id);
  }
  function currentSavedPlaylistContext(): PlaylistContext | undefined {
    return view === "collections" ? savedPlaylistContext(collectionId) : undefined;
  }
  const playlistMoveLimit = $derived(Math.max(localPageTotal,currentCollection?.trackCount ?? 0,
    tracks.reduce((maximum,track)=>Math.max(maximum,playlistPosition(track) ?? 0),0)));
  function sourceUrlForCollection(id: string): string | null {
    const imported = latestImports.find((item) => item.collectionId === id);
    const collection = collections.find((item) => item.id === id) as (Collection & { sourceUrl?: string | null; sourceProvider?: string | null; provenance?: unknown }) | undefined;
    const provenance = collection?.provenance && typeof collection.provenance === "object" ? collection.provenance as Record<string, unknown> : {};
    const source = imported?.sourceUrl || remotePlaylistBindings.find(binding => binding.collectionId === id || binding.sourceCollectionId === id)?.url || collection?.sourceUrl || (typeof provenance.sourceUrl === "string" ? provenance.sourceUrl : "");
    try { const parsed = new URL(source); return ["https:", "http:"].includes(parsed.protocol) ? parsed.href : null; } catch { return null; }
  }

  const currentPlaylistCreator = $derived((view === "collections" || (view === "charts" && activeBrowserImport))
    ? remotePlaylistBindings.find(binding => binding.collectionId === collectionId || binding.sourceCollectionId === collectionId) : undefined);
  const currentChartSourceUrl = $derived(view === "charts" ? (activeBrowserImport?.sourceUrl || chart?.sourceUrl || null) : null);
  async function openSourceToRefresh(url: string) {
    if (!url) return;
    await run(async () => {
      await call("open_external_url", { url });
      setNotice("Opened the source page. Refresh it, then use the browser extension to capture a new import.");
    });
  }
  $effect(() => {
    const current = noticeState;
    if (!current.message || current.expiry === "persistent") return;
    const timer = setTimeout(() => { if (noticeState === current) setNotice(""); }, 5500);
    return () => clearTimeout(timer);
  });
  $effect(() => {
    const current = deletedPlaylist;
    if (!current) return;
    const timer = setTimeout(() => {
      if (deletedPlaylist === current) deletedPlaylist = null;
    }, 10000);
    return () => clearTimeout(timer);
  });
  async function run<T>(fn: () => Promise<T>): Promise<T | undefined> {
    busy++;
    error = "";
    try {
      return await fn();
    } catch (e) {
      error = String(e);
    } finally {
      busy--;
    }
  }
  const time = (s?: number | null) =>
    s == null || !Number.isFinite(s)
      ? "—"
      : `${Math.floor(s / 60)}:${String(Math.floor(s % 60)).padStart(2, "0")}`;
  const musicVideoVersion = $derived.by(() => {
    const seconds = nativeSnapshot?.quality?.musicVideoDurationSeconds;
    return playingTrack && nativeSnapshot?.trackId === playingTrack.id
      && seconds != null && Number.isFinite(seconds) && seconds > 0
      ? `music video version · ${time(seconds)}` : undefined;
  });
  function captureRoute(): Route {
    return { phoneHome: phone ? phoneHome : undefined, phoneListing: phone ? phoneListing : undefined, radioStationId: view === "radio" ? selectedRadioStationId : undefined, settingsCategory: view === "settings" ? settingsCategory : undefined, settingsHome: view === "settings" ? settingsHome : undefined, libraryBrowser: { ...libraryBrowser }, searchReleaseSnapshotKey:view === "search" && searchRelease ? captureSearchRelease() : null, searchNavigationSnapshotKey:view === "search" && !searchRelease ? searchComponent?.captureNavigationSnapshot(`route-search:${++navigationSnapshotSequence}`) : null, nativeArtistSnapshotKey:view === "artist" && !spotifyArtistId && !spotifyAlbumId ? nativeArtistComponent?.captureNavigationSnapshot(`route-catalog:${++navigationSnapshotSequence}`) : null, spotifyNavigationSnapshotKey:view === "artist" && (spotifyArtistId || spotifyAlbumId) ? spotifyArtistComponent?.captureNavigationSnapshot(`route-artist:${++navigationSnapshotSequence}`) : null, directorySnapshot:view === "directory-browser" ? directoryBrowser?.getSnapshot() : undefined, directoryLocation:directoryLocation ? {...directoryLocation}:null, view, collectionId, provider, genreUrl, query, filter, localFilter, sort, descending, librarySource, searchCategory, searchMode, importId: view === "charts" ? activeBrowserImport?.id : undefined, artistName: activeArtistName, artistRef: activeArtistRef, linkedArtistRefs, artistProviderOnly, artistTrack: activeArtistTrack, artistSection, artistScroll, loadedTrackCount:tracks.length,durationMinimum,durationMaximum,spotifyArtistId, spotifyAlbumId, spotifyArtistSearchFallback, remoteOwner, remotePlaylistUrl, chartId: view === "charts" ? chart?.id : undefined, historyQuery, historyProvider, historyStationId, historyFrom, historyTo, historyOrder, historySortField, historySortDirection, historyMinDuration, historyMaxDuration, historyDownloadAvailability, historyLoadedCount: view === "history" ? historyItems.length : undefined, historyScroll: view === "history" ? historyScroll : undefined, historyFocusedSessionId, focusedPlaylistRowKey, selected, scroll: table?.scrollTop ?? 0 };
  }
  function rememberRoute(overrides: Partial<Route> = {}) {
    routeRestorationEpoch++; restoringRoute = false; restoringNativeArtistSnapshot = false;
    backRoutes = [...backRoutes.slice(-99), {...captureRoute(),...overrides}]; forwardRoutes = [];
  }
  function saveActiveWorkspaceTab() {
    saveViewContext();
    inactiveWorkspaceTabs.set(activeWorkspaceTab, {
      route: captureRoute(),
      back: [...backRoutes],
      forward: [...forwardRoutes],
      viewContexts: contexts,
    });
    workspaceTabs = workspaceTabs.map(tab => tab.id === activeWorkspaceTab ? { ...tab, label: activeWorkspaceLabel } : tab);
  }

  async function switchWorkspaceTab(id: number) {
    if (restoringRoute || id === activeWorkspaceTab) return;
    const tab = inactiveWorkspaceTabs.get(id);
    if (!tab) return;
    saveActiveWorkspaceTab();
    inactiveWorkspaceTabs.delete(id);
    clearSearchPanelInstance();
    clearNativeArtistInstance();
    catalogSearchRequest = 0;
    localPageRequest++;
    activeWorkspaceTab = id;
    backRoutes = tab.back;
    forwardRoutes = tab.forward;
    contexts = tab.viewContexts;
    try {
      await restoreRoute(tab.route, true);
    } catch (failure) {
      setNotice(safePreviewError(failure));
    }
  }

  async function cycleWorkspaceTab() {
    const index = workspaceTabs.findIndex(tab => tab.id === activeWorkspaceTab);
    if (restoringRoute || index < 0 || workspaceTabs.length < 2) return;
    const next = workspaceTabs[(index + 1) % workspaceTabs.length]!;
    await switchWorkspaceTab(next.id);
    await tick();
    if (activeWorkspaceTab === next.id) {
      document.querySelector<HTMLElement>(`[data-workspace-tab="${next.id}"]`)?.focus();
    }
  }

  async function createWorkspaceTab() {
    if (restoringRoute) return;
    const id = ++workspaceTabSequence;
    const route: Route = {
      view: "search", query: "", filter: "", collectionId: "", provider: "traxsource", genreUrl: "",
      localFilter: "all", sort: "rank", descending: false, librarySource: "all", searchCategory: "",
      searchMode: "audio", artistName: "", artistRef: null, artistTrack: null, artistSection: "overview",
      artistScroll: 0, selected: null, scroll: 0,
    };
    inactiveWorkspaceTabs.set(id, { route, back: [], forward: [], viewContexts: new Map() });
    workspaceTabs = [...workspaceTabs, { id, label: "Search" }];
    await switchWorkspaceTab(id);
    if (activeWorkspaceTab === id && view === "search") {
      await waitForSearchPanelInstance();
      if (activeWorkspaceTab === id && view === "search") document.querySelector<HTMLInputElement>('main [aria-label="Search music"]')?.focus();
    }
  }

  async function closeWorkspaceTab(id: number) {
    if (restoringRoute || workspaceTabs.length <= 1) return;
    const index = workspaceTabs.findIndex(tab => tab.id === id);
    if (index === -1) return;
    if (id === activeWorkspaceTab) {
      const next = workspaceTabs[index + 1] ?? workspaceTabs[index - 1];
      if (!next) return;
      await switchWorkspaceTab(next.id);
      if (activeWorkspaceTab === id) return;
    }
    inactiveWorkspaceTabs.delete(id);
    workspaceTabs = workspaceTabs.filter(tab => tab.id !== id);
  }

  async function travelRoute(direction: "back" | "forward"): Promise<boolean> {
    if (restoringRoute) return false;
    const stack = direction === "back" ? backRoutes : forwardRoutes;
    const route = stack[stack.length - 1]; if (!route) return false;
    const current = captureRoute();
    if (direction === "back") { backRoutes = backRoutes.slice(0, -1); forwardRoutes = [...forwardRoutes, current]; }
    else { forwardRoutes = forwardRoutes.slice(0, -1); backRoutes = [...backRoutes, current]; }
    return restoreRoute(route);
  }

  async function travelRouteBy(direction: "back" | "forward", n: number): Promise<boolean> {
    if (restoringRoute) return false;
    const jump = jumpStacks(direction, backRoutes, forwardRoutes, captureRoute(), n);
    if (!jump) return false;
    backRoutes = jump.back; forwardRoutes = jump.forward;
    return restoreRoute(jump.target);
  }
  /**
   * Back / Forward from every input (arrows, Alt+Arrow, side buttons, edge swipe, history list): the stacks move now
   * and the session history follows by the same number of entries.
   */
  async function stepRoute(direction: "back" | "forward", n = 1): Promise<boolean> {
    if (restoringRoute) return false;
    if ((direction === "back" ? backRoutes : forwardRoutes).length < n) return false;
    if (pageHistoryInstalled) pageStep(direction === "back" ? -n : n);
    return n === 1 ? travelRoute(direction) : travelRouteBy(direction, n);
  }
  /** Back / Forward history list (right-click, long press, Shift+F10): the stacks are the only history model. */
  let navHistory = $state<{ direction: "back" | "forward"; anchor: { x: number; y: number } } | null>(null);
  const routeTitle = (route: Route) => describeRoute(route, id => namedCollections.find(item => item.id === id)?.name);
  const navHistoryEntries = $derived(navHistory
    ? historyEntries(navHistory.direction === "back" ? backRoutes : forwardRoutes, captureRoute(), routeTitle)
    : []);
  const openNavHistory = (direction: "back" | "forward") => (x: number, y: number) => {
    if ((direction === "back" ? backRoutes : forwardRoutes).length) navHistory = { direction, anchor: { x, y } };
  };
  $effect(() => { if (restoringRoute) navHistory = null; });

  async function restoreRoute(route: Route, fromWorkspaceTab = false): Promise<boolean> {
    const restorationEpoch = ++routeRestorationEpoch;
    let expectedNavigationRequest = navigationRequest + 1;
    restoringRoute = true;
    try {
      if (fromWorkspaceTab) {
        activeBrowserImport = null;
        chart = null;
      }
      if (phone) { phoneListing = route.phoneListing ?? "tracks"; phoneHome = route.phoneHome ?? false; }
      if (route.radioStationId !== undefined) selectedRadioStationId = route.radioStationId;
      if (route.settingsCategory) { settingsCategory = route.settingsCategory; settingsHome = route.settingsHome ?? false; }
      spotifyNavigationSnapshotKey = route.spotifyNavigationSnapshotKey ?? null;
      searchNavigationSnapshotKey = route.searchNavigationSnapshotKey ?? null;
      searchReleaseRequest++;
      const restoredRelease=route.view==="search"&&route.searchReleaseSnapshotKey?providerNavigationSnapshots.get<SearchReleaseSnapshot>("search-release",route.searchReleaseSnapshotKey,"public-catalog"):null;
      searchRelease=restoredRelease?.release??null;searchReleaseTracks=restoredRelease?.tracks??[];searchReleaseBusy=false;
      if(route.searchReleaseSnapshotKey&&!restoredRelease)searchNavigationSnapshotKey=`expired:${route.searchReleaseSnapshotKey}`;
      searchReleaseError=restoredRelease?.needsReload?"Previous album tracks were evicted from memory. Return to search and reopen the album to reload them.":restoredRelease?.error??"";
      libraryBrowser = route.libraryBrowser ? { ...route.libraryBrowser } : initialLibraryBrowserState();
      directoryLocation = route.directoryLocation ? {...route.directoryLocation} : null;
      if (route.view === "directory-browser") directoryBrowserVisited = true;
      collectionId = route.collectionId; provider = route.provider; genreUrl = route.genreUrl; query = route.query;
      spotifyArtistId=route.spotifyArtistId??""; spotifyAlbumId=route.spotifyAlbumId??""; spotifyArtistSearchFallback=route.spotifyArtistSearchFallback??null; remoteOwner=route.remoteOwner??""; remotePlaylistUrl=route.remotePlaylistUrl??""; historyQuery=route.historyQuery??""; historyProvider=route.historyProvider??""; historyStationId=route.historyStationId??""; historyFrom=route.historyFrom??""; historyTo=route.historyTo??""; historyOrder=route.historyOrder??"newest"; historySortField=route.historySortField??"sourceOrder"; historySortDirection=route.historySortDirection??"desc"; historyMinDuration=route.historyMinDuration??""; historyMaxDuration=route.historyMaxDuration??""; historyDownloadAvailability=route.historyDownloadAvailability??"all"; historyScroll=route.historyScroll??0; historyFocusedSessionId=route.historyFocusedSessionId??null; focusedPlaylistRowKey=route.focusedPlaylistRowKey??null; const historyRestoreSignature = route.view === "history" ? JSON.stringify(historySearchOptions()) : null; activeArtistName = route.artistName; activeArtistRef = route.artistRef; linkedArtistRefs = route.linkedArtistRefs ?? []; artistProviderOnly = route.artistProviderOnly ?? false; activeArtistTrack = route.artistTrack; artistSection = route.artistSection; restoreArtistScroll(route.artistScroll); librarySource = route.librarySource; searchCategory = route.searchCategory; searchMode = route.searchMode; albumQuery = route.query;
      restoringNativeArtistSnapshot = route.view === "artist" && !route.spotifyArtistId && !route.spotifyAlbumId && Boolean(route.nativeArtistSnapshotKey);
      const localRoute = showsLocalTrackTable(route.view) ? route : undefined;
      const navigation = navigate(route.view, false, !fromWorkspaceTab, { localRoute });
      const restoredOptions = localRoute && JSON.stringify(localPageOptions());
      const restoreIsCurrent = () => restorationEpoch === routeRestorationEpoch && navigationRequest === expectedNavigationRequest
        && view === route.view && collectionId === route.collectionId && provider === route.provider
        && (!restoredOptions || JSON.stringify(localPageOptions()) === restoredOptions);
      await navigation;
      if (!restoreIsCurrent()) return false;
      if (route.view === "artist" && !route.spotifyArtistId && !route.spotifyAlbumId && route.nativeArtistSnapshotKey) {
        const readyArtistPage=await waitForNativeArtistInstance();
        if (!restoreIsCurrent() || !readyArtistPage) return false;
        await readyArtistPage.restoreNavigationSnapshot(route.nativeArtistSnapshotKey);
        if (!restoreIsCurrent()) return false;
      }
      if(route.view==="search"&&restoredRelease){
        await tick();if(!restoreIsCurrent())return false;
        if(restoredRelease.controls)await searchReleaseComponent?.restoreNavigationState(restoredRelease.controls);
        if(!restoreIsCurrent())return false;
      }
    if (route.view === "search" && !restoredRelease && searchNavigationSnapshotKey) {
        const effectiveSearchKey=searchNavigationSnapshotKey;
        const readySearchPanel=await waitForSearchPanelInstance();
        if (!restoreIsCurrent() || !readySearchPanel) return false;
        await readySearchPanel.restoreNavigationSnapshot(effectiveSearchKey);
        if (!restoreIsCurrent()) return false;
      }
      if (route.view === "directory-browser" && route.directorySnapshot) {
        await tick();if (!restoreIsCurrent()) return false;
        await directoryBrowser?.restoreSnapshot(route.directorySnapshot);
        if (!restoreIsCurrent()) return false;
      }
      const historyRestoreIsCurrent = () => route.view === "history" && view === "history" && navigationRequest === expectedNavigationRequest && historyRestoreSignature === JSON.stringify(historySearchOptions());
      if (route.view === "history" && !historyRestoreIsCurrent()) return false;
      if (route.importId) { const saved = browserImports.find((item) => item.id === route.importId); if (saved) { expectedNavigationRequest++; await openBrowserImport(saved, false, false); } }
      else if (route.view === "charts" && route.chartId) await loadSnapshot(route.chartId, expectedNavigationRequest);
      if (!restoreIsCurrent()) return false;
      if (route.view === "charts") await loadGenres(false);
      if (!restoreIsCurrent()) return false;
      if (route.view === "history") {
        const targetCount = Math.max(0, route.historyLoadedCount ?? historyItems.length);
        const signature = historyRestoreSignature!;
        while (historyRestoreIsCurrent() && historyAppliedOptions === signature && historyItems.length < Math.min(targetCount, historyTotal) && historyHasMore) {
          const before = historyItems.length;
          await loadHistory(true);
          if (!historyRestoreIsCurrent()) return false;
          if (historyAppliedOptions !== signature || historyItems.length <= before) break;
        }
        if (!historyRestoreIsCurrent()) return false;
        historyScroll = route.historyScroll ?? 0;
        await tick();
      }
      if (!restoreIsCurrent()) return false;
      if (!localRoute) {
        durationMinimum = route.durationMinimum ?? "";
        durationMaximum = route.durationMaximum ?? "";
        filter = appliedFilter = route.filter;
        localFilter = route.localFilter;
        sort = route.sort;
        descending = route.descending;
        selected = route.selected;
      }
      if (localRoute) {
        const target=route.loadedTrackCount??200;
        while(restoreIsCurrent()&&tracks.length<target&&tracks.length<localPageTotal){const before=tracks.length;await loadLocalPage(true);if(!restoreIsCurrent()||tracks.length<=before)break;}
      }
      requestAnimationFrame(() => { if (restoreIsCurrent() && table) table.scrollTop = route.scroll; });
      return true;
    } finally {
      if (restorationEpoch === routeRestorationEpoch) {
        restoringRoute = false;
        restoringNativeArtistSnapshot = false;
      }
    }
  }
  const latestImports = $derived.by(() => {
    const seen = new Set<string>();
    return browserImports.filter((item) => !seen.has(item.sourceUrl) && Boolean(seen.add(item.sourceUrl)));
  });
  const sidebarImports = $derived(latestImports.map(item => {
    const binding = remotePlaylistBindings.find(binding => binding.sourceCollectionId === item.collectionId || binding.url === item.sourceUrl);
    return binding ? {...item, collectionId: binding.collectionId, ownerName: binding.ownerName, ownerId: binding.ownerId} : item;
  }));
  const visibleCollections = $derived(collections.filter(item => !remotePlaylistBindings.some(binding => binding.sourceCollectionId === item.id || browserImports.some(imported => imported.collectionId === item.id && imported.sourceUrl === binding.url))));

  async function openHistoryOccurrence(sessionId: string) {
    const shownTrackId = (infoTrack || playingTrack)?.id;
    const summary = shownTrackId && trackLibrarySummaryTrackId === shownTrackId ? trackLibrarySummary : null;
    const occurrence = summary?.playedOccurrences?.find(item => item.sessionId === sessionId);
    const range = occurrence ? historyOccurrenceDateRange(occurrence.playedAt) : null;
    if (!range) { setNotice("That playback occurrence is no longer available in recent history."); return; }
    rememberRoute();
    showPlayingInfo = false;
    historyQuery = ""; historyProvider = ""; historyStationId = "";
    historyFrom = range.from; historyTo = range.to; historyOrder = "newest"; historySortField = "sourceOrder"; historySortDirection = "desc";
    historyDownloadAvailability = "all"; historyMinDuration = ""; historyMaxDuration = "";
    historyFocusedSessionId = sessionId; focusedPlaylistRowKey = null;
    await navigate("history", false);
    const targetNavigationRequest = navigationRequest;
    let pages = 0;
    while (view === "history" && navigationRequest === targetNavigationRequest && historyFocusedSessionId === sessionId && !historyItems.some(item => item.sessionId === sessionId) && historyHasMore && pages < 50) {
      const before = historyItems.length;
      await loadHistory(true);
      if (historyItems.length <= before) break;
      pages++;
    }
    if (view !== "history" || navigationRequest !== targetNavigationRequest || historyFocusedSessionId !== sessionId) return;
    if (!historyItems.some(item => item.sessionId === sessionId)) {
      historyFocusedSessionId = null;
      setNotice("That playback occurrence is no longer available in recent history.");
    }
  }
  async function openPlaylistMembership(playlistId: string, trackId: string) {
    // Following a playlist leaves the player, unlike dismissing just the info panel.
    if (showFullNowPlaying) closePhonePlayer();
    else openPlayerPanel(null);
    await phoneOpen("library", () => openPlaylist(playlistId));
    const membershipNavigationRequest = navigationRequest;
    const stillViewingMembership = () => navigationRequest === membershipNavigationRequest &&
      collectionId === playlistId && (view === "collections" ||
        (view === "charts" && activeBrowserImport?.collectionId === playlistId));
    if (!stillViewingMembership()) return;
    const existing = sorted.findIndex(track => track.id === trackId);
    if (existing >= 0) {
      const track = sorted[existing]!;
      selected = track;
      focusedPlaylistRowKey = `${track.id}:${existing}`;
      await tick();
      scrollToTrack(track.id);
      return;
    }
    if (view === "charts") {
      setNotice("The playlist is open, but that track is no longer in its current contents.");
      return;
    }
    const matches = await call<Track[]>("get_tracks", { ids: [trackId] });
    if (!stillViewingMembership()) return;
    const track = matches[0];
    if (!track) { setNotice("That playlist membership is no longer available."); return; }
    filter = appliedFilter = track.title;
    await loadLocalPage();
    if (!stillViewingMembership()) return;
    const index = sorted.findIndex(item => item.id === trackId);
    if (index >= 0) {
      selected = sorted[index]!;
      focusedPlaylistRowKey = `${trackId}:${index}`;
      await tick();
      scrollToTrack(trackId);
    } else setNotice("The playlist is open, but that track is no longer in its current contents.");
  }
  async function openPlaylist(id: string) {
    if (id === "favorites" || id === "history") { await navigate(id); return; }
    const binding = remotePlaylistBindings.find(binding => binding.collectionId === id || binding.sourceCollectionId === id);
    if (binding) id = binding.collectionId;
    const imported = !binding && latestImports.find((item) => item.collectionId === id);
    if (imported) { await openBrowserImport(imported); return; }
    rememberRoute(); collectionId = id;
    await navigate("collections", false);
  }
  async function importPreset(url:string) {
    browserUrl=url;importChoice="import-url";closeImportDialog();
    await requestBrowserImport();
    if(view==="source-browser")setNotice(browserMessage);
  }
  async function openBandcampPlaylist(url: string) {
    if (browserRequest) return;
    closeImportDialog();
    importTargetCollectionId = null;
    importChoice = "import-url";
    browserUrl = url;
    collectionImportPreview = null;
    showImport = true;
    await requestBrowserImport(false);
  }
  async function browseProviderCharts(source: string) {
    if (source === "spotify" || source === "youtube") {
      await searchProviderPlaylists(source);
      return;
    }
    remoteOwner="";remotePlaylistUrl="";
    if(["shazam","lastfm","bandcamp","spotify","youtube"].includes(source)) {
      await navigate("source-browser");provider=source;activeBrowserImport=null;chart=null;tracks=[];collectionId="";return;
    }
    await navigate("charts"); provider = source; activeBrowserImport = null; chart = null; tracks = []; genreUrl = ""; genres = []; await loadGenres();
  }
  async function searchProviderPlaylists(source: "spotify" | "youtube") {
    catalogSearchSource = source;
    catalogSearchKind = "playlists";
    catalogSearchRequest++;
    await navigate("search");
  }
  async function openRemotePlaylist(source: "spotify" | "youtube", url: string) {
    // The sidebar can open a provider playlist from any view. Record the user's
    // actual current route once before changing providers; routing through the
    // provider list first would add an empty intermediate Back destination.
    rememberRoute();
    remotePlaylistUrl = url;
    if (view !== "source-browser" || provider !== source) {
      remoteOwner = "";
      provider = source;
      activeBrowserImport = null;
      chart = null;
      collectionId = "";
      await navigate("source-browser", false);
      tracks = [];
    }
  }
  let spotifyLinkRequest = 0;
  async function openSpotifyLink(link: SpotifyLink) {
    const request = ++spotifyLinkRequest;
    const sourceNavigation = navigationRequest;
    const sourceTab = activeWorkspaceTab;
    const current = () => request === spotifyLinkRequest && navigationRequest === sourceNavigation && activeWorkspaceTab === sourceTab;
    const revealPage = () => {
      showFullNowPlaying = false;
      showFullscreenLyrics = false;
      openPlayerPanel(null);
    };
    if (link.kind === "track") {
      error = "";
      setNotice("Opening Spotify track…");
      try {
        const track = await call<Track>("browse_spotify_track", { trackId: link.id });
        if (!current()) return;
        if (track.provider !== "spotify" || track.providerId !== link.id || track.sourceUrl !== link.url) {
          throw new Error("Spotify returned a different track.");
        }
        showFullscreenLyrics = false;
        openPlayerPanel("info", track);
      } catch (failure) {
        if (current()) error = `Could not open the Spotify track. ${friendlySpotifyError(failure)}`;
      } finally {
        if (current()) setNotice("");
      }
      return;
    }
    revealPage();
    if (link.kind === "album") await openSpotifyAlbum(link.id, "");
    else if (link.kind === "artist") await openSpotifyTrackArtist({ provider: "spotify", id: link.id, name: "" });
    else await openRemotePlaylist("spotify", link.url);
  }
  async function openRemoteOwnerProfile(source: "spotify" | "youtube", ownerUrl: string) {
    if (source !== "spotify") {
      await run(() => call("open_external_url", { url: ownerUrl }));
      return;
    }
    const profileUrl = normalizeSpotifyUserProfileUrl(ownerUrl);
    if (!profileUrl) { error = "This Spotify creator link is not a valid public user profile URL."; return; }
    rememberRoute();
    spotifyArtistId = ""; spotifyAlbumId = ""; spotifyArtistSearchFallback = null;
    activeArtistName = ""; activeArtistRef = null; linkedArtistRefs = []; activeArtistTrack = null; artistSection = "overview"; restoreArtistScroll(0);
    collectionId = ""; activeBrowserImport = null; chart = null; tracks = [];
    provider = "spotify"; remoteOwner = profileUrl; remotePlaylistUrl = "";
    await navigate("source-browser", false);
  }
  async function openCurrentPlaylistCreator() {
    const creator = currentPlaylistCreator;
    if (!creator?.ownerUrl) return;
    if (creator.provider === "spotify") { await openRemoteOwnerProfile("spotify", creator.ownerUrl); return; }
    await run(() => call("open_external_url", { url: creator.ownerUrl }));
  }
  async function openRemoteSearchResult(row: {id?:string;sourceId:string;kind:string;url?:string|null;title:string;artworkUrl?:string|null;data?:unknown}) {
    if(row.kind==="artist"&&row.sourceId==="spotify") {
      const id=row.id?.replace(/^spotify:(?:artist:)?/,"") || row.url?.match(/\/artist\/([a-zA-Z0-9]+)/)?.[1];
      if(!id || !/^[A-Za-z0-9]{10,64}$/.test(id)){error="This Spotify result has no usable artist ID.";return;}
      const data = row.data as { id?: string; artworkUrl?: string } | null;
      const artworkUrl = row.artworkUrl ?? (data?.id === id ? data.artworkUrl : null);
      return discoverArtistRef({ provider: "spotify", id }, "overview", [], row.title, false, artworkUrl);
    }
    if(row.kind==="artist") { await discoverArtist({id:`${row.sourceId}:artist-search`,provider:row.sourceId,providerId:"artist-search",sourceUrl:row.url??"",artist:row.title,title:"",favorite:false,provenance:{}});return; }
    if (row.kind === "album" && row.sourceId === "spotify") {
      const rowId = row.id?.replace(/^spotify:(?:album:)?/, "");
      let urlId: string | undefined;
      if (row.url) {
        try {
          const url = new URL(row.url);
          if (url.protocol === "https:" && url.hostname === "open.spotify.com" && !url.username && !url.password)
            urlId = url.pathname.match(/^\/(?:intl-[a-z-]+\/)?album\/([A-Za-z0-9]{22})\/?$/)?.[1];
        } catch { /* The result ID can still identify this album. */ }
      }
      const id = rowId && /^[A-Za-z0-9]{22}$/.test(rowId) ? rowId : urlId;
      if (!id || (urlId && urlId !== id)) { error = "This Spotify result has no usable album ID."; return; }
      await openSpotifyAlbum(id, row.title);
      return;
    }
    if(row.kind==="album") { if(row.url)await importPreset(row.url);return; }
    if ((row.sourceId === "spotify" || row.sourceId === "youtube") && row.kind === "playlist") {
      rememberRoute(); provider = row.sourceId; remoteOwner = ""; remotePlaylistUrl = row.url ?? ""; activeBrowserImport = null; chart = null; tracks = []; collectionId = "";
      await navigate("source-browser", false); return;
    }
    if ((row.sourceId === "spotify" && row.kind === "profile") || (row.sourceId === "youtube" && row.kind === "channel")) {
      rememberRoute(); provider = row.sourceId; remoteOwner = row.url ?? row.title; remotePlaylistUrl = ""; activeBrowserImport = null; chart = null; tracks = []; collectionId = "";
      await navigate("source-browser", false); return;
    }
    await browseProviderCharts(row.sourceId);
  }
  async function chooseLibrarySource(source: string) {
    rememberRoute(); librarySource = source; libraryBrowser = initialLibraryBrowserState();
    await navigate("library", false);
  }
  async function syncMirrors() {
    if (!desktop() && !untrack(() => settings.playlistFolderId)) return;
    try {
      const result = await call<{ synchronized: number; repairedTrackMetadata?: number; warnings: string[]; mirrorsDirectory?: string; pausedMirrors?: string[]; sources?: {collectionId?: string | null}[] }>("sync_playlists");
      mirrorStatus = result.warnings?.join(" · ") ?? "";
      if (untrack(() => settings.playlistMirroringEnabled === false)) return;
      pausedMirrors = result.pausedMirrors ?? []; localPlaylistIds = result.sources?.map((source) => source.collectionId).filter((id): id is string => Boolean(id)) ?? [];
      collections = await call<Collection[]>("list_collections");
      if ((result.repairedTrackMetadata ?? 0) > 0) requestLocalPrefixRefresh(undefined, true);
      if ((result.repairedTrackMetadata ?? 0) > 0) {
        const ids=[...queueTracks.map(track=>track.id),...(playingTrack?[playingTrack.id]:[]),...(selected?[selected.id]:[])];
        const byId=await getTracksInBatches(ids);
        if (playingTrack) playingTrack=byId.get(playingTrack.id) ?? playingTrack;
        if (selected) selected=byId.get(selected.id) ?? selected;
        queueTracks=queueTracks.map(track=>byId.get(track.id) ?? track);
      }
    } catch (failure) { mirrorStatus = String(failure); }
  }
  function refreshQueue() {

    queueIndex = playbackQueue.currentIndex;
    queueTracks = [...playbackQueue.tracks];
    repeatMode = playbackQueue.repeat;
    playbackQueueGeneration++;
    resetTrackFailureHistoryForQueue(automationQueueProjection.revision, automationQueueProjection.sourceKey);
    playbackQueueSaveError = savePlaybackQueue(playbackQueue)
      ? ""
      : "Your playback queue couldn't be saved. You can continue listening, but changes may be lost after restarting Burrata.";
  }
  async function advanceQueue(direction: number, ended = false, failedSkips = 0, requestId: string | null = null) {

      if (!ended) clearPlaybackSkipNotice();
      await nativeCommand({action:direction > 0 ? "next" : "previous"});
      return;

  }
  let lastPersistedPlaybackPosition: {trackId:string;position:number;savedAt:number} | null = null;

  function restorePlaybackPosition() {
    if (typeof localStorage === "undefined") return;
    try {
      const value = JSON.parse(backupStartupReadStorage.getItem(PLAYBACK_POSITION_KEY) ?? "null") as NativePositionBookmark | null;
      if (!validNativePositionBookmark(value) || value.position <= 0 ||
          Date.now() - value.savedAt > 30 * 24 * 60 * 60 * 1000 ||
          !nativeBookmarkMatchesOccurrence(value, playbackQueue.current?.id, playbackQueue.currentEntry?.entryId)) return;
      resumeTrackId = value.trackId;
      resumePosition = value.position;
      resumeDuration = validDuration(value.duration) ? value.duration : undefined;
      position = resumePosition;
      previewStatus = `Ready to resume from ${time(resumePosition)}`;
    } catch { /* Ignore corrupt or inaccessible saved state. */ }
  }

  function updateArtwork(track: Track, artworkUrl: string) {
    if (artworkUrl.startsWith("https://")) artworkFilePaths.delete(track.id);
    if (playingTrack?.id === track.id) { playingTrack = { ...playingTrack, artworkUrl }; void publishAutomationPlayback(); }
    if (selected?.id === track.id) selected = { ...selected, artworkUrl };
  }
  function originalArtworkSource(url: string | null | undefined): string | null | undefined {
    if (!url || url.startsWith("https://")) return url;
    for (const [original, cached] of artworkCache) if (cached.url === url) return original;
    return url;
  }
  function nativeCoverAssetId(snapshot: NativePlaybackSnapshot | null | undefined): string | undefined {
    if (!snapshot?.track || (snapshot.quality?.sourceKind && snapshot.quality.sourceKind !== "localAsset")) return undefined;
    return snapshot.quality?.assetId ?? snapshot.track.assetId ?? undefined;
  }
  function cacheEmbeddedArtwork(assetId: string) {
    const cached = embeddedArtworkCache.get(assetId);
    if (cached) {
      embeddedArtworkCache.delete(assetId);
      embeddedArtworkCache.set(assetId, cached);
      return cached.request;
    }
    const request = call<string | null>("cache_asset_artwork", { assetId }).then(path => {
      if (!path) return undefined;
      const cover = { path, url: playable(path) };
      const entry = embeddedArtworkCache.get(assetId);
      if (entry?.request === request) entry.cover = cover;
      return cover;
    }).catch(() => {
      if (embeddedArtworkCache.get(assetId)?.request === request) embeddedArtworkCache.delete(assetId);
      return undefined;
    });
    embeddedArtworkCache.set(assetId, { request });
    if (embeddedArtworkCache.size > 64) {
      const oldest = embeddedArtworkCache.keys().next().value;
      if (oldest !== undefined) embeddedArtworkCache.delete(oldest);
    }
    return request;
  }
  async function cacheCover(track: Track, assetId = assetIdForTrack(track), isCurrent = () => true) {
    if (assetId) {
      const embedded = await cacheEmbeddedArtwork(assetId);
      if (!isCurrent()) return;
      if (embedded) { artworkFilePaths.set(track.id, embedded.path); updateArtwork(track, embedded.url); return; }
    }
    const url = track.artworkUrl; if (!url || !url.startsWith("https://")) return;
    try {
      let cached = artworkCache.get(url);
      if (!cached) { const path = await call<string>("cache_artwork", { url }); cached = { path, url: playable(path) }; artworkCache.set(url, cached); }
      if (!isCurrent()) return;
      artworkFilePaths.set(track.id, cached.path);
      updateArtwork(track, cached.url);
    } catch { /* The image error handler can try a source thumbnail. */ }
  }
  async function recoverDisplayArtwork(track: Track, failed: string) {
    const matches = (item: Track | null | undefined) => item?.id === track.id && item.artworkUrl === failed;
    const isCurrent = () => artworkDisplayActive && (matches(playingTrack) || (showPlayingInfo && matches(infoTrack ?? playingTrack)));
    if (!isCurrent()) return;
    if (failed.startsWith("asset:")) {
      failedArtwork = { ...failedArtwork, [failed]: true };
      const displayUrl = await artworkDisplayCache.recover(failed, path => call<string>("read_cached_artwork_display", {path}), isCurrent);
      if (!isCurrent()) return;
      if (displayUrl) artworkDisplayUrls = artworkDisplayCache.snapshot();
      return;
    }
    recoverArtwork(track, failed);
  }
  const currentArtworkRecoveryIdentity=$derived(JSON.stringify([
    playingTrack?.id,playingTrack?.artworkUrl,
    showPlayingInfo?(infoTrack??playingTrack)?.id:null,
    showPlayingInfo?(infoTrack??playingTrack)?.artworkUrl:null,
  ]));
  $effect(()=>{
    currentArtworkRecoveryIdentity;
    // Blacklisting removes the failed image, so revisiting an evicted URL cannot
    // rely on another image error. Retry on identity changes only, never on our
    // own blacklist/display publication or on position-only native snapshots.
    untrack(()=>{
      for(const track of [playingTrack,showPlayingInfo?(infoTrack??playingTrack):null]){
        const url=track?.artworkUrl;
        if(track&&url?.startsWith("asset:")&&failedArtwork[url]&&!artworkDisplayUrls[url])void recoverDisplayArtwork(track,url);
      }
    });
  });
  function recoverArtwork(track: Track, failed = track.artworkUrl) {
    if (!failed || track.artworkUrl !== failed) return;
    failedArtwork = { ...failedArtwork, [failed]: true };
    const candidate = playingTrack?.id === track.id ? playingCandidate : importedAudioCandidate(track);
    if (candidate?.provider !== "youtube") return;
    try {
      const url = new URL(candidate.url);
      const id = url.hostname === "youtu.be" ? url.pathname.slice(1) : url.searchParams.get("v");
      if (!id || !/^[A-Za-z0-9_-]+$/.test(id)) return;
      const alternate = ["hqdefault", "mqdefault"].map((size) => `https://i.ytimg.com/vi/${id}/${size}.jpg`).find((value) => value !== failed && !failedArtwork[value]);
      if (alternate) updateArtwork(track, alternate);
    } catch { /* Keep the placeholder when the source has no artwork. */ }
  }
  const playerPosition = $derived((position));
  const liveRadioPlayback = $derived(isStationPlaybackTrack(playingTrack));
  const playerDuration = $derived.by(() => {
    // Media element properties are not reactive; durationchange updates this signal.
    duration;
    const provenance = playingTrack?.provenance as { sourceKind?: string } | null | undefined;
    const liveRadio = playingTrack?.provider === "radioparadise" || playingTrack?.provider === "internet-radio"
      || playingTrack?.provider === "radio" && provenance?.sourceKind === "radio";

      if (duration > 0 || !paused) return duration;
      return liveRadio || !playingTrack ? duration : playableDuration(playingTrack) ?? (playingTrack.id === resumeTrackId ? resumeDuration : undefined) ?? duration;

  });
  async function cancelLocalWaveformAnalysis(message = "Waveform analysis cancelled.") {
    localWaveformAnalysisRequest++;
    const jobId = localWaveformAnalysisJobId;
    localWaveformAnalysisJobId = null;
    localWaveformAnalysisOwnerKey = "";
    if (jobId) await call("cancel_local_waveform_analysis", { jobId }).catch(() => {});
    localWaveformAnalysisStatus = message;
  }
  async function analyzeCurrentLocalWaveform() {
    const assetId = waveformLocalAssetId;
    const trackId = waveformTrackId;
    const generation = waveformGeneration;
    if (!assetId || !trackId || generation === null || !waveformEnabled) return;
    if (localWaveformAnalysisJobId) await cancelLocalWaveformAnalysis("Replacing previous waveform request…");
    const request = ++localWaveformAnalysisRequest;
    const isCurrent = () => request === localWaveformAnalysisRequest && waveformEnabled && waveformLocalAssetId === assetId && waveformTrackId === trackId && waveformGeneration === generation;
    localWaveformAnalysisStatus = "Checking registered audio file…";
    try {
      const asset = await call<LocalAsset | null>("get_asset_by_id", { assetId });
      if (!isCurrent()) return;
      if (!asset || asset.id !== assetId || !/^[a-f0-9]{64}$/i.test(asset.hash)) {
        localWaveformAnalysisStatus = "A complete waveform is unavailable for this file.";
        return;
      }
      void analyzeCurrentLocalPlaybackDetails(asset);
      const requestData = { assetId, expectedHash: asset.hash, binCount: 1200 };
      const install = async (record: {
        assetId: string; fileHash: string; analyzerVersion: string; durationSeconds: number;
        bins: Array<{ min: number; max: number } | null>; complete: boolean; scope?: "wholeTrack" | "playbackRange";
      }) => {
        if (!isCurrent() || record.assetId !== assetId || record.fileHash !== asset.hash || record.analyzerVersion !== "ffmpeg-mono-peaks-8khz-v1" ||
            record.bins.length !== 1200 || !Number.isFinite(record.durationSeconds) || record.durationSeconds <= 0) return false;
        const waveform = waveformData;
        const playbackRange = playingTrack?.playbackRange;
        const nativeChapter = (nativeSnapshot?.chapter);
        const startSeconds = nativeChapter?.startSeconds ?? playbackRange?.startTime ?? 0;
        const endSeconds = nativeChapter?.endSeconds ?? playbackRange?.endTime ?? record.durationSeconds;
        const isPlaybackRange = startSeconds > 0.001 || endSeconds < record.durationSeconds - 0.001;
        const bins = isPlaybackRange
          ? waveform.cropWaveformBins({ bins: record.bins, durationSeconds: record.durationSeconds, startSeconds, endSeconds, outputBinCount: 1200 })
          : record.bins;
        const waveformDurationSeconds = isPlaybackRange ? endSeconds - startSeconds : record.durationSeconds;
        playbackWaveform = waveform.localWaveformSnapshot({
          generation, trackId, durationSeconds: waveformDurationSeconds, bins,
          complete: !isPlaybackRange && record.complete,
          scope: isPlaybackRange ? "playbackRange" : "wholeTrack",
        });
        verifiedLocalWaveformBinding = {
          trackId, assetId, fileHash: asset.hash,
          fullTrack: record.complete && record.scope === "wholeTrack" && record.bins.every(bin => bin !== null),
        };
        playbackWaveformReason = "";
        localWaveformAnalysisStatus = "Full local waveform ready.";
        return true;
      };
      const cached = await call<Parameters<typeof install>[0] | null>("get_local_waveform_analysis", requestData);
      if (!isCurrent()) return;
      if (cached && await install(cached)) return;
      const jobId = await call<string>("start_local_waveform_analysis", requestData);
      if (!isCurrent()) { await call("cancel_local_waveform_analysis", { jobId }).catch(() => {}); return; }
      localWaveformAnalysisJobId = jobId;
      localWaveformAnalysisOwnerKey = `${trackId}\u0000${assetId}\u0000${generation}`;
      localWaveformAnalysisStatus = "Analyzing the registered audio file…";
      while (isCurrent()) {
        await new Promise(resolve => window.setTimeout(resolve, 500));
        if (!isCurrent()) break;
        const status = await call<{
          jobId: string; status: string; assetId: string; fileHash: string; binCount: number;
          durationSeconds?: number | null; processedSeconds: number; error?: string | null;
        }>("get_local_waveform_analysis_status", { jobId });
        if (status.jobId !== jobId || status.assetId !== assetId || status.fileHash !== asset.hash || status.binCount !== 1200) {
          localWaveformAnalysisStatus = "Waveform analysis result did not match the current audio file.";
          break;
        }
        if (status.status === "completed") {
          const record = await call<Parameters<typeof install>[0] | null>("get_local_waveform_analysis", requestData);
          if (!record || !await install(record)) localWaveformAnalysisStatus = "Waveform analysis finished, but a verified cached waveform is unavailable.";
          break;
        }
        if (status.status === "failed" || status.status === "cancelled") {
          localWaveformAnalysisStatus = status.error ?? (status.status === "cancelled" ? "Waveform analysis cancelled." : "Waveform analysis failed.");
          break;
        }
        const total = status.durationSeconds ?? asset.durationSeconds ?? 0;
        const progress = total > 0 ? Math.min(99, Math.floor(status.processedSeconds / total * 100)) : 0;
        localWaveformAnalysisStatus = `Analyzing local audio… ${progress}%`;
      }
      if (!isCurrent()) await call("cancel_local_waveform_analysis", { jobId }).catch(() => {});
      if (localWaveformAnalysisJobId === jobId) {
        localWaveformAnalysisJobId = null;
        localWaveformAnalysisOwnerKey = "";
      }
    } catch (failure) {
      if (isCurrent()) localWaveformAnalysisStatus = failure instanceof Error ? failure.message : "Waveform analysis is unavailable.";
      localWaveformAnalysisJobId = null;
      localWaveformAnalysisOwnerKey = "";
    }
  }
  async function analyzeCurrentLocalPlaybackDetails(asset: LocalAsset) {
    const track = playingTrack;
    if (!track || track.id !== waveformTrackId || asset.id !== waveformLocalAssetId || asset.recordingId !== track.id) return;
    const owner = `${track.id}\u0000${asset.id}\u0000${asset.hash}`;
    if (currentLocalAnalysisOwner === owner) return;
    const fields = [...(!track.bpm ? ["bpm"] : []), ...(!track.key?.trim() ? ["key"] : [])];
    currentLocalAnalysisOwner = owner;
    currentLocalAnalysisResult = null;
    currentLocalAnalysisStatus = "";
    if (!fields.length) return;
    const request = ++currentLocalAnalysisRequest;
    const isCurrent = () => request === currentLocalAnalysisRequest && currentLocalAnalysisOwner === owner &&
      playingTrack?.id === track.id && waveformLocalAssetId === asset.id;
    currentLocalAnalysisStatus = fields.includes("key") ? "Analyzing musical key from the full file…" : "Analyzing BPM from the full file…";
    try {
      const started = await call<SelectedAnalysisJob>("start_selected_asset_analysis", { assetIds: [asset.id], fields });
      if (!isCurrent()) { if (started?.jobId) void call("cancel_selected_asset_analysis", {jobId:started.jobId}).catch(()=>{}); return; }
      if (!started?.jobId) throw new Error("Full-file analysis is unavailable.");
      currentLocalAnalysisJobId = started.jobId;
      let job = started;
      while (isCurrent() && !["completed", "failed", "cancelled"].includes(job.state)) {
        await new Promise(resolve => window.setTimeout(resolve, 500));
        if (!isCurrent()) return;
        job = await call<SelectedAnalysisJob>("get_selected_asset_analysis", {jobId:started.jobId});
        if (!job || job.jobId !== started.jobId) throw new Error("Full-file analysis is unavailable.");
      }
      if (!isCurrent()) return;
      const row = job.results.find(item => item.assetId === asset.id && item.recordingId === track.id);
      const result = row?.analysis;
      if (row?.status !== "completed" || !result || result.scope !== "wholeTrack" || result.coverage < 0.99 ||
          result.resource.kind !== "registeredAsset" || result.resource.assetId !== asset.id ||
          result.resource.recordingId !== track.id || result.resource.fileHash !== asset.hash) {
        currentLocalAnalysisStatus = row?.error || "No confident full-file estimate is available.";
        return;
      }
      currentLocalAnalysisResult = result;
      currentLocalAnalysisStatus = result.key ? "Full-file analysis ready." : "No confident key estimate is available.";
    } catch (failure) {
      if (isCurrent()) currentLocalAnalysisStatus = failure instanceof Error ? failure.message : "Full-file analysis is unavailable.";
    } finally {
      if (isCurrent()) currentLocalAnalysisJobId = null;
    }
  }
  $effect(() => {
    const trackId = waveformTrackId, assetId = waveformLocalAssetId;
    const result = currentLocalAnalysisResult;
    if (currentLocalAnalysisOwner && (!trackId || !assetId || currentLocalAnalysisOwner.split("\u0000")[0] !== trackId ||
        currentLocalAnalysisOwner.split("\u0000")[1] !== assetId)) {
      currentLocalAnalysisRequest++;
      const jobId = currentLocalAnalysisJobId;
      currentLocalAnalysisJobId = null; currentLocalAnalysisOwner = "";
      currentLocalAnalysisResult = null; currentLocalAnalysisStatus = "";
      if (jobId) void call("cancel_selected_asset_analysis", {jobId}).catch(()=>{});
    }
    if (!desktop() || paused || !showPlayingInfo || infoTrack && infoTrack.id !== trackId || !assetId || !trackId || result) return;
    const expectedAsset = assetId, expectedTrack = trackId;
    let active = true;
    untrack(() => { void call<LocalAsset | null>("get_asset_by_id", {assetId}).then(asset => {
      if (active && asset && waveformLocalAssetId === expectedAsset && playingTrack?.id === expectedTrack) void analyzeCurrentLocalPlaybackDetails(asset);
    }).catch(()=>{}); });
    return () => { active = false; };
  });
  let automaticLocalWaveformOwner = "";
  $effect(() => {
    const enabled = waveformEnabled, assetId = waveformLocalAssetId, trackId = waveformTrackId, generation = waveformGeneration;
    if (!enabled || !assetId || !trackId || generation === null) { automaticLocalWaveformOwner = ""; return; }
    if (!desktop() || paused) return;
    const owner = `${trackId}\u0000${assetId}\u0000${generation}`;
    if (automaticLocalWaveformOwner === owner) return;
    automaticLocalWaveformOwner = owner;
    untrack(() => { void analyzeCurrentLocalWaveform(); });
  });
  $effect(() => {
    const owner = `${waveformTrackId ?? ""}\u0000${waveformLocalAssetId ?? ""}\u0000${waveformGeneration ?? ""}`;
    const jobId = localWaveformAnalysisJobId;
    const jobOwner = localWaveformAnalysisOwnerKey;
    if (jobId && (!waveformEnabled || !waveformTrackId || !waveformLocalAssetId || waveformGeneration === null || owner !== jobOwner)) {
      void cancelLocalWaveformAnalysis();
    }
  });
  let previousLocalWaveformOwner = "";
  $effect(() => {
    const trackId = waveformTrackId;
    const assetId = waveformLocalAssetId;
    const generation = waveformGeneration;
    const owner = `${trackId ?? ""}\u0000${assetId ?? ""}\u0000${generation ?? ""}`;
    const previousOwner = previousLocalWaveformOwner;
    previousLocalWaveformOwner = owner;
    const binding = verifiedLocalWaveformBinding;
    if (binding && (binding.trackId !== trackId || binding.assetId !== assetId)) {
      verifiedLocalWaveformBinding = null;
      if (playbackWaveform?.source === "local-analysis") playbackWaveform = null;
      playbackWaveformReason = "";
      localWaveformAnalysisStatus = "";
      return;
    }
    if (!binding || !binding.fullTrack || !waveformEnabled || !trackId || !assetId || generation === null || localWaveformAnalysisJobId) return;
    const alreadyBound = playbackWaveform?.source === "local-analysis" && playbackWaveform.trackId === trackId && playbackWaveform.generation === generation;
    if (alreadyBound || !previousOwner) return;
    const previousResource = previousOwner.split("\u0000").slice(0, 2).join("\u0000");
    const currentResource = `${trackId}\u0000${assetId}`;
    if (previousResource !== currentResource) return;
    // A chapter or user-selected range has its own seek axis. Keep its existing
    // range-local policy; only rebind a verified whole-track cache to a
    // whole-track playback owner here.
    if (playingTrack?.playbackRange || nativeSnapshot?.chapter) return;

    const request = ++localWaveformCacheRebindRequest;
    localWaveformCacheRebindOwnerKey = owner;
    const isCurrent = () => request === localWaveformCacheRebindRequest && waveformEnabled && waveformTrackId === trackId &&
      waveformLocalAssetId === assetId && waveformGeneration === generation && true &&
      verifiedLocalWaveformBinding?.trackId === trackId && verifiedLocalWaveformBinding.assetId === assetId &&
      verifiedLocalWaveformBinding.fileHash === binding.fileHash && verifiedLocalWaveformBinding.fullTrack;
    const clearUnverifiedBinding = () => {
      if (!isCurrent()) return;
      verifiedLocalWaveformBinding = null;
      if (playbackWaveform?.source === "local-analysis") playbackWaveform = null;
      playbackWaveformReason = "Waveform cache could not be verified for this audio file.";
    };
    void (async () => {
      try {
        const asset = await call<LocalAsset | null>("get_asset_by_id", { assetId });
        if (!isCurrent()) return;
        if (!asset || asset.id !== assetId || asset.hash !== binding.fileHash || !/^[a-f0-9]{64}$/i.test(asset.hash)) {
          clearUnverifiedBinding();
          return;
        }
        const record = await call<{
          assetId: string; fileHash: string; analyzerVersion: string; durationSeconds: number;
          bins: Array<{ min: number; max: number } | null>; complete: boolean; scope?: "wholeTrack" | "playbackRange";
        } | null>("get_local_waveform_analysis", { assetId, expectedHash: asset.hash, binCount: 1200 });
        if (!isCurrent()) return;
        if (!record || record.assetId !== assetId || record.fileHash !== asset.hash || record.analyzerVersion !== "ffmpeg-mono-peaks-8khz-v1" ||
            record.scope !== "wholeTrack" || record.complete !== true || record.bins.length !== 1200 || record.bins.some(bin =>
              !bin || !Number.isFinite(bin.min) || !Number.isFinite(bin.max) || bin.min < -1 || bin.max > 1 || bin.min > bin.max) ||
            !Number.isFinite(record.durationSeconds) || record.durationSeconds <= 0) {
          clearUnverifiedBinding();
          return;
        }
        const waveform = waveformData;
        if (!isCurrent()) return;
        playbackWaveform = waveform.localWaveformSnapshot({
          generation, trackId, durationSeconds: record.durationSeconds,
          bins: record.bins, complete: true, scope: "wholeTrack",
        });
        playbackWaveformReason = "";
        localWaveformAnalysisStatus = "Full local waveform ready.";
      } catch {
        clearUnverifiedBinding();
      } finally {
        if (localWaveformCacheRebindOwnerKey === owner) localWaveformCacheRebindOwnerKey = "";
      }
    })();
    if (!localWaveformAnalysisJobId) localWaveformAnalysisStatus = "";
  });
  onMount(() => () => {
    localWaveformAnalysisRequest++;
    currentLocalAnalysisRequest++;
    const detailsJobId = currentLocalAnalysisJobId;
    if (detailsJobId) void call("cancel_selected_asset_analysis", {jobId:detailsJobId}).catch(()=>{});
    const jobId = localWaveformAnalysisJobId;
    if (jobId) void call("cancel_local_waveform_analysis", { jobId }).catch(() => {});
  });
  $effect(() => {
    const enabled = waveformEnabled || npGridBar;
    const resource = currentStreamMediaResource();
    const generation = waveformGeneration;
    const playerDurationSeconds = playerDuration;
    if (!enabled || !resource || generation === null || !Number.isFinite(playerDurationSeconds) || playerDurationSeconds <= 0) {
      streamWaveformCacheLookupOwner = "";
      return;
    }
    const owner = `${resource.key}:${generation}`;
    if (streamWaveformCacheLookupOwner === owner) return;
    streamWaveformCacheLookupOwner = owner;
    let active = true;
    void (async () => {
      try {
        const trackContext = playingTrack;
        if (!trackContext || trackContext.id !== resource.trackId) return;
        const analysis = await call<WholeTrackAnalysisDto | null>("get_cached_stream_media_analysis", {
          track: streamMediaTrackContext(trackContext, resource.provider, resource.sourceId),
          provider: resource.provider, sourceId: resource.sourceId,
          durationSeconds: resource.durationSeconds, audioVariant: resource.audioVariant ?? null,
        });
        if (!active || currentStreamMediaResource()?.key !== resource.key || waveformGeneration !== generation) return;
        if (!analysis) {
          playbackWaveformReason = "No complete cached waveform is available for this stream; observed playback remains partial.";
          return;
        }
        const stillOwnsLookup = () => active && (waveformEnabled || npGridBar) && waveformGeneration === generation &&
          currentStreamMediaResource()?.key === resource.key;
        if (await installStreamMediaWaveform(analysis, resource, generation, stillOwnsLookup)) {
          if (!stillOwnsLookup()) return;
          streamMediaAnalysisResult = analysis;
          streamMediaAnalysisResultKey = resource.key;
          streamMediaAnalysisStatus = "Complete waveform cache available for this exact stream resource.";
          playbackWaveformReason = "Full waveform is cached for this exact verified stream source.";
        } else if (stillOwnsLookup()) {
          playbackWaveformReason = "A complete waveform is unavailable for this exact stream resource; observed playback remains partial.";
        }
      } catch {
        if (active) playbackWaveformReason = "No complete waveform is cached for this stream; observed playback remains partial.";
      }
    })();
    return () => {
      active = false;
      // A metadata refresh can invalidate a pending exact-resource lookup.
      // Its replacement effect must be allowed to retry the same resource.
      if (streamWaveformCacheLookupOwner === owner) streamWaveformCacheLookupOwner = "";
    };
  });
  $effect(() => {
    const trackId = waveformTrackId;
    const generation = waveformGeneration;
    const durationSeconds = playerDuration;
    const startSeconds = nativeSnapshot?.chapter?.startSeconds ?? playingTrack?.playbackRange?.startTime ?? 0;
    // This effect owns native observer snapshots only. WebView cache/observer
    // snapshots have a separate lifecycle and must survive metadata refreshes
    // that rerun this effect for the same playback item.
    const observerPaused = paused;
    // Cache binding is asynchronous. Take a fresh final sample once it is ready,
    // including while paused, so restored coverage cannot replace new bins.
    const observerBinding = observedWaveformBinding;
    void observerBinding;
    if (!waveformDemandWanted) return;
    if (!trackId || generation === null || !Number.isFinite(durationSeconds) || durationSeconds <= 0 || durationSeconds > 86_400) {
      playbackWaveform = null;
      playbackWaveformReason = "";
      return;
    }
    let active = true;
    let inFlight = false;
    const poll = async () => {
      const owner = `${trackId ?? ""}\u0000${waveformLocalAssetId ?? ""}\u0000${generation ?? ""}`;
      const completeAnalysisWaveformIsCurrent = playbackWaveform?.source === "local-analysis" && playbackWaveform.complete &&
        playbackWaveform.trackId === trackId && playbackWaveform.generation === generation || currentStreamWaveformMatchesPlayback() &&
        playbackWaveform?.trackId === trackId && playbackWaveform.generation === generation;
      const previewOwner = cachedStreamAnalysisCurrentOwnerKey;
      if (currentAhead?.complete && playbackWaveform?.generation === generation) return;
      const observedComplete = playbackWaveform?.source === "observed-playback" && playbackWaveform.complete && playbackWaveform.trackId === trackId && playbackWaveform.generation === generation;
      if (!active || inFlight || localWaveformAnalysisJobId || localWaveformCacheRebindOwnerKey === owner || completeAnalysisWaveformIsCurrent || observedComplete) return;
      if (!supports("get_playback_waveform")) return;
      inFlight = true;
      try {
        const result = await call<{
          generation: number; durationSeconds: number; bins: Array<{ min: number; max: number } | null>;
          ahead?: AheadPreview;
          observedFraction: number; continuousFromZero: boolean; observedEndSeconds: number | null;
          complete: boolean; reason?: string | null;
        } | null>("get_playback_waveform", { generation, startSeconds, durationSeconds, binCount: 1200 });
        const currentFullLocalWaveform = playbackWaveform?.source === "local-analysis" && playbackWaveform.complete &&
          playbackWaveform.trackId === trackId && playbackWaveform.generation === generation || currentStreamWaveformMatchesPlayback() &&
          playbackWaveform?.trackId === trackId && playbackWaveform.generation === generation;
        if (!active || !result || localWaveformAnalysisJobId || localWaveformCacheRebindOwnerKey === owner || currentFullLocalWaveform || playingTrack?.id !== trackId || nativeSnapshot?.generation !== generation || !true) return;
        if (!Number.isSafeInteger(result.generation) || result.generation !== generation ||
            !Number.isFinite(result.durationSeconds) || result.durationSeconds <= 0 ||
            !Array.isArray(result.bins) || result.bins.length > 4096) {
          playbackWaveform = null;
          playbackWaveformReason = "Waveform data is unavailable for this playback position.";
          return;
        }
        if (previewOwner !== cachedStreamAnalysisCurrentOwnerKey) return;
        if (result.ahead && Array.isArray(result.ahead.bins) && result.ahead.bins.length <= 4096) {
          aheadPreview = { owner: previewOwner, data: result.ahead };
        } else aheadPreview = null;
        // Unchanged result (same coverage, same owner): keep the current snapshot so nothing downstream recomputes.
        const pollKey = `${owner}|${result.durationSeconds}|${result.observedFraction}|${result.observedEndSeconds}|${result.complete}|${result.bins.length}`;
        if (pollKey === lastWaveformPollKey && playbackWaveform?.source === "observed-playback" && playbackWaveform.trackId === trackId && playbackWaveform.generation === generation) return;
        lastWaveformPollKey = pollKey;
        const bins = result.bins.map((bin) => bin && Number.isFinite(bin.min) && Number.isFinite(bin.max) && bin.min >= -1 && bin.max <= 1 && bin.min <= bin.max
          ? { min: bin.min, max: bin.max } : null);
        observedWaveformSnapshotOwner = currentObservedWaveformOwnerKey();
        playbackWaveform = {
          generation: result.generation,
          trackId,
          durationSeconds: result.durationSeconds,
          bins,
          source: "observed-playback",
          complete: result.complete === true && bins.every((bin) => bin !== null),
        };
        playbackWaveformReason = typeof result.reason === "string" ? result.reason.slice(0, 180) : "";
      } catch {
        // The player remains usable when the optional waveform command is unavailable.
      } finally { inFlight = false; }
    };
    // The poll reads the waveform it is about to update. Keep those reads
    // out of the effect's dependency set so each sample does not immediately
    // restart the effect and spin another poll in a microtask loop.
    untrack(() => { void poll(); });
    const timer = observerPaused ? null : window.setInterval(() => void poll(), 1200);
    return () => { active = false; if (timer !== null) window.clearInterval(timer); };
  });

  $effect(() => {
    const detection = playingTrackDetectionView;
    const owner = currentPlayingTrackDetectionOwner();
    const durationSeconds = playerDuration;
    const range = playingTrack?.playbackRange ?? null;
    const stream = currentStreamMediaResource();
    const streamIdentity = stream ?? currentObservedStreamIdentity();
    const assetId = waveformLocalAssetId;
    const resourceKey = detection?.resourceKey;
    const sourceVariantKey = JSON.stringify(streamIdentity?.audioVariant ?? currentStreamAudioVariant());
    const ownerKey = owner && resourceKey ? `${playingTrackDetectionOwnerKey(owner)}\u0000${resourceKey}\u0000${stream?.key ?? ""}\u0000${assetId ?? ""}\u0000${sourceVariantKey}\u0000${durationSeconds}\u0000${range?.startTime ?? ""}\u0000${range?.endTime ?? ""}` : "";
    if (!owner) {
      void flushObservedWaveformDbWrites();
      observedWaveformBinding = null;
      observedWaveformBindingOwner = "";
      observedWaveformBindingSequence++;
      observedWaveformSnapshotOwner = "";
      if (playbackWaveform?.source === "observed-playback") playbackWaveform = null;
      return;
    }
    if (!resourceKey || !Number.isFinite(durationSeconds) || durationSeconds <= 0) {
      observedWaveformBinding = null;
      observedWaveformBindingOwner = "";
      observedWaveformBindingSequence++;
      return;
    }
    if (observedWaveformBindingOwner === ownerKey) return;
    void flushObservedWaveformDbWrites();
    observedWaveformBindingOwner = ownerKey;
    const sequence = ++observedWaveformBindingSequence;
    observedWaveformBinding = null;
    if (playbackWaveform?.source === "observed-playback" && observedWaveformSnapshotOwner !== ownerKey) {
      playbackWaveform = null;
      observedWaveformSnapshotOwner = "";
    }
    const isRange = Boolean(range);
    const identity = streamIdentity
      ? { kind: "stream" as const, provider: streamIdentity.provider, sourceId: streamIdentity.sourceId, audioVariant: streamIdentity.audioVariant ?? null }
      : assetId && /^[a-f0-9]{64}$/i.test(resourceKey)
        ? { kind: "localResource" as const, resourceKeySha256: resourceKey }
        : { kind: "session" as const };
    void prepareObservedWaveformBinding({
      resourceKey, trackId: owner.trackId, generation: owner.generation, durationSeconds,
      binCount: 1200, scope: isRange ? "playbackRange" : "wholeTrack",
      range: isRange ? { startSeconds: range!.startTime, endSeconds: range!.endTime } : null,
      identity,
    }).then(async binding => {
      if (sequence !== observedWaveformBindingSequence || observedWaveformBindingOwner !== ownerKey || !trackDetectionOwnerIsCurrent(owner) ||
          playingTrackDetectionView?.resourceKey !== resourceKey) return;
      observedWaveformBinding = binding;
      if (!binding) return;
      if (binding.persistenceKey) {
        try {
          let persisted = await call<unknown | null>("read_analysis_cache_record", {
            namespace: "observed-waveform-v1", key: binding.persistenceKey,
          });
          let restoredPersisted = persisted
            ? observedWaveformCache.restorePersistedRecord(binding, persisted)
            : null;
          for (const legacyKey of binding.legacyPersistenceKeys ?? []) {
            if (restoredPersisted) break;
            persisted = await call<unknown | null>("read_analysis_cache_record", {
              namespace: "observed-waveform-v1", key: legacyKey,
            });
            if (persisted) restoredPersisted = observedWaveformCache.restorePersistedRecord(binding, persisted);
          }
        } catch { /* Keep the in-memory/localStorage cache available offline. */ }
        if (sequence !== observedWaveformBindingSequence || observedWaveformBindingOwner !== ownerKey ||
            !trackDetectionOwnerIsCurrent(owner) || playingTrackDetectionView?.resourceKey !== resourceKey) return;
      }
      const current = playbackWaveform;
      if (current?.source === "local-analysis" && current.complete || current?.source === "stream-analysis" && current.complete) return;
      const restored = observedWaveformCache.restore(binding);
      if (current?.source === "observed-playback" && (!observedWaveformSnapshotOwner || observedWaveformSnapshotOwner === ownerKey) && current.generation === owner.generation && current.trackId === owner.trackId &&
          current.durationSeconds === durationSeconds && current.bins.some(Boolean)) {
        observedWaveformSnapshotOwner = ownerKey;
        const merged = observedWaveformCache.record(binding, current, { flushNow: paused });
        if (merged && sequence === observedWaveformBindingSequence && trackDetectionOwnerIsCurrent(owner)) playbackWaveform = merged;
        queueObservedWaveformDbWrite(binding);
        return;
      }
      if (restored && sequence === observedWaveformBindingSequence && observedWaveformBindingOwner === ownerKey && trackDetectionOwnerIsCurrent(owner)) {
        observedWaveformSnapshotOwner = ownerKey;
        playbackWaveform = restored;
        playbackWaveformReason = "Partial waveform restored for this exact audio source.";
      }
      queueObservedWaveformDbWrite(binding);
    }).catch(() => {});
  });
  $effect(() => {
    const binding = observedWaveformBinding;
    const snapshot = playbackWaveform;
    if (!binding || !snapshot || snapshot.source !== "observed-playback" || snapshot.complete ||
        snapshot.trackId !== binding.trackId || snapshot.generation !== binding.generation ||
        snapshot.durationSeconds !== binding.durationSeconds || snapshot.bins.length !== binding.binCount ||
        observedWaveformBindingOwner === "" || observedWaveformSnapshotOwner !== observedWaveformBindingOwner) return;
    const recorded = observedWaveformCache.record(binding, snapshot, { flushNow: paused });
    queueObservedWaveformDbWrite(binding);
    if (recorded && recorded.bins.some((bin, index) => {
      const current = snapshot.bins[index];
      return bin === null ? current !== null : !current || bin.min !== current.min || bin.max !== current.max;
    })) playbackWaveform = { ...recorded, reason: snapshot.reason };
    if (paused) {
      observedWaveformCache.flush();
      void flushObservedWaveformDbWrites();
    }
  });
  $effect(() => {
    if (paused) {
      observedWaveformCache.flush();
      void flushObservedWaveformDbWrites();
    }
  });
  onMount(() => {
    const flush = () => { observedWaveformCache.flush(); void flushObservedWaveformDbWrites(); };
    window.addEventListener("pagehide", flush);
    return () => {
      window.removeEventListener("pagehide", flush);
      observedWaveformDbPersistenceClosed = true;
      observedWaveformCache.flush();
      void flushObservedWaveformDbWrites();
    };
  });
  $effect(() => {
    const trackId = cachedStreamAnalysisTrackId;
    const generation = cachedStreamAnalysisGeneration;
    const resource = cachedStreamAnalysisResource;
    const ownerKey = `${trackId ?? ""}:${generation ?? ""}:${resource?.key ?? ""}`;
    if (cachedStreamAnalysisOwnerKey !== ownerKey) {
      cachedStreamAnalysisOwnerKey = ownerKey;
      cachedStreamAnalysis = null;
    }
    if (!trackId || generation === null || !resource || !cachedStreamAnalysisEligible || !cachedStreamAnalysisEventsReady ||
        cachedStreamAnalysisLookupOwnerKey === ownerKey) return;
    cachedStreamAnalysisLookupOwnerKey = ownerKey;
    const revision = untrack(() => cachedStreamAnalysisEventRevision);
    void readCachedStreamAnalysis(trackId, generation, resource, revision);
  });
  const chaptersByTrack = $derived(Object.fromEntries(queueTracks.map(track=>[track.id,track.playbackRange ? [] : (candidateForQueue(track)?.chapters ?? (track.id===playingTrack?.id ? playingCandidate?.chapters ?? [] : [])).filter(chapter=>!isPlaceholderChapterTitle(chapter.title))])));
  const chapterRangesByTrack = $derived(Object.fromEntries(queueTracks.map(track=>{
    const candidate=candidateForQueue(track);
    const sourceChapters=chaptersByTrack[track.id]??[];
    return [track.id,Object.fromEntries(candidate?sourceChapters.flatMap(chapter=>{const range=chapterPlaybackRange(track,candidate,chapter);return range?[[chapter.id,range]]:[];}):[])];
  })));
  const currentTagJob = $derived(autotagJobs.find(job=>job.assetId===autotagReviewId));
  const currentTagAsset = $derived(autotagReviewAsset?.id===autotagReviewId ? autotagReviewAsset : assets.find(asset=>asset.id===autotagReviewId));
  const downloadTagStatuses = $derived.by(()=>Object.fromEntries(jobs.flatMap(job=>{
    const asset = job.outputPath ? downloadPresenceByPath.get(job.outputPath) : undefined;
    if (asset?.presence !== "present" || !asset.hash) return [];
    const tagging=autotagJobs.find(item=>item.assetId===asset.id && item.inputHash===asset.hash);if(!tagging)return[];
    const status=tagging.status;
    const review=["review","approved","no_match","failed","retry","recognition_applied"].includes(status);
    const label=status==="recognition_applied"?"Recognized tags applied": ["applied","completed"].includes(status)?"Tagged":status==="review"||status==="approved"?"Needs review":status==="no_match"?"No catalog match":status==="failed"?"Tagging failed":status==="retry"?"Retrying tag lookup":status==="disabled"?"Automatic tagging off":"Tagging…";
    return [[job.id,{label,assetId:asset.id,review}]];
  })));
  let inspectedSearchChapters = $state<{ owner: string | number; videoId: string; chapters: Chapter[] } | null>(null);
  function rememberInspectedSearchChapters(hint: SearchPlaybackChapters) {
    const snapshot = nativeSnapshot;
    if (!snapshot || playingTrack?.provider !== "youtube" || playingTrack.providerId !== hint.videoId
      || playingTrack.playbackRange) return;
    inspectedSearchChapters = {
      owner: snapshot.entryId ?? snapshot.generation,
      videoId: hint.videoId,
      chapters: hint.chapters.map(chapter => ({ ...chapter, confidence: "source_metadata_unverified" })),
    };
  }
  const currentSourceChapters = $derived.by(() => {
    const nativeChapters = (playingCandidate?.chapters ?? []).filter(chapter => !isPlaceholderChapterTitle(chapter.title));
    if (nativeChapters.length || !inspectedSearchChapters || !nativeSnapshot) return nativeChapters;
    const hint = inspectedSearchChapters;
    return (nativeSnapshot.entryId ?? nativeSnapshot.generation) === hint.owner
      && playingTrack?.provider === "youtube" && playingTrack.providerId === hint.videoId && !playingTrack.playbackRange
      && playingCandidate?.provider === "youtube" && playingCandidate.id === `youtube:${hint.videoId}`
      ? hint.chapters : nativeChapters;
  });
  const nativeCanonicalChapter = $derived((nativeSnapshot?.chapter?.endSeconds !== undefined)
    ? chapterForRange(currentSourceChapters, {startTime:nativeSnapshot.chapter.startSeconds,endTime:nativeSnapshot.chapter.endSeconds})
    : null);
  const reportedChapter = $derived((nativeSnapshot?.chapter)
    ? nativeCanonicalChapter ?? {title:nativeSnapshot.chapter.title,startTime:nativeSnapshot.chapter.startSeconds,endTime:nativeSnapshot.chapter.endSeconds ?? Number.POSITIVE_INFINITY,id:"native",confidence:"native"}
    : currentSourceChapters.find((item) => position >= item.startTime && position < item.endTime));
  const activeChapter = $derived(reportedChapter && !isPlaceholderChapterTitle(reportedChapter.title) ? reportedChapter : null);
  const playerAudioSource = $derived.by(() => {
    const approximateNativeSource = (nativeSnapshot?.quality?.sourceKind === "approximateAlbumExcerpt");
    const excerpt = (nativeSnapshot?.quality?.approximateExcerpt);
    const approximateLocalAsset = false;
    if (approximateNativeSource || approximateLocalAsset) {
      const sourceId = excerpt?.source?.id;
      const candidateProvider = (nativeSnapshot?.candidate?.provider);
      const provider = excerpt?.source?.provider || candidateProvider || preview?.provider ||
        (typeof sourceId === "string" ? sourceId.split(":", 1)[0] : undefined);
      const names: Record<string, string> = { youtube: "YouTube", soundcloud: "SoundCloud", monochrome: "Monochrome" };
      const label = excerpt?.label || nativeSnapshot?.quality?.label || "Approximate album excerpt";
      return provider ? `${label} · ${names[provider] ?? provider}` : label;
    }
    if (!preview || !["audio", "local", "direct"].includes(preview.kind)) return "";
    if (preview.kind === "local") return "Local file";
    const providerId = preview.provider || (preview.isExcerpt ? playingTrack?.provider : playingCandidate?.provider);
    const names: Record<string, string> = { youtube: "YouTube", soundcloud: "SoundCloud", monochrome: "Monochrome", beatport: "Beatport", traxsource: "Traxsource", apple: "Apple Music", itunes: "Apple Music" };
    let source = providerId ? names[providerId] : undefined;
    if (!source) { try { source = new URL(preview.url).hostname; } catch { /* No source identity available. */ } }
    return source ? `${preview.isExcerpt ? "Preview from" : "Streaming from"} ${source}` : "Streaming audio";
  });
  const activeRecordingMatch = $derived(((nativeSnapshot?.candidate?.sourceMetadata?.matching as Preview["matching"] | undefined) ?? nativeSnapshot?.quality?.matching));
  const alternativePlayingArtist = $derived(activeRecordingMatch?.resolvedRecording.artist
    || (activeRecordingMatch?.assessment.dimensions?.artists === "agree" ? playingTrack?.artist : null)
    || "Alternative performer");
  const identifiedPlayingChapter = $derived(playingTrack && !playingTrack.playbackRange && playingCandidate && nativeCanonicalChapter ? identifiedChapterTrack(playingTrack,playingCandidate,nativeCanonicalChapter) : null);
  const segmentDisplayArtwork = $derived(activeDetectedArtwork ?? (identifiedPlayingChapter
    ? safeArtworkUrls([nativeCanonicalChapter?.suggestedTrack?.artworkUrl], 1)[0] ?? null
    : null));
  const playingTitle = $derived(identifiedPlayingChapter?.title ?? playingTrack?.title ?? preview?.title ?? "Nothing playing");
  const playbackActionTrack = $derived.by(()=>{const track=currentRadioSong ?? identifiedPlayingChapter ?? playingTrack;return track?{...track,favorite:isFavorite(track)}:null;});
  const expandedPlayingTrack = $derived.by(() => {
    const track = playbackActionTrack;
    const match = activeRecordingMatch;
    if (!track || match?.assessment.relationship !== "alternative") return track;
    const source = (nativeSnapshot?.candidate);
    const sameSongAndArtists = match.assessment.dimensions?.title === "agree" && match.assessment.dimensions.artists === "agree";
    return {...track, title: match.resolvedRecording.title, artist: alternativePlayingArtist,
      provider: source?.provider ?? "unknown", providerId: source?.id ?? "", sourceUrl: source?.url ?? "",
      version: match.resolvedRecording.version, album: null, albumArtist: null, label: null, remixers: null,
      isrc:null,catalogNumber:null,releaseDate:null,recordingDate:null,genre:null,normalizedGenre:null,
      trackNumber:null,trackTotal:null,discNumber:null,discTotal:null,durationSeconds:source?.durationSeconds ?? null,
      artworkUrl: source?.artworkUrl || (sameSongAndArtists ? track.artworkUrl : null), provenance: {}};
  });
  const showSetTitleChoice = $derived.by(() => Boolean(playingTrack && !playingTrack.playbackRange && !playingRadioStation
    && (activeChapter || currentSourceChapters.some(chapter => !isPlaceholderChapterTitle(chapter.title)) || activeDisplayDetection)));
  const playerDisplayText = $derived.by(() => {
    const alternative = activeRecordingMatch?.assessment.relationship === "alternative";
    const full = {
      title: alternative ? activeRecordingMatch.resolvedRecording.title
        : playingTrack?.title ?? preview?.title ?? "Nothing playing",
      artist: alternative ? alternativePlayingArtist : (playingTrack?.artist || (playingTrack ? fallbackArtistLabel(playingTrack) ?? "Artist unknown" : "Select a recording")),
    };
    return displayPlaybackText(playbackDisplay.title, full, showSetTitleChoice, activeDisplayDetection,
      identifiedPlayingChapter ?? (activeChapter ? { title: activeChapter.title } : null));
  });
  const playerArtistLine = $derived(shortArtistCredit(playerDisplayText.artist));
  function seekChapter(start: number) { void seekPlayer(playingTrack ? chapterRelativePosition(playingTrack,start) : start); }

  // Seek-bar bookmarks for the playing source. The backend derives the
  // bookmark key from the track's persisted source identity.
  let playingBookmarks = $state<TrackBookmark[]>([]);
  let seekBookmarkRequest = $state<SeekBookmarkRequest | null>(null);
  let bookmarkLoadKey = "";
  let bookmarkLoadToken = 0;
  const playingBookmarkMarkers = $derived<SeekBookmarkMarker[]>(playingBookmarks);
  function bookmarkTrackSignature(track: Track): string {
    const provenance = track.provenance && typeof track.provenance === "object" ? track.provenance as Record<string, unknown> : {};
    return JSON.stringify([track.id, track.provider, track.providerId, track.assetId ?? null, track.durationSeconds ?? null, provenance.audioCandidate ?? null, track.playbackRange?.chapterId ?? null]);
  }
  $effect(() => {
    const track = playingTrack;
    const key = track && !isStationPlaybackTrack(track) ? bookmarkTrackSignature(track) : "";
    if (key === bookmarkLoadKey) return;
    bookmarkLoadKey = key;
    const token = ++bookmarkLoadToken;
    playingBookmarks = [];
    seekBookmarkRequest = null;
    if (!track || !key) return;
    // The tool answers with a page ({ items, hasMore }); older hosts answered with the bare list.
    void call<TrackBookmark[] | { items: TrackBookmark[] }>("list_track_bookmarks", { track }).then(page => {
      const items = Array.isArray(page) ? page : page?.items;
      if (token === bookmarkLoadToken && Array.isArray(items)) playingBookmarks = items;
    }).catch(() => {});
  });
  // Time-anchored notes of the playing track, shown on the progress bar.
  let playingNoteAnchors = $state<NoteAnchor[]>([]);
  let noteAnchorRevision = $state(0);
  onMount(() => {
    const refresh = () => noteAnchorRevision++;
    window.addEventListener(NOTES_CHANGED_EVENT, refresh);
    return () => window.removeEventListener(NOTES_CHANGED_EVENT, refresh);
  });
  $effect(() => {
    void noteAnchorRevision;
    const track = playingTrack;
    if (!track || !desktop() || isStationPlaybackTrack(track)) { playingNoteAnchors = []; return; }
    let current = true;
    void noteStack({ trackId: track.id }).then(result => { if (current) playingNoteAnchors = noteAnchorsOf(result?.notes ?? []); }).catch(() => { if (current) playingNoteAnchors = []; });
    return () => { current = false; };
  });
  function announceBookmarksChanged() {
    window.dispatchEvent(new Event("track-bookmarks-changed"));
  }
  // The toast after adding a bookmark offers Undo and Add note.
  let lastAddedBookmark = $state<TrackBookmark | null>(null);
  let bookmarkNoteEditor = $state<TrackBookmark | null>(null);
  async function undoAddedBookmark() {
    const bookmark = lastAddedBookmark;
    lastAddedBookmark = null;
    setNotice("");
    if (bookmark) await deletePlayingBookmark(bookmark);
  }
  function addNoteToAddedBookmark() {
    bookmarkNoteEditor = lastAddedBookmark;
    setNotice("");
  }
  async function addPlayingBookmark(positionSeconds: number) {
    const track = playingTrack;
    if (!track) return;
    const token = bookmarkLoadToken;
    try {
      const bookmark = await call<TrackBookmark>("create_track_bookmark", { track, positionSeconds, name: null });
      if (token === bookmarkLoadToken) playingBookmarks = [...playingBookmarks, bookmark].sort((left, right) => left.positionSeconds - right.positionSeconds);
      if (error.startsWith("Could not add the bookmark")) error = "";
      lastAddedBookmark = bookmark;
      setNotice(`Bookmark at ${formatSeekTime(bookmark.positionSeconds)}.`, "transient", "bookmarkAdded");
      announceBookmarksChanged();
    } catch (failure) {
      error = `Could not add the bookmark. ${failure instanceof Error ? failure.message : String(failure)}`;
    }
  }
  async function savePlayingBookmark(bookmark: SeekBookmarkMarker, name: string, note: string) {
    const updated = await call<TrackBookmark>("update_track_bookmark", { id: bookmark.id, name, note });
    playingBookmarks = playingBookmarks.map(item => item.id === updated.id ? updated : item);
    announceBookmarksChanged();
  }
  async function deletePlayingBookmark(bookmark: SeekBookmarkMarker) {
    try {
      await call<boolean>("delete_track_bookmark", { id: bookmark.id });
      playingBookmarks = playingBookmarks.filter(item => item.id !== bookmark.id);
      announceBookmarksChanged();
    } catch (failure) {
      error = `Could not delete the bookmark. ${failure instanceof Error ? failure.message : String(failure)}`;
    }
  }
  // Display-only cover for a playing track without artwork. It is never written
  // to library metadata; the image is cached on disk like other artwork.
  let fetchedPlayingCover = $state<{ trackId: string; url: string | null } | null>(null);
  let fetchedCoverRequest = 0;
  $effect(() => {
    const track = playingTrack;
    const candidate = playingCandidate;
    if (!track || !desktop() || track.artworkUrl || isStationPlaybackTrack(track)) return;
    const trackId = track.id;
    if (untrack(() => fetchedPlayingCover?.trackId === trackId && fetchedPlayingCover.url)) return;
    const request = ++fetchedCoverRequest;
    const isCurrent = () => request === fetchedCoverRequest && playingTrack?.id === trackId && !playingTrack.artworkUrl;
    // Embedded artwork is preferred; give cacheCover a moment to find it.
    const timer = setTimeout(() => {
      void findPlayingCover(track, candidate, call, isCurrent).then(async url => {
        if (!isCurrent()) return;
        let display = url;
        if (url?.startsWith("https://")) {
          try {
            let cached = artworkCache.get(url);
            if (!cached) { const path = await call<string>("cache_artwork", { url }); cached = { path, url: playable(path) }; artworkCache.set(url, cached); }
            display = cached.url;
          } catch { /* Show the remote image directly. */ }
        }
        if (isCurrent()) fetchedPlayingCover = { trackId, url: display };
      }).catch(() => {});
    }, import.meta.env.MODE === "test" ? 0 : 400);
    return () => clearTimeout(timer);
  });
  // Used when the track has no artwork or its artwork URL failed to load (e.g. a
  // dead station favicon): resolved station art for radio, else the cover lookup.
  const playingFallbackCover = $derived.by(() => {
    if (!playingTrack || (playingTrack.artworkUrl && !failedArtwork[playingTrack.artworkUrl])) return null;
    if (playingRadioStation && radioLargeArtwork?.stationId === playingRadioStation.id && radioLargeArtwork.url) return radioLargeArtwork.url;
    return fetchedPlayingCover?.trackId === playingTrack.id ? fetchedPlayingCover.url : null;
  });
  // A library bookmark plays its track, then seeks once the new source can seek.
  let pendingBookmarkSeek = $state<{ trackId: string; position: number; expires: number } | null>(null);
  async function playTrackBookmark(bookmark: TrackBookmark) {
    const track = bookmark.track;
    if (playingTrack?.id === track.id && nativeSnapshot?.canSeek) {
      await seekPlayer(bookmark.positionSeconds);
      if (paused) void nativeCommand({ action: "resume" });
      return;
    }
    pendingBookmarkSeek = { trackId: track.id, position: bookmark.positionSeconds, expires: Date.now() + 120_000 };
    await playArtistTrack(track, [track], 0);
  }
  $effect(() => {
    const pending = pendingBookmarkSeek;
    if (!pending) return;
    if (Date.now() > pending.expires) { pendingBookmarkSeek = null; return; }
    if (playingTrack?.id !== pending.trackId || !nativeSnapshot?.canSeek || nativeSnapshot.status !== "playing") return;
    pendingBookmarkSeek = null;
    void seekPlayer(pending.position);
  });

  const contextKey = () =>
    `${activeWorkspaceTab}:${view}:${view === "collections" ? collectionId : ""}`;
  function saveViewContext() {
    contexts.set(activeContext, { tracks, selected, filter, sort, descending, scroll: table?.scrollTop ?? 0 });
  }
  async function navigate(next: View, recordRoute = true, cacheCurrent = true,
    { waitForSearchSources = true, localRoute }: { waitForSearchSources?: boolean; localRoute?: Route } = {},
  ) {
    downloadsRedownloadConfirmation = null;
    cancelAlbumLookup();
    if (recordRoute) leaveNowPlaying();
    if (recordRoute && (next !== view || !["library", "favorites", "history", "downloads", "settings"].includes(next))) rememberRoute();
    if (next !== "search") clearSearchPanelInstance();
    if (next !== "artist") clearNativeArtistInstance();
    if (next === "search" && !restoringRoute) {
      if (searchRelease) clearSearchPanelInstance();
      searchNavigationSnapshotKey = null;searchRelease=null;searchReleaseRequest++;
    }
    if(next!=="search")searchReleaseRequest++;
    setNotice("");
    if (cacheCurrent) saveViewContext();
    if (next === "collections" && !collectionId && collections.length) {
      collectionId = [...collections].sort((a, b) => b.trackCount - a.trackCount)[0].id;
    }
    view = next;
    activeContext = contextKey();
    selectionRequest++;
    candidates = [];
    clearTimeout(autoTimer);
    const cached = contexts.get(contextKey());
    checked = [];
    mergeConfirmed = false;
    tracks = cached?.tracks ?? [];
    selected = localRoute ? localRoute.selected : cached?.selected ?? null;
    memberships = [];
    membershipTrackId = "";
    membershipLoading = false;
    membershipError = "";
    if (selected) void loadMemberships(selected, selectionRequest);
    filter = appliedFilter = localRoute?.filter ?? cached?.filter ?? "";
    localFilter = localRoute?.localFilter ?? "all";
    sort = localRoute?.sort ?? cached?.sort ?? "rank";
    descending = localRoute?.descending ?? cached?.descending ?? false;
    if (localRoute) {
      durationMinimum = localRoute.durationMinimum ?? "";
      durationMaximum = localRoute.durationMaximum ?? "";
    }
    const request = ++navigationRequest;
    if (next === "search" && desktop()) {
      const sources = refreshSearchSources(() => request === navigationRequest && view === "search");
      if (waitForSearchSources) await sources;
    }
    if (next !== "history") historyRequest++;
    if (showsLocalTrackTable(next))
      await run(async () => {
        await loadLocalPage();
      });
    if (next === "history") await loadHistory();
    if (next === "downloads") await refreshJobs();
    if (next === "settings")
      void refreshToolDependencies();
    requestAnimationFrame(() => {
      if (request === navigationRequest && view === next && table) table.scrollTop = cached?.scroll ?? 0;
    });
  }
  async function refreshToolDependencies() {
    await run(async () => {
      dependencies = await call<Dependency[]>("check_dependencies");
    });
  }
  async function loadGenres(selectDefault = true) {
    const p = provider;
    if(!["beatport","traxsource"].includes(p)){genres=[];return;}
    await run(async () => {
      const result = await call<Genre[]>("list_genres", { providerId: p });
      if (p === provider) {
        genres = result;
        if (selectDefault) {
          genreUrl =
            result.find((g) => g.name.toLowerCase() === "deep house")?.chartUrl ??
            result[0]?.chartUrl ??
            "";
        }
      }
    });
  }
  async function loadChart(refresh = false) {
    if (!genreUrl) return;
    selectionRequest++;
    clearTimeout(autoTimer);
    const request = ++navigationRequest,
      p = provider,
      url = genreUrl;
    await run(async () => {
      const result = await call<Chart>("get_chart", {
        providerId: p,
        url,
        refresh,
      });
      if (request !== navigationRequest) return;
      chart = result;
      activeBrowserImport = null;
      checked = [];
      mergeConfirmed = false;
      tracks = result.tracks;
      selected = null;
      candidates = [];
      setNotice(result.warning ?? (result.stale ? "Showing cached chart." : ""));
      snapshots = await call<Chart[]>("list_snapshots", { providerId: p, url });
    });
  }
  async function loadSnapshot(id: string, expectedNavigation?: number) {
    await run(async () => {
      const loaded = await call<Chart>("load_snapshot", { id });
      if (expectedNavigation !== undefined &&
          (expectedNavigation !== navigationRequest || view !== "charts")) return;
      chart = loaded;
      activeBrowserImport = null;
      tracks = chart.tracks;
      selected = null;
      candidates = [];
      checked = [];
      mergeConfirmed = false;
      selectionRequest++;
      clearTimeout(autoTimer);
      scrollTop = 0;
      if (table) table.scrollTop = 0;
    });
  }
  async function loadMemberships(t: Track, request: number) {
    memberships = [];
    membershipTrackId = t.id;
    membershipLoading = true;
    membershipError = "";
    try {
      const result = await call<ChartMembership[]>("get_chart_memberships", {
        trackId: t.id,
      });
      if (request === selectionRequest && selected?.id === t.id)
        memberships = result;
    } catch (e) {
      if (request === selectionRequest && selected?.id === t.id)
        membershipError = String(e);
    } finally {
      if (request === selectionRequest && selected?.id === t.id)
        membershipLoading = false;
    }
  }
  function select(t: Track, source: "click" | "navigation" = "click", displayedIndex?: number) {
    if (radioBusy && radioBusy !== t.id) { radioRequest++; radioBusy = null; }
    selected = t;
    candidates = [];
    const request = ++selectionRequest;
    void loadMemberships(t, request);
    clearTimeout(autoTimer);
    const displayed = [...sorted];
    const index = displayedIndex ?? displayed.findIndex(item => item === t);
    const list = displayed.some(item => item.id === t.id) ? displayed : [t];
    const selectedIndex = index >= 0 ? index : Math.max(0, list.findIndex(item => item.id === t.id));
    if (source === "click") {
      void startPreview(t, false, false, list, selectedIndex);
    } else if (settings.autoPreview) {
      autoTimer = setTimeout(
        () => void startPreview(t, false, false, list, selectedIndex),
        settings.previewDelayMs,
      );
    }
  }

  function importedAudioCandidate(track: Track): Candidate | undefined {
    const provenance = track.provenance && typeof track.provenance === "object"
      ? track.provenance as Record<string, unknown> : {};
    const value = provenance.audioCandidate;
    if (!value || typeof value !== "object") return undefined;
    const candidate = value as Candidate;
    return ["youtube", "soundcloud", "monochrome"].includes(candidate.provider) &&
      typeof candidate.id === "string" && typeof candidate.url === "string" &&
      typeof candidate.title === "string" ? candidate : undefined;
  }
  type PortablePlaybackSource = { provider: "youtube" | "soundcloud" | "monochrome"; sourceId: string; matchingLevel: "exact" | "balanced" | "flexible"; sourceHash: string };
  function portablePlaybackSource(track: Track): PortablePlaybackSource | null {
    const provenance = track.provenance && typeof track.provenance === "object"
      ? track.provenance as Record<string, unknown> : {};
    const value = provenance.portablePlaybackSource;
    if (!value || typeof value !== "object") return null;
    const source = value as Record<string, unknown>;
    if (!(["youtube", "soundcloud", "monochrome"].includes(String(source.provider)) &&
        typeof source.sourceId === "string" && /^[A-Za-z0-9:_-]{1,512}$/.test(source.sourceId) &&
        ["exact", "balanced", "flexible"].includes(String(source.matchingLevel)) &&
        typeof source.sourceHash === "string" && /^[a-f0-9]{64}$/i.test(source.sourceHash))) return null;
    return {
      provider: source.provider as PortablePlaybackSource["provider"], sourceId: source.sourceId,
      matchingLevel: source.matchingLevel as PortablePlaybackSource["matchingLevel"], sourceHash: source.sourceHash,
    };
  }
  function linkedSearchCandidate(track: Track): Candidate | undefined {
    const provenance = track.provenance && typeof track.provenance === "object"
      ? track.provenance as Record<string, unknown> : {};
    const raw = provenance.audioCandidate && typeof provenance.audioCandidate === "object"
      ? provenance.audioCandidate as Candidate : undefined;
    if (raw?.provider === "slskd" && raw.source?.kind === "soulseek" && raw.source.username?.trim() && raw.source.filename?.trim()) return raw;
    const web = importedAudioCandidate(track);
    return web && isLinkedAudioSearchCandidate(track, web) ? web : undefined;
  }

  function trackSourceLabel(track: Track): string {
    const provenance = track.provenance && typeof track.provenance === "object"
      ? track.provenance as Record<string, unknown> : {};
    return provenance.sourceKind === "audioSearch" ? "Search result source" : "Catalog source";
  }
  function bpmAnnotation(track: Track): string {
    return analysisAnnotation(track, "bpm");
  }
  function downloadBpmAnnotation(): string {
    const enteredBpm = String(downloadMetadata.bpm ?? "").trim();
    if (!downloadTrack || !bpmAnnotation(downloadTrack) || !enteredBpm) return "";
    return Math.abs(Number(enteredBpm) - Number(downloadTrack.bpm)) <= 0.1
      ? bpmAnnotation(downloadTrack) : "";
  }
  function downloadKeyAnnotation(): string {
    if (!downloadTrack || !analysisAnnotation(downloadTrack, "key") || !downloadMetadata.key) return "";
    return downloadMetadata.key.trim().toLowerCase() === String(downloadTrack.key ?? "").trim().toLowerCase()
      ? analysisAnnotation(downloadTrack, "key") : "";
  }

  async function ensureLoudnessSettings(): Promise<LoudnessSettingsValue> {
    if (!loudnessSettingsLoaded) {
      try {
        const loaded = await call<LoudnessSettingsValue | null>("get_loudness_settings");
        if (loaded && ["off", "track", "album"].includes(loaded.mode) &&
            Number.isFinite(loaded.targetLufs) && Number.isFinite(loaded.ceilingDbtp) &&
            Number.isFinite(loaded.maximumBoostDb) && typeof loaded.albumTrackFallback === "boolean") {
          loudnessSettings = { ...loaded, analyzeWhenIdle: loaded.analyzeWhenIdle === true };
        } else {
          loudnessSettings = { mode: "off", targetLufs: -18, ceilingDbtp: -1, maximumBoostDb: 6, albumTrackFallback: true, analyzeWhenIdle: false };
        }
      } catch {
        loudnessSettings = { mode: "off", targetLufs: -18, ceilingDbtp: -1, maximumBoostDb: 6, albumTrackFallback: true, analyzeWhenIdle: false };
      }
      loudnessSettingsLoaded = true;
    }
    return loudnessSettings;
  }

  function currentStreamAudioVariant(): StreamAudioVariant | null {

      const quality = nativeSnapshot?.quality;
      return quality ? { formatId: quality.formatId, codec: quality.codec, mimeType: quality.mimeType,
        bitrateKbps: quality.bitrateKbps, expectedContentLength: quality.expectedContentLength,
        containsVideo: quality.formatHasVideo } : null;

  }
  type ActiveStreamMediaResource = StreamMediaResource & { key: string };
  function currentStreamMediaResource(): ActiveStreamMediaResource | null {
    const track = playingTrack;
    const candidate = (nativeSnapshot?.candidate);
    const durationSeconds = (nativeSnapshot?.duration || candidate?.durationSeconds || track?.durationSeconds || 0);
    if (!track || !candidate || playingRadioStation || track.localPath || track.playbackRange ||
        (nativeSnapshot?.quality?.sourceKind === "localAsset") ||
        false ||
        !["youtube", "soundcloud", "bandcamp", "monochrome"].includes(candidate.provider) ||
        !/^[A-Za-z0-9:_-]{1,512}$/.test(candidate.id) || !Number.isFinite(durationSeconds) || durationSeconds < 8 || durationSeconds > 900) return null;
    const resource = { trackId: track.id, provider: candidate.provider, sourceId: candidate.id, durationSeconds, audioVariant: currentStreamAudioVariant(),
      sessionGeneration: (nativeSnapshot?.generation) };
    return { ...resource, key: streamMediaResourceKey(resource) };
  }
  function currentObservedStreamIdentity(): { provider: string; sourceId: string; audioVariant: StreamAudioVariant | null } | null {
    const track = playingTrack;
    const candidate = (nativeSnapshot?.candidate);
    // A catalog track can retain a local path while an explicitly selected
    // remote source is playing. Bind observations to that active source.
    if (!track || !candidate || playingRadioStation ||
        (nativeSnapshot?.quality?.sourceKind === "localAsset") ||
        false ||
        !["youtube", "soundcloud", "bandcamp", "monochrome"].includes(candidate.provider) ||
        !/^[A-Za-z0-9:_-]{1,512}$/.test(candidate.id)) return null;
    return { provider: candidate.provider, sourceId: candidate.id, audioVariant: currentStreamAudioVariant() };
  }
  function currentObservedWaveformOwnerKey(): string {
    const owner = currentPlayingTrackDetectionOwner();
    const resourceKey = playingTrackDetectionView?.resourceKey;
    if (!owner || !resourceKey) return "";
    const range = playingTrack?.playbackRange ?? null;
    const stream = currentStreamMediaResource();
    const streamIdentity = stream ?? currentObservedStreamIdentity();
    return `${playingTrackDetectionOwnerKey(owner)}\u0000${resourceKey}\u0000${stream?.key ?? ""}\u0000${waveformLocalAssetId ?? ""}\u0000${JSON.stringify(streamIdentity?.audioVariant ?? currentStreamAudioVariant())}\u0000${playerDuration}\u0000${range?.startTime ?? ""}\u0000${range?.endTime ?? ""}`;
  }
  function streamMediaAnalysisPlaying(): boolean {
    return (nativeSnapshot?.status === "playing" && nativeSnapshot.paused === false);
  }
  function streamMediaAnalysisUnavailableReason(): string {
    if (playingRadioStation) return "Full-track analysis is unavailable for live radio.";
    if (!playingTrack || playingTrack.localPath || (nativeSnapshot?.quality?.sourceKind === "localAsset") ||
        false) return "";
    if (playingTrack.playbackRange || preview?.isExcerpt || preview?.approximateExcerpt) return "Full-track analysis is unavailable for an excerpt or playback range.";
    const candidate = (nativeSnapshot?.candidate);
    if (!candidate) return "A stable verified stream identity is unavailable for this playback.";
    if (!["youtube", "soundcloud", "bandcamp", "monochrome"].includes(candidate.provider)) return "This provider does not support full streamed-track analysis.";
    const duration = (nativeSnapshot?.duration ?? 0);
    if (!Number.isFinite(duration) || duration < 8 || duration > 900) return "Full analysis requires a verified stream duration between 8 seconds and 15 minutes.";
    return "This playback route cannot provide an eligible full stream resource.";
  }
  async function installStreamMediaWaveform(
    analysis: WholeTrackAnalysisDto,
    resource: StreamMediaResource,
    generation: number,
    stillCurrent: () => boolean = () => waveformEnabled && waveformGeneration === generation && currentStreamMediaResource()?.key === streamMediaResourceKey(resource),
  ): Promise<boolean> {
    if (!stillCurrent()) return false;
    const snapshot = await verifiedStreamWaveform(analysis, resource, generation);
    if (!snapshot || !stillCurrent()) return false;
    playbackWaveform = snapshot;
    playbackWaveformReason = "Full waveform ready for this recording.";
    return true;
  }
  async function cancelStreamMediaAnalysis(statusMessage = "Stream analysis cancelled."): Promise<void> {
    const job = streamMediaAnalysisJob;
    const wasStarting = Boolean(streamMediaAnalysisStartingKey);
    const wasRunning = Boolean(job && !["completed", "failed", "cancelled"].includes(job.state));
    streamMediaAnalysisRequest++;
    if (wasRunning && job) {
      await call("cancel_selected_stream_analysis", { jobId: job.jobId }).catch(() => {});
    }
    streamMediaAnalysisJob = null;
    streamMediaAnalysisStartingKey = "";
    manualStreamMediaAnalysisKey = "";
    if (wasStarting || wasRunning) streamMediaAnalysisStatus = statusMessage;
  }
  async function startStreamMediaAnalysis(resource: ActiveStreamMediaResource, automatic = false): Promise<void> {
    if (streamMediaAnalysisStartingKey === resource.key) return;
    if (streamMediaAnalysisJob && !["completed", "failed", "cancelled"].includes(streamMediaAnalysisJob.state)) {
      if (streamMediaAnalysisJob.resourceKey === resource.key) return;
      await cancelStreamMediaAnalysis();
    }
    manualStreamMediaAnalysisKey = automatic ? "" : resource.key;
    const request = ++streamMediaAnalysisRequest;
    streamMediaAnalysisStartingKey = resource.key;
    streamMediaAnalysisResult = null;
    streamMediaAnalysisResultKey = "";
    streamMediaAnalysisStatus = automatic ? "Starting background stream analysis…" : "Starting full stream analysis…";
    try {
      const trackContext = playingTrack;
      if (!trackContext || trackContext.id !== resource.trackId) {
        if (request === streamMediaAnalysisRequest) streamMediaAnalysisStartingKey = "";
        return;
      }

      const started = await call<SelectedStreamJobDto>("start_stream_media_analysis", {
        track: streamMediaTrackContext(trackContext, resource.provider, resource.sourceId),
        provider: resource.provider, sourceId: resource.sourceId, durationSeconds: resource.durationSeconds, audioVariant: resource.audioVariant ?? null, automatic,

      });
      if (request !== streamMediaAnalysisRequest) { await call("cancel_selected_stream_analysis", { jobId: started.jobId }).catch(() => {}); return; }
      streamMediaAnalysisStartingKey = "";
      streamMediaAnalysisJob = { jobId: started.jobId, resourceKey: resource.key, state: started.state };
      while (request === streamMediaAnalysisRequest) {
        const current = await call<SelectedStreamJobDto>("get_selected_stream_analysis", { jobId: started.jobId });
        if (request !== streamMediaAnalysisRequest) return;
        const result = current.results.find(row => row.trackId === resource.trackId);
        streamMediaAnalysisJob = { jobId: current.jobId, resourceKey: resource.key, state: fullStreamAnalysisOutcome(current.state, result) };
        streamMediaAnalysisStatus = current.state === "completed"
          ? result?.analysis && isCompleteStreamMediaWaveform(result.analysis)
            ? "Full streamed-track BPM, key, and waveform analysis is saved."
            : result?.error ?? "Full waveform analysis is unavailable for this stream."
          : current.state === "cancelled" || current.state === "failed"
            ? result?.error ?? `Stream analysis ${current.state}.`
            : `Analyzing verified stream · ${current.completed} of ${current.total}`;
        if (current.state === "completed" || current.state === "cancelled" || current.state === "failed") {
          if (current.state === "completed" && result?.status === "completed" && result.analysis) {
            streamMediaAnalysisResult = result.analysis;
            streamMediaAnalysisResultKey = resource.key;
            const currentResource = currentStreamMediaResource();
            if (currentResource?.key === resource.key && waveformEnabled && waveformGeneration !== null) {
              if (await installStreamMediaWaveform(result.analysis, resource, waveformGeneration)) streamWaveformCacheLookupOwner = `${resource.key}:${waveformGeneration}`;
              else streamMediaAnalysisStatus = "BPM/key analysis is cached, but a complete matching stream waveform is unavailable.";
            }
          }
          break;
        }
        await new Promise(resolve => window.setTimeout(resolve, 650));
      }
    } catch (failure) {
      if (request === streamMediaAnalysisRequest) {
        streamMediaAnalysisStartingKey = "";
        streamMediaAnalysisJob = streamMediaAnalysisJob ? { ...streamMediaAnalysisJob, state: "failed" } : null;
        streamMediaAnalysisStatus = `Stream analysis unavailable: ${failure instanceof Error ? failure.message : String(failure)}`;
      }
    }
  }
  $effect(() => {
    const enabled = desktop() && streamMediaAnalysisEnabled && streamMediaAnalysisPreferenceReady;
    const restorePolicyReady = streamMediaAnalysisRestorePolicyReady;
    const restorePaused = streamMediaAnalysisRestorePaused;
    const reviewRequired = streamMediaAnalysisRestoreReviewRequired;
    const resource = currentStreamMediaResource();
    const playing = streamMediaAnalysisPlaying();
    const job = streamMediaAnalysisJob;
    const manual = Boolean(resource && manualStreamMediaAnalysisKey === resource.key);
    if (streamMediaAnalysisStartingKey && (!enabled && !manual || streamMediaAnalysisStartingKey !== resource?.key)) {
      void cancelStreamMediaAnalysis(enabled ? "Analysis stopped because the playing source changed." : "Background analysis is off; verified waveform cache remains available.");
      return;
    }
    if (job && (!enabled && !manual || job.resourceKey !== resource?.key)) {
      void cancelStreamMediaAnalysis(enabled ? "Analysis stopped because the playing source changed." : "Background analysis is off; verified waveform cache remains available.");
      return;
    }
    if (manual) return;
    if (!resource && waveformLocalAssetId) {
      streamMediaAnalysisStatus = "";
      return;
    }
    if (enabled && playing && !resource) {
      streamMediaAnalysisStatus = streamMediaAnalysisUnavailableReason();
      return;
    }
    if (enabled && playing && !restorePolicyReady) {
      streamMediaAnalysisStatus = "Checking restore work policy before background stream analysis.";
      return;
    }
    if (enabled && playing && restorePaused) {
      streamMediaAnalysisStatus = reviewRequired
        ? "Background stream analysis is paused until restore review. You can start a one-time analysis manually."
        : "Background stream analysis is paused for this restored profile. You can start a one-time analysis manually.";
      return;
    }
    if (!claimAutomaticStreamMediaAnalysis(enabled, playing, resource?.key ?? null, attemptedStreamMediaAnalysis) || !resource) return;
    void startStreamMediaAnalysis(resource, true);
  });

  async function refreshNormalizationSettings(savedSettings?: LoudnessSettingsValue): Promise<void> {
    if (savedSettings) {
      loudnessSettings = savedSettings;
      loudnessSettingsLoaded = true;
    } else {
      loudnessSettingsLoaded = false;
      await ensureLoudnessSettings();
    }
    return;

  }

  function playbackStartupTimeoutSeconds(): number {
    return [20, 30, 45].includes(Number(settings.playbackStartupTimeoutSeconds)) ? Number(settings.playbackStartupTimeoutSeconds) : 20;
  }

  function sourceIsAuthoritative(track: Track): boolean {
    return hasExplicitSourceLock(track, {selectedCandidate:queueCandidates[track.id],audioSearchResult:audioSearchTrackIds.has(track.id),overridePlaylistTrackUrls:settings.overridePlaylistTrackUrls === true,localPathPins:false});
  }

  onMount(() => () => {
    cancelPendingArtistPlayback();
    previewRequests.next();
    if (nativeHistorySummaryTimer !== null) clearTimeout(nativeHistorySummaryTimer);
    nativeHistorySummaryTimer = null;
    pendingNativeHistorySummaryOwner = "";
    cancelRadioIdentification();
  });
  function safePreviewError(reason: unknown, fallback = "No playable audio stream was returned."): string {
    const message = reason instanceof Error ? reason.message : String(reason ?? "");
    // These resolver outcomes are fixed safe contracts. Keep them whole even
    // when they are composed into a longer skipped-track notice.
    const fixedResolverFailure = Object.values(FIXED_RESOLVER_FAILURES).find(value => value === message);
    if (fixedResolverFailure) return fixedResolverFailure;
    const missingDurationExplanation = "Saved recording duration is missing; no source provided enough verified identity evidence for automatic playback.";
    const nativeMissingDurationSuffix = `. ${missingDurationExplanation} Open the catalog source or choose another source`;
    const normalNoMatchSuffix = ". No available source matched the requested recording and version. Open the catalog source or choose another source";
    if (message.startsWith("No playable audio match was found for ") && message.endsWith(normalNoMatchSuffix)) {
      return "No playable audio match was found for the requested recording and version. Open the catalog source or choose another source.";
    }
    // Preserve the fixed missing-duration explanation before the normal length
    // cap can clip it. Do not surface interpolated metadata or raw error text.
    if (message.startsWith("No playable audio match was found for ") && message.endsWith(nativeMissingDurationSuffix)) {
      return `No playable audio match was found. ${missingDurationExplanation}`;
    }
    return safeNativeFailurePart(message, fallback);
  }

  function toggleWaveformSeek(): void {
    if (waveformEnabled) {
      waveformEnabled = false;
      waveformRouteUpgradeRequest++;
      waveformRouteUpgradeStatus = "";
      return;
    }
    waveformEnabled = true;
    waveformRouteUpgradeStatus = "";
    void Promise.resolve(null);
  }

  let pendingPlaybackTrack = $state<Track | null>(null), bufferingAudio = $state(false);
  let lastRequestedPlaybackTrack = $state<Track | null>(null);
  let playbackLoadSequence = 0;
  const settledNativePlayback = $derived(nativeSnapshot?.engine === "native"
    && (nativeSnapshot.status === "playing" || nativeSnapshot.status === "paused"));
  const pendingTrackResolution = $derived(Boolean(
    pendingPlaybackTrack && !(settledNativePlayback && nativeSnapshot?.track && sameTrackIdentity(pendingPlaybackTrack, nativeSnapshot.track))
    || nativeSnapshot?.pendingSelectionTrackId
      && !(settledNativePlayback && nativeSnapshot.pendingSelectionTrackId === nativeSnapshot.trackId),
  ));
  const resolvingPlayback = $derived(pendingTrackResolution || (nativeSnapshot?.engine === "native" && nativeSnapshot.status === "resolving"));
  const playbackLoading = $derived(resolvingPlayback || bufferingAudio || pendingArtistPlayback !== null);
  const playbackFailed = $derived(nativePlaybackStatus === "failed" && !playbackLoading);
  $effect(() => { radioMarking.on = settings.markUnplayableRadioSongs === true; });
  // A saved radio song is marked "Needs a source" only after a play attempt found nothing to play; it clears once it plays.
  $effect(() => {
    const track = playingTrack;
    if (!track || track.provider !== "radio_song" || !supports("record_radio_song_playback")) return;
    const marked = radioSongPlayFailed(track);
    if (playbackFailed && !marked) void call("record_radio_song_playback", { trackId: track.id, failed: true }).catch(() => {});
    else if (nativePlaybackStatus === "playing" && marked) void call("record_radio_song_playback", { trackId: track.id, failed: false }).catch(() => {});
  });
  const pendingSelectionTrack = $derived(nativeSnapshot?.pendingSelectionTrackId === lastRequestedPlaybackTrack?.id ? lastRequestedPlaybackTrack : null);
  const loadingPlaybackTrack = $derived(playbackLoading ? pendingPlaybackTrack ?? pendingSelectionTrack ?? playingTrack : null);
  const playbackLoadingLabel = $derived(bufferingAudio ? "Buffering audio" : resolvingPlayback ? "Finding audio" : "Preparing playback");
  const playerErrorMessage = $derived.by(() => {
    if (playbackLoading) return "";

      if (!nativeSnapshot || !nativeSnapshotFailure(nativeSnapshot)) return "";
      const diagnostic = nativeFailureMessage(nativeSnapshot?.diagnostics?.lastSourceFailure);
      if (diagnostic) return diagnostic;
      return safeNativeFailurePart(nativeSnapshot.playerMessage, "Playback failed.");

  });
  const playingFromStream = $derived(Boolean(playingTrack && (preview?.kind === "native" ? nativeSnapshot?.quality?.sourceKind !== "localAsset" : preview?.kind === "audio" || !playingTrack.localPath || playingTrack.localAvailability === "missing")));
  const currentPlaybackSourceFailure = $derived.by(() => {
    const failure = nativeSnapshot?.diagnostics?.lastSourceFailure;
    return failure && (!failure.trackId || failure.trackId === playingTrack?.id) ? failure : null;
  });
  const playbackTerminalMessage = $derived.by(() => {
    const failure = currentPlaybackSourceFailure;
    if (!failure && (!playingTrack || !exactYouTubeMusicTrack(playingTrack))) return "";
    return safeNativeFailurePart(failure?.terminalMessage ?? failure?.reason ?? nativeSnapshot?.playerMessage, "");
  });
  const missingDownloadPlaybackFailure = $derived.by(() => {
    if (!playingTrack) return false;
    const failure = currentPlaybackSourceFailure;
    if (typeof failure?.missingDownloadWithoutVerifiedSource === "boolean") return failure.missingDownloadWithoutVerifiedSource;
    if (playingTrack.localAvailability !== "missing") return false;
    if (nativeSnapshot?.diagnostics?.lastSourceFailure && !failure) return false;
    const reason = failure?.reason ?? playerErrorMessage;
    if (!reason) return false;
    const category = nativeSnapshot?.failure?.category ?? classifyPlaybackFailure(reason).category;
    return category === "no_match" || category === "recording_identity_mismatch";
  });
  let dismissedPlayerErrorKey = $state("");
  const playerErrorKey = $derived(playerErrorMessage ? JSON.stringify([nativeSnapshot?.generation,nativeSnapshot?.entryId,nativeSnapshot?.trackId,playerErrorMessage]) : "");
  const showPlaybackError = $derived(Boolean(playerErrorMessage) && dismissedPlayerErrorKey !== playerErrorKey);
  $effect(() => { if (!playerErrorMessage) dismissedPlayerErrorKey = ""; });
  const retryOtherYoutubeSource = $derived(Boolean(playingTrack && exactYouTubeMusicTrack(playingTrack)
    && (playingTrack.provenance as { userSelectedSource?: boolean } | null)?.userSelectedSource === true));
  function tryOtherYoutubeSource() {
    const snapshot = nativeSnapshot;
    if (!snapshot || snapshot.status !== "failed" || !snapshot.entryId ||
        !Number.isSafeInteger(snapshot.queueRevision) || snapshot.queueRevision! < 0) {
      error = "The playback queue identity is unavailable. Refresh the queue and try again.";
      return;
    }
    clearPlaybackSkipNotice();
    cancelNaturalQueueRadioContinuation();
    setAutomationPlaybackOwner(null);
    void nativeCommand({ action: "select", index: snapshot.currentIndex,
      expectedQueueRevision: snapshot.queueRevision, expectedEntryId: snapshot.entryId,
      retryOtherYoutubeSource: true, ...playbackOperationTrace() });
  }
  function dismissPlayerError() {
    dismissedPlayerErrorKey = playerErrorKey;
    document.querySelector<HTMLButtonElement>("#burrata-playback-controls .play-button")?.focus();
  }
  const playerStatusMessage = $derived.by(() => {
      if (pendingTrackResolution && !bufferingAudio) return "Finding audio…";
      switch (nativeSnapshot?.status) {
        case "failed": return "Playback unavailable";
        case "buffering": return "Buffering…";
        case "resolving": return "Finding audio…";
        case "paused": return "Paused";
        case "playing": return nativeSnapshot.playerMessage || "Playing";
        default: return nativeSnapshot?.playerMessage || (paused ? "Paused" : "Ready");
      }

  });
  async function startPreview(t: Track, fromQueue = false, automaticContinuation = false, displayedTracks?: Track[], displayedIndex?: number, failedSkips = 0, automationRequestId: string | null = null, resumeSavedPosition = false, failedQueueRun?: FailedQueueRun, loudnessAlbumResource: LoudnessResourceIdentity | null = null, advanceResumeFailure = false, trace = playbackOperationTrace()) {
    cancelPendingArtistPlayback();
    if (!automaticContinuation) clearPlaybackSkipNotice();
    const entryId = nativeSnapshot?.entryId;
    const resource = loudnessAlbumResource ?? ((fromQueue || resumeSavedPosition) && entryId
      ? nativeSnapshot?.queueLoudnessContexts?.[entryId] ?? null : null);
    const sequence = ++playbackLoadSequence;
    pendingPlaybackTrack = t;
    lastRequestedPlaybackTrack = t;
    try {
      await startPreviewInner(t, fromQueue, automaticContinuation, displayedTracks, displayedIndex, failedSkips,
        automationRequestId, trace, resumeSavedPosition, failedQueueRun, resource, advanceResumeFailure, sequence);
      return sequence === playbackLoadSequence;
    } finally { if (sequence === playbackLoadSequence) pendingPlaybackTrack = null; }
  }
  function sameNativePlaybackTrack(left: Track, right: Track) {
    const a = left.playbackRange, b = right.playbackRange;
    const sameRange = !a && !b || Boolean(a && b && a.parentTrackId === b.parentTrackId && a.chapterId === b.chapterId && a.sourceUrl === b.sourceUrl && a.startTime === b.startTime && a.endTime === b.endTime);
    return left.id === right.id && left.provider === right.provider && left.providerId === right.providerId &&
      left.sourceUrl === right.sourceUrl && left.isrc === right.isrc &&
      left.artist === right.artist && left.title === right.title && (left.version ?? null) === (right.version ?? null) &&
      (left.durationSeconds ?? null) === (right.durationSeconds ?? null) && (left.localPath ?? null) === (right.localPath ?? null) &&
      (left.assetId ?? null) === (right.assetId ?? null) && sameRange &&
      JSON.stringify(portablePlaybackSource(left)) === JSON.stringify(portablePlaybackSource(right)) &&
      JSON.stringify(left.provenance) === JSON.stringify(right.provenance);
  }
  function sameNativePlaybackQueue(left: readonly Track[], right: readonly Track[]) {
    return left.length === right.length && left.every((track, index) => sameNativePlaybackTrack(track, right[index]!));
  }
  function nativeQueueSelectIdentity(index: number, displayed: readonly Track[]) {
    const snapshot = nativeSnapshot;
    const entryIds = snapshot?.queueEntryIds;
    const localIndex=localQueueIndex(index,snapshot?.queueOffset??0);
    if (!snapshot || !Number.isSafeInteger(snapshot.queueRevision) || snapshot.queueRevision! < 0 || !Array.isArray(entryIds) ||
        entryIds.length !== displayed.length || localIndex < 0 || localIndex >= displayed.length ||
        !sameNativePlaybackQueue(snapshot.queue ?? [], displayed)) return null;
    const expectedEntryId = entryIds[localIndex];
    if (typeof expectedEntryId !== "string" || !expectedEntryId || entryIds.filter(id => id === expectedEntryId).length !== 1) return null;
    return {expectedQueueRevision:snapshot.queueRevision!, expectedEntryId};
  }
  /** A host-listed view the caller passes to the next startPreview. */
  let playViewOverride: PlayFromView | null = null;
  async function startPreviewInner(t: Track, fromQueue = false, automaticContinuation = false, displayedTracks?: Track[], displayedIndex?: number, failedSkips = 0, automationRequestId: string | null = null,trace?:PlaybackOperationTrace,resumeSavedPosition = false, failedQueueRun?: FailedQueueRun,loudnessAlbumResource: LoudnessResourceIdentity | null = null,advanceResumeFailure = false, intentSequence = playbackLoadSequence) {
    if (intentSequence !== playbackLoadSequence) return;
    playbackRunGeneration++;
    cancelRadioIdentification();

      clearTimeout(autoTimer); setAutomationPlaybackOwner(automationRequestId); systemPausedTrack=false;
      const list = displayedTracks ?? (fromQueue ? queueTracks : view === "history" ? historyItems.map(item => item.track) : sorted.some(item => item.id === t.id) ? [...sorted] : [t]);
      const index = displayedIndex ?? (fromQueue ? queueTracks.findIndex(item => item.id === t.id) : list.findIndex(item => item.id === t.id));
      // Native resolves the reviewed portable identity itself under its queue
      // ownership, so a failed lookup can advance the occurrence safely.
      const candidate = !portablePlaybackSource(t) && sourceIsAuthoritative(t) ? candidateForQueue(t) ?? importedAudioCandidate(t) ?? undefined : undefined;
      // A long library list is expanded by the host from its own store (same arguments as the list page),
      // on desktop, web and phone alike, so the request never carries the rows and the queue is never cut.
      const hostPlayable = index >= 0 && list.length > 1 && !capabilities().browserAudio && !fromQueue;
      const libraryViewPlay = hostPlayable && (displayedTracks === undefined || (displayedTracks.length === sorted.length && displayedTracks.every((item, at) => item === sorted[at])))
        && ["library","favorites","collections"].includes(view) && !classicalOnly;
      const historyViewPlay = hostPlayable && view === "history" && Boolean(historyItems[index])
        && (displayedTracks === undefined || (displayedTracks.length === historyItems.length && displayedTracks.every((item, at) => item === historyItems[at]?.track)));
      const override = playViewOverride; playViewOverride = null;
      const playView: PlayFromView | null = override ?? (libraryViewPlay ? {...localPageOptions(), view, startTrackId: t.id, startIndex: index}
        : historyViewPlay ? {view: "history", options: historySearchOptions(), startItemId: historyItems[index]!.sessionId} : null);
      const fromViewPlay = playView !== null;
      const canSelectFromNativeQueue = !override && index >= 0 && queueTotal === list.length &&
        sameNativePlaybackQueue(nativeSnapshot?.queue ?? [], list) &&
        (!candidate || !queueCandidates[t.id] && candidate.url === t.sourceUrl);
      // Explicit track selection starts at the beginning. The native Resume command
      // owns restoration of paused playback, including its saved playhead.
      if ((fromQueue || canSelectFromNativeQueue) && playView?.view !== "artistLibrary") {
        const globalIndex = globalQueueIndex(index, queueOffset);
        const occurrence = nativeQueueSelectIdentity(globalIndex, list);
        if (!occurrence) { error = "The playback queue identity is unavailable. Refresh the queue and try again."; return; }
        await nativeCommand({action:"select",index:globalIndex,...occurrence,loudnessAlbumResource,trackSelection: !automaticContinuation && !automationRequestId,...trace});
      } else await nativeCommand({action:"play",tracks:fromViewPlay ? [t] : list.length ? list : [t],index:fromViewPlay ? 0 : index >= 0 ? index : 0,...(fromViewPlay ? {fromView:playView!} : {}),candidate:playView?.view === "artistLibrary" ? undefined : candidate,position:0,loudnessAlbumResource,trackSelection: !automaticContinuation && !automationRequestId,contextName:automationRequestId ? sharedTrackContextName(list) : playbackContextNameFor(displayedTracks ?? list),...(automationRequestId || fromQueue ? {} : playlistQueueSource(list)),...trace});
      return;

  }

  function togglePlayback() {
     toggleCurrentPlayback(); return;

  }
  function cancelNaturalQueueRadioContinuation() {
    playbackRunGeneration++;
    queueRadio.cancel();
    preparedRadioKey = "";
  }
  function toggleCurrentPlayback() {

    const action = playbackToggleAction(paused, playbackLoading);
    if(action === "pause")reportQueuedPlaybackPhase("paused");

      if (action === "resume" && nativePlaybackStatus === "ended" && nativeNaturalQueueEnd) cancelNaturalQueueRadioContinuation();
      void nativeCommand({action});
      return;

  }

  function adjacent(delta: number) {
    const index = sorted.findIndex((t) => t.id === selected?.id);
    const t = sorted[Math.max(0, Math.min(sorted.length - 1, index + delta))];
    if (t) {
      select(t, "navigation");
      requestAnimationFrame(() => scrollToTrack(t.id));
    }
  }
  function scrollToTrack(id: string) {
    if (!table) return;
    if (!virtualized) {
      const row = table.querySelector<HTMLElement>(".shared-track-list li.selected");
      if (!row) return;
      const top = table.getBoundingClientRect().top + (playlistHeroVisible ? playlistSearchHeight : 0);
      if (row.getBoundingClientRect().top < top) {
        table.scrollTop += row.getBoundingClientRect().top - top;
      } else {
        row.scrollIntoView({ block: "nearest" });
      }
      return;
    }
    const index = sorted.findIndex((track) => track.id === id);
    if (index < 0) return;
    const stickyHeight = playlistHeroVisible ? playlistSearchHeight : 0;
    const top = index * rowHeight + (playlistHeroVisible ? playlistIntroHeight + playlistSearchHeight : 0);
    if (top < table.scrollTop + stickyHeight) table.scrollTop = top - stickyHeight;
    else if (top + rowHeight > table.scrollTop + table.clientHeight)
      table.scrollTop = top + rowHeight - table.clientHeight;
    scrollTop = table.scrollTop;
  }
  async function refreshCollections() { collections = await call<Collection[]>("list_collections"); }
  async function refreshPlaylistOrganization() {
    await Promise.allSettled([
      call<typeof sidebarLayout>("get_sidebar_layout").then(layout => {
        if (layout?.sections && layout?.assignments) sidebarLayout = layout;
      }),
      call<PlaylistOrganization>("get_playlist_hierarchy").then(hierarchy => {
        if (hierarchy?.folders && hierarchy?.playlists) playlistOrganization = hierarchy;
      }),
      call<PlaylistPreferences>("get_playlist_preferences").then(preferences => {
        if (preferences) playlistPreferences = preferences;
      }),
    ]);
  }
  async function refreshFavorites() {
    const request = ++favoriteReadRequest;
    const revision = favoriteWriteRevision;
    const isCurrent = () => request === favoriteReadRequest && revision === favoriteWriteRevision;
    const ids = await call<string[]>("list_favorite_track_ids");
    if (!isCurrent()) return;
    savedFavoriteIds = new Set(ids);
    const updated = await call<Collection[]>("list_collections");
    if (isCurrent()) collections = updated;
  }
  function playHistoryList(shuffle: boolean) {
    const list = displayedHistoryItems.map(item => item.track);
    if (shuffle) for (let i = list.length - 1; i > 0; i--) { const j = Math.floor(Math.random() * (i + 1)); [list[i], list[j]] = [list[j]!, list[i]!]; }
    if (list.length) void startPreview(list[0]!, false, false, list, 0);
  }
  function historySearchOptions() {
    return {availability:historyDownloadAvailability,query:historyQuery,provider:historyProvider||null,stationId:historyStationId||null,from:historyFrom?new Date(`${historyFrom}T00:00:00`).toISOString():null,to:historyTo?new Date(`${historyTo}T23:59:59.999`).toISOString():null,sort:historySortField==="sourceOrder"&&historySortDirection==="asc"?"oldest":"newest",sortField:historySortField,direction:historySortDirection,minDurationSeconds:parseDurationBound(historyMinDuration),maxDurationSeconds:parseDurationBound(historyMaxDuration)};
  }
  const historyOptionsPending = $derived(historyAppliedOptions !== JSON.stringify(historySearchOptions()));
  async function loadHistory(append=false) {
    const request=++historyRequest; historyBusy=true;
    if (!append) historyScroll=0;
    try {
      const searchOptions = historySearchOptions();
      const searchSignature = JSON.stringify(searchOptions);
      const shouldAppend = append && historyAppliedOptions === searchSignature;
      const page=await call<{items:typeof historyItems;total:number;hasMore:boolean}>("search_playback_history",{options:{...searchOptions,limit:200,offset:shouldAppend?historyItems.length:0}});
      if(request!==historyRequest)return;
      historyItems=shouldAppend?[...historyItems,...page.items]:page.items;historyAppliedOptions=searchSignature;historyTotal=page.total;historyHasMore=page.hasMore;
    } catch(failure) { if(request===historyRequest)error=String(failure); }
    finally {if(request===historyRequest)historyBusy=false;}
  }
  function historySource(track:Track, index:number) {
    const provenance=(track.provenance??{}) as Record<string,unknown>;
    return typeof provenance.radioStationName === "string" ? `Via ${provenance.radioStationName}` : displayedHistoryItems[index]?.provider;
  }
  async function appendPlaylistItems(args: { collectionId: string; tracks: Track[] }) {
    const target = args.collectionId;
    const unique = target === "favorites" || target === "history" || target === DOWNLOADS_PLAYLIST_ID || target === playlistPreferences.favoritesPlaylistId;
    await call(unique ? "add_to_collection" : "append_playlist_entries", args);
  }
  async function invokePlaylistShortcut(slot:number) {
    const track=playbackActionTrack;
    if(!track){setNotice("Play a track before using a playlist shortcut.");return;}
    playlistPreferences=await call<PlaylistPreferences>("get_playlist_preferences");
    const target=playlistPreferences.shortcuts[slot];
    if(!target){shortcutSlot=slot;await addArtistTrack(track);return;}
    try {
      await appendPlaylistItems({collectionId:target,tracks:[track]});
      setNotice(`Added ${track.title} to ${collections.find(item=>item.id===target)?.name??"playlist"}.`);
      refreshAfterPlaylistWrite(target);
    } catch (failure) { error = String(failure); }
  }
  function playlistShortcut(event:KeyboardEvent):number {
    if(event.repeat || (event.target as HTMLElement)?.closest("input,textarea,select,[contenteditable],dialog") || downloadTrack || playlistTrack || renameTarget)return -1;
    const parts=[event.ctrlKey?"Ctrl":"",event.altKey?"Alt":"",event.shiftKey?"Shift":"",event.metaKey?"Meta":"",/^Digit[0-9]$/.test(event.code)?event.code.slice(5):/^Key[A-Z]$/.test(event.code)?event.code.slice(3):event.key.length===1?event.key.toUpperCase():event.key].filter(Boolean).join("+");
    return (playlistPreferences.shortcutBindings??Array.from({length:9},(_,i)=>`Alt+${i+1}`)).indexOf(parts);
  }
  async function favorite(track: Track) {
    let saved = isFavorite(track);
    const alreadySaving = pendingFavorites.has(track.id);
    pendingFavorites = new Map(pendingFavorites).set(track.id, !saved);
    if (alreadySaving) return;
    error = "";
    let changed = false;
    // One write at a time per recording. A second click changes the pending
    // value immediately and the worker persists the latest choice.
    while (pendingFavorites.get(track.id) !== saved) {
      const value = pendingFavorites.get(track.id)!;
      try {
        await call("set_favorite", { track, value });
        favoriteWriteRevision++;
        const ids = new Set(savedFavoriteIds);
        if (value) ids.add(track.id);
        else ids.delete(track.id);
        savedFavoriteIds = ids;
        saved = value;
        changed = true;
      } catch (failure) {
        if (pendingFavorites.get(track.id) === value) error = String(failure);
        break;
      }
    }
    const remaining = new Map(pendingFavorites);
    remaining.delete(track.id);
    pendingFavorites = remaining;
    if (changed) {
      window.dispatchEvent(new Event("library-changed"));
      requestLocalPrefixRefresh(undefined, true);
    }
    void refreshFavorites().catch(() => { /* Keep the last confirmed write. */ });
  }
  /** Batch Like: one write per recording, and only for recordings that are not liked right now, so a duplicate never un-likes. */
  async function likeTracks(picked: Track[]) {
    for (const item of [...new Map(picked.map(row => [row.id, row])).values()]) if (!isFavorite(item)) await favorite(item);
  }
  async function disposition(t: Track, value: string) {
    await run(async () => {
      await call("set_disposition", { track: t, value });
      t.disposition = value;
      tracks = [...tracks];
    });
  }
  async function handleAutomationIdentify(request:{captureId:string;trackId:string;sessionId:string;generation:number;seekSerial:number;chapterId?:string|null}) {
    const requestChapterId=request?.chapterId??null;

      await call("automation_identify_complete",{captureId:request?.captureId??"",result:{},error:"Playback changed before identification began"}).catch(()=>{});
      return;

  }
  function cancelAutomationIdentify(request:{captureId:string}) {
    if(request?.captureId && radioIdentifyCaptureId===request.captureId)cancelRadioIdentification(request.captureId);
  }
  function automationPlaybackSnapshot(forceFull = false) {
    const projection=automationQueueProjection;
    resetTrackFailureHistoryForQueue(projection.revision, projection.sourceKey);
    const base={ trackId: playingTrack?.id ?? null, entryId: nativeSnapshot?.entryId ?? null, queueOffset, queueTotal, queueLimit, queueHasMore:queueOffset+queueTracks.length<queueTotal, sessionId: playbackSession, chapterId: false, track: playingTrack ? { id: playingTrack.id, artist: playingTrack.artist, title: playingTitle, album: playingTrack.album, artworkUrl: playingTrack.artworkUrl, artworkFilePath: artworkFilePaths.get(playingTrack.id) ?? null, localPath: playingTrack.localPath, durationSeconds: playingTrack.durationSeconds, sourceUrl: playingTrack.sourceUrl } : null,
      transition:nativeSnapshot?.transition ?? null, paused, position:playerPosition, absolutePosition:position, sourceGeneration:nativeResolutionGeneration ?? preview?.sourceGeneration ?? null, duration:playerDuration, volume, seekSerial, canSeek: Boolean(preview?.canSeek), canVolume: Boolean(preview?.canVolume), shuffle: shuffleEnabled, repeat: repeatMode, previewKind: preview?.kind ?? null, playerMessage: previewStatus, radioNowPlaying:currentRadioSong?{id:currentRadioSong.id,title:currentRadioSong.title,artist:currentRadioSong.artist,stationName:playingRadioStation?.name}:null,radioHistory:radioQueueHistory.map(item=>({id:item.id,trackId:item.track.id,title:item.track.title,artist:item.track.artist,playedAt:item.playedAt,stationName:item.stationName})), status: playbackLoading ? "buffering" : preview ? (paused ? "paused" : "playing") : systemPausedTrack ? "paused" : "idle", currentIndex: queueIndex, pageCurrentIndex: queueIndex-queueOffset };
    return automationPlaybackPublisher.next(base,projection.revision,projection.queue,forceFull,projection.entryIds,{revision:String(failureHistoryRevision),failures:recentTrackFailures});
  }
  async function publishAutomationPlayback() {
    if (!desktop()) return;
    try {
      let envelope=automationPlaybackSnapshot();
      let ack=await call<PlaybackStateAck|undefined>("automation_playback_state",{playback:envelope.playback});
      const outcome=automationPlaybackPublisher.acknowledge(envelope,ack);
      if(outcome==="retry_full"){
        envelope=automationPlaybackSnapshot(true);
        ack=await call("automation_playback_state",{playback:envelope.playback});
        automationPlaybackPublisher.acknowledge(envelope,ack);
      }
    } catch {}
  }
  async function handleAutomationPlayback(request: { requestId: string; action: string; trackIds?: string[]; mode?: string | null; position?: number | null; volume?: number | null }) {

    let failure: string | null = null;
    const resumeOwner=queuedOwnerForResume(request.requestId);
    if (["play", "next", "previous", "openUri"].includes(request.action) || request.action==="resume" && resumeOwner===request.requestId)setAutomationPlaybackOwner(request.requestId);
    try {
      if (request.action === "play" || request.action === "queue") {
        const trackIds = request.trackIds ?? [];
        if (!trackIds.length || trackIds.some((id) => typeof id !== "string" || !id.trim())) throw new Error("Unknown or empty track IDs");
        const loaded = await call<Track[]>("get_tracks", { ids: trackIds });
        if (!Array.isArray(loaded) || loaded.length !== trackIds.length) throw new Error("Unknown or empty track IDs");
        const tracksById = new Map<string, Track[]>();
        for (const track of loaded) {
          if (!track || typeof track.id !== "string") throw new Error("Unknown or empty track IDs");
          const matches = tracksById.get(track.id) ?? [];
          matches.push(track);
          tracksById.set(track.id, matches);
        }
        const list = trackIds.map((id) => tracksById.get(id)?.shift());
        if (list.some((track) => !track) || [...tracksById.values()].some((matches) => matches.length)) throw new Error("Unknown or empty track IDs");
        const requestedTracks = list as Track[];
        if (request.action === "play") {
          if (activeAutomationPlayback !== request.requestId) throw new Error("Playback request was cancelled or superseded");

            await startPreview(requestedTracks[0]!, false, false, requestedTracks, 0, 0, request.requestId);
            if (audioRecovery) await audioRecovery;
            if (playingTrack?.id !== requestedTracks[0]!.id || !preview || paused) throw new Error(previewStatus || "No playable audio found");

        } else {
          if (request.mode === "replace") clearPlaybackSkipNotice();
          await nativeCommand({action:"queue",tracks:requestedTracks,mode:request.mode === "replace" ? "replace" : request.mode === "next" ? "next" : "append",...(request.mode === "replace" ? {contextName:sharedTrackContextName(requestedTracks)} : {origin:"userQueued" as const})});
        }
      } else if (request.action === "pause" || request.action === "resume") {
            const action = request.action === "pause" ? "pause" : "play";
        const atNaturalQueueEnd = (nativePlaybackStatus === "ended" && nativeNaturalQueueEnd);
        if (atNaturalQueueEnd) cancelNaturalQueueRadioContinuation();
        await nativeCommand({action:action === "pause" ? "pause" : "resume"});
        if (action === "pause") {
          if(queuedOwnerForResume())reportQueuedPlaybackPhase("paused");else setAutomationPlaybackOwner(null);
          // Pausing attached media must retain its relay registration. Advancing
          // the backend generation here retires the URL that paused seek/resume
          // still needs. Pending resolution or a stale attachment still cancels.
          const attachedSourceIsCurrent = false;
          nextPreviewRequest();
        }
        else reportQueuedPlaybackPhase("playing");
        paused = action === "pause";
      } else if (request.action === "seek") {
            const seconds = (Number(request.position));
        if (!Number.isFinite(seconds) || seconds < 0 || ((!nativeSnapshot?.canSeek))) throw new Error("This audio cannot seek");
        await sendSeek(seconds);
      } else if (request.action === "volume") {
        const value = Number(request.volume);
        if (!Number.isFinite(value) || value < 0 || value > 1) throw new Error("Volume must be from 0 to 1");
        volume = value;
        await nativeCommand({action:"volume",volume:value});
      } else if (request.action === "stop") {
        await closePreview(); position = 0;
      } else if (request.action === "shuffle") {
        const enabled = request.mode === "true";
        if (enabled !== shuffleEnabled) { shuffleEnabled = enabled; await nativeCommand({action:"shuffle",enabled}); }
      } else if (request.action === "repeat") {
        if (!["off", "all", "one"].includes(request.mode ?? "")) throw new Error("Invalid repeat mode");
        repeatMode = request.mode as "off" | "all" | "one"; await nativeCommand({action:"repeat",mode:repeatMode});
      } else if (request.action === "openUri") {
        const uri = new URL(request.mode ?? "");
        const library = await call<Track[]>("list_tracks", { view: "library", collectionId: null });
        let track = library.find(item => item.sourceUrl === uri.href || (uri.protocol === "file:" && item.localPath === decodeURIComponent(uri.pathname)));
        if (!track) {
          const youtube = ["youtube.com", "www.youtube.com", "m.youtube.com", "youtu.be"].includes(uri.hostname);
          const soundcloud = ["soundcloud.com", "www.soundcloud.com"].includes(uri.hostname);
          if (!["http:", "https:"].includes(uri.protocol) || (!youtube && !soundcloud) || uri.username || uri.password) throw new Error("OpenUri supports saved library items and YouTube/SoundCloud audio links");
          // Resolve the explicit page through the linked-source path, as native
          // OpenUri does. Text search can return no hits (or an unrelated hit)
          // for a valid page URL and must not choose the recording for this link.
          track = {
            id: `uri:${randomUuid()}`, provider: youtube ? "youtube" : "soundcloud",
            providerId: "", sourceUrl: uri.href, title: uri.href, artist: "",
            favorite: false, provenance: { sourceKind: "audioSearch", identity: "explicit source link; recording identity unverified" },
          };
        }
        if (activeAutomationPlayback !== request.requestId) throw new Error("Playback request was cancelled or superseded");
        await startPreview(track,false,false,[track],0,0,request.requestId);
      } else if (request.action === "next" || request.action === "previous") {
        clearPlaybackSkipNotice();

          const direction = request.action === "next" ? 1 : -1;
          await nativeCommand({action:direction > 0 ? "next" : "previous"});

      }
      else throw new Error("Unknown playback action");
    } catch (error) { failure = String(error); }
    const envelope=automationPlaybackSnapshot(true);
    await call<PlaybackStateAck|undefined>("automation_playback_complete", { requestId: request.requestId, playback: envelope.playback, error: failure }).then(ack=>automationPlaybackPublisher.acknowledge(envelope,ack)).catch(() => {});
  }
  async function saveAutomationPermissions() {
    await run(async () => { const result = await call<{permissions: {control: boolean; manage: boolean; uiControl?: boolean}}>("set_automation_permissions", { ...automationPermissions }); automationPermissions = { ...automationPermissions, ...result.permissions }; });
  }
  function openPlayerPanel(panel: "info" | "queue" | "downloads" | null, track?: Track) {
    // Downloads is a page of its own now, not a popup over the player.
    if (panel === "downloads") { showFullNowPlaying = false; infoTrack = null; showPlayingInfo = false; showQueue = false; showDownloads = false; void navigate("downloads"); return; }
    infoTrack = panel === "info" ? track ?? null : null;
    showPlayingInfo = panel === "info"; showQueue = panel === "queue"; showDownloads = false;
  }
  /** A live station track has no song identity of its own; scope its Plays to the song now airing. */
  const visibleSummarySongKey = $derived.by(() => {
    if (infoTrack || !playingTrack || !isStationPlaybackTrack(playingTrack)) return null;
    const song = capabilities().web
      ? (playingTrack.provenance as {radioMetadata?: RadioTrackMetadata} | null)?.radioMetadata
      : currentRadioSong;
    return song ? JSON.stringify([song.artist, song.title]) : null;
  });
  function trackLibrarySummaryArgs(trackId: string, songKey: string | null) {
    if (!songKey) return { trackId };
    const [songArtist, songTitle] = JSON.parse(songKey) as [string, string];
    return { trackId, songArtist, songTitle };
  }
  async function refreshTrackLibrarySummaryFor(trackId: string, ownerStillCurrent: () => boolean = () => true) {
    const visibleTrackId = () => showPlayingInfo ? (infoTrack ?? playingTrack)?.id ?? null : null;
    if (!desktop() || visibleTrackId() !== trackId || !ownerStillCurrent()) return;
    const request = ++trackLibrarySummaryRequest;
    trackLibrarySummaryTrackId = trackId;
    trackLibrarySummaryLoading = true;
    try {
      const summary = await call<TrackLibrarySummary>("get_track_library_summary", trackLibrarySummaryArgs(trackId, visibleSummarySongKey));
      if (request === trackLibrarySummaryRequest && visibleTrackId() === trackId && ownerStillCurrent() && summary.trackId === trackId) {
        trackLibrarySummary = summary;
      }
    } catch {
      if (request === trackLibrarySummaryRequest && visibleTrackId() === trackId && ownerStillCurrent()) trackLibrarySummary = null;
    } finally {
      if (request === trackLibrarySummaryRequest) trackLibrarySummaryLoading = false;
    }
  }
  const visibleSummaryTrackId = $derived(showPlayingInfo ? (infoTrack ?? playingTrack)?.id ?? null : null);
  let trackInfoFiles = $state<{ trackId: string; files: TrackInfoFile[] } | null>(null);
  let trackInfoFileRevision = $state(0);
  let trackInfoFileOwner: { trackId: string; pendingAutotag: Set<string> } | null = null;

  async function refreshTrackInfoAfterAutotag(job: AutotagJob) {
    const visibleTrack = showPlayingInfo ? (infoTrack ?? playingTrack) : null;
    const owner = trackInfoFileOwner;
    if (!visibleTrack || owner?.trackId !== visibleTrack.id || !job?.assetId ||
        (job.status !== "applied" && job.status !== "recognition_applied")) return;
    const loaded = trackInfoFiles?.trackId === owner.trackId ? trackInfoFiles.files : null;
    const files = loaded && (loaded.length || !visibleTrack.playbackRange) ? loaded : filesForTrack(visibleTrack);
    const known = files.some(file => file.id === job.assetId) || (!loaded && visibleTrack.assetId === job.assetId);
    if (!known) {
      if (!job.inputHash) return;
      const key = JSON.stringify([job.assetId, job.inputHash]);
      if (owner.pendingAutotag.has(key)) return;
      owner.pendingAutotag.add(key);
      try {
        const asset = await call<LocalAsset | null>("get_asset_by_id", { assetId: job.assetId });
        if (asset?.id !== job.assetId || asset.recordingId !== owner.trackId || asset.hash !== job.inputHash) return;
      } catch {
        return;
      } finally {
        owner.pendingAutotag.delete(key);
      }
    }
    invalidateTrackInfoFiles(owner);
  }

  async function refreshTrackInfoAfterPublication(outputPath: string) {
    const owner = trackInfoFileOwner;
    if (!owner || owner.trackId !== visibleSummaryTrackId || !scopedAssetCommandsSupported) return;
    try {
      const assets = await call<LocalAsset[]>("list_assets_for_paths", { paths: [outputPath] });
      if (assets.some(asset => asset.path === outputPath &&
          (asset.recordingId === owner.trackId || asset.track.id === owner.trackId))) {
        invalidateTrackInfoFiles(owner);
      }
    } catch {
      // Publication is a refresh cue only when the scoped Store lookup confirms ownership.
    }
  }

  function invalidateTrackInfoFiles(owner: NonNullable<typeof trackInfoFileOwner>) {
    if (trackInfoFileOwner !== owner || visibleSummaryTrackId !== owner.trackId) return;
    trackInfoFileOwner = null;
    trackInfoFileRevision++;
  }
  async function locateTrackInfoFile(track: Track, assetId: string) {
    await run(async () => {
      const paths = await call<string[]>("pick_import_audio_sources", { sourceKind: "files" });
      if (!paths.length) return;
      if (paths.length !== 1) throw new Error("Choose one copy of the original file.");
      await call("locate_missing_track_file", { trackId: track.id, assetId, path: paths[0] });
      await syncTrackFilesAfterChange(track);
    });
  }

  async function removeTrackInfoFileRecord(track: Track, assetId: string) {
    await run(async () => {
      await call("remove_missing_track_file_record", { trackId: track.id, assetId });
      await syncTrackFilesAfterChange(track);
    });
  }

  type LibraryRootCheck = {
    root: string;
    isConfiguredRoot: boolean;
    rootMissing: boolean;
    sampledCount: number;
    missingCount: number;
    missingRatio: number;
    triggered: boolean;
  };
  type LibraryFilesCheckReport = {
    configuredMusicRoot: string | null;
    configuredRootMissing: boolean;
    budgetExhausted: boolean;
    roots: LibraryRootCheck[];
    flaggedRoot: LibraryRootCheck | null;
  };
  type RelocateAssetsResult = {
    batchId: string;
    oldRoot: string;
    newRoot: string;
    updatedCount: number;
    skippedAmbiguousCount: number;
    skippedUnverifiableCount: number;
    notFoundCount: number;
    canUndo: boolean;
  };
  type UndoRelocateAssetsResult = {
    batchId: string;
    oldRoot: string;
    newRoot: string;
    restoredCount: number;
  };
  type RelocateUndoSummary = {
    batchId: string;
    oldRoot: string;
    newRoot: string;
    movedCount: number;
    createdAt: string;
  };
  let missingLibraryRoots = $state<LibraryRootCheck[]>([]);
  const missingLibraryRoot = $derived(missingLibraryRoots[0] ?? null);
  $effect(() => {
    // Record the banner that actually rendered, even if the app exits before
    // the user clicks Dismiss. Other eligible roots retain their own turn.
    const root = missingLibraryRoot;
    if (root) saveMissingRootDismissals(localStorage, recordMissingRootDismissal(
      root.root, root, loadMissingRootDismissals(localStorage)));
  });
  let relocatePreview = $state<RelocateAssetsPreview | null>(null);
  let relocateUndoSummary = $state<RelocateUndoSummary | null>(null);
  let relocateUndoBanner = $state<RelocateAssetsResult | null>(null);
  async function refreshAfterRelocate() {
    invalidateLegacyArtistAssets();
    detailAssetRevision++;
    window.dispatchEvent(new Event("library-changed"));
    if (desktop() && showsLocalTrackTable(view)) {
      await loadLocalPage();
    }
  }
  async function startRelocateMovedFolder(initialOldRoot?: string) {
    let oldRoot = initialOldRoot?.trim() ?? "";
    await run(async () => {
      if (!oldRoot) {
        const pickedOld = await call<string | null>("pick_directory", {
          title: "Choose previous library folder",
        });
        if (!pickedOld) return;
        oldRoot = pickedOld;
      }
      const pickedNew = await call<string | null>("pick_directory", {
        title: `Locate moved folder for ${oldRoot}`,
      });
      if (!pickedNew) return;
      setNotice(`Checking moved files in ${pickedNew}…`);
      try {
        relocatePreview = await call<RelocateAssetsPreview>("preview_relocate_assets", {
          oldRoot,
          newRoot: pickedNew,
        });
      } finally {
        setNotice("");
      }
    });
  }
  function dismissMissingLibraryRoot(dontRemind: boolean) {
    const flagged = missingLibraryRoot;
    if (flagged) {
      saveMissingRootDismissals(localStorage, recordMissingRootDismissal(
        flagged.root, flagged, loadMissingRootDismissals(localStorage), dontRemind));
    }
    missingLibraryRoots = missingLibraryRoots.slice(1);
  }
  async function locateMovedLibraryFolder() {
    const flagged = missingLibraryRoot;
    if (!flagged) return;
    await startRelocateMovedFolder(flagged.root);
  }
  async function applyRelocateMovedFolder() {
    const preview = relocatePreview;
    if (!preview || preview.relinkable.length === 0) return;
    await run(async () => {
      const result = await call<RelocateAssetsResult>("relocate_assets", {
        oldRoot: preview.oldRoot,
        newRoot: preview.newRoot,
      });
      relocatePreview = null;
      if (missingLibraryRoot && missingLibraryRoot.root === preview.oldRoot) {
        missingLibraryRoots = missingLibraryRoots.slice(1);
      }
      if (result.canUndo) {
        relocateUndoSummary = {
          batchId: result.batchId,
          oldRoot: result.oldRoot,
          newRoot: result.newRoot,
          movedCount: result.updatedCount,
          createdAt: new Date().toISOString(),
        };
        relocateUndoBanner = result;
      }
      await refreshAfterRelocate();
    });
  }
  async function undoRelocateMovedFolder() {
    await run(async () => {
      const result = await call<UndoRelocateAssetsResult>("undo_relocate_assets");
      relocateUndoSummary = null;
      relocateUndoBanner = null;
      await refreshAfterRelocate();
      setNotice(`Restored ${result.restoredCount} file path${result.restoredCount === 1 ? "" : "s"} to ${result.oldRoot}.`);
    });
  }
  async function showMissingLibraryFiles() {
    librarySource = "all";
    updateLibraryBrowser({
      ...initialLibraryBrowserState(),
      tab: "tracks",
    });
    if (view !== "library") {
      await navigate("library", false);
    }
    localFilter = "missing";
  }

  $effect(() => {
    const trackId = visibleSummaryTrackId;
    void trackInfoFileRevision;
    trackInfoFiles = null;
    if (!trackId || !desktop()) return;
    const owner = { trackId, pendingAutotag: new Set<string>() };
    trackInfoFileOwner = owner;
    void fetchTrackInfoFiles(trackId)
      .then(files => {
        if (trackInfoFileOwner === owner && visibleSummaryTrackId === trackId) trackInfoFiles = { trackId, files };
      })
      .catch(() => {});
    return () => { if (trackInfoFileOwner === owner) trackInfoFileOwner = null; };
  });

  $effect(() => {
    const request = ++trackLibrarySummaryRequest;
    const trackId = visibleSummaryTrackId;
    const songKey = visibleSummarySongKey;
    if (!desktop() || !trackId) {
      trackLibrarySummary = null;
      trackLibrarySummaryTrackId = null;
      trackLibrarySummaryLoading = false;
      return;
    }
    let cancelled = false;
    trackLibrarySummary = null;
    trackLibrarySummaryTrackId = trackId;
    trackLibrarySummaryLoading = true;
    void call<TrackLibrarySummary>("get_track_library_summary", trackLibrarySummaryArgs(trackId, songKey))
      .then(summary => {
        if (!cancelled && request === trackLibrarySummaryRequest && summary.trackId === trackId) trackLibrarySummary = summary;
      })
      .catch(() => {
        if (!cancelled && request === trackLibrarySummaryRequest) trackLibrarySummary = null;
      })
      .finally(() => {
        if (!cancelled && request === trackLibrarySummaryRequest) trackLibrarySummaryLoading = false;
      });
    return () => { cancelled = true; };
  });
  function keyboard(e: KeyboardEvent) {
    if (e.defaultPrevented) return;
    if (desktop() && (!backupHydrationReady || !playbackControlsOwned)) return;
    const target = e.target instanceof Element ? e.target : null;
    if (target?.closest("dialog[open]")) return;
    if (desktop() && (e.ctrlKey || e.metaKey) && !e.altKey && !e.shiftKey && e.key.toLowerCase() === "f") {
      e.preventDefault();
      if (!e.repeat && !restoringRoute) void openSearchFromShortcut();
      return;
    }
    if (e.key === "Escape" && immersedNowPlaying) { e.preventDefault(); void toggleImmersiveNowPlaying(); return; }
    if (e.key === "Escape" && showFullNowPlaying) { e.preventDefault(); if (showQueue || showPlayingInfo) openPlayerPanel(null); else showFullNowPlaying = false; return; }
    if (showFullNowPlaying && e.altKey && (e.key === "ArrowLeft" || e.key === "ArrowRight")) { e.preventDefault(); showFullNowPlaying = false; return; }
    if (desktop() && e.ctrlKey && !e.metaKey && !e.altKey && !e.shiftKey && e.key === "Tab" && !showFullNowPlaying && workspaceTabs.length > 1) {
      e.preventDefault();
      if (!e.repeat) void cycleWorkspaceTab();
      return;
    }
    if (desktop() && (e.ctrlKey || e.metaKey) && !e.altKey && !e.shiftKey && !showFullNowPlaying) {
      if (e.key.toLowerCase() === "t") { e.preventDefault(); void createWorkspaceTab(); return; }
      if (e.key.toLowerCase() === "w" && workspaceTabs.length > 1) { e.preventDefault(); void closeWorkspaceTab(activeWorkspaceTab); return; }
    }
    const slot=playlistShortcut(e); if(slot>=0){e.preventDefault();void invokePlaylistShortcut(slot).catch(failure=>error=String(failure));return;}
    if (e.key === "Escape" && view === "history" && target?.closest(".history-advanced-filters")) {
      e.preventDefault();
      const details = target.closest(".history-advanced-filters") as HTMLDetailsElement;
      details.open = false;
      details.querySelector("summary")?.focus();
      return;
    }
    if (e.key === "Escape" && deletedCollections) { deletedCollections = null; return; }
    if (e.key === "Escape" && (showDownloads || showQueue || showPlayingInfo)) { openPlayerPanel(null); return; }
    if (e.altKey && (e.key === "ArrowLeft" || e.key === "ArrowRight")) {
      e.preventDefault();
      if (e.key === "ArrowLeft" && handleHostBack()) return;
      if (e.key === "ArrowRight" && hasOpenLayer()) return;
      if (e.key === "ArrowLeft" && remotePlaylistOpen && !restoringRoute) void pageBack();
      else void stepRoute(e.key === "ArrowLeft" ? "back" : "forward");
      return;
    }
    if (downloadTrack || playlistTrack) return;
    if (
      target?.closest(
        "input,textarea,select,button,summary,[contenteditable]",
      ) ||
      e.ctrlKey ||
      e.metaKey ||
      e.altKey
    )
      return;
    if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      e.preventDefault();
      adjacent(e.key === "ArrowDown" ? 1 : -1);
    } else if (e.code === "Space") {
      e.preventDefault();
      togglePlayback();
    } else if (selected && e.key.toLowerCase() === "s")
      void disposition(selected, "shortlist");
    else if (selected && e.key.toLowerCase() === "r")
      void disposition(selected, "reject");
  }
  function dismissHistoryFiltersOutside(event: PointerEvent) {
    const target = event.target instanceof Element ? event.target : null;
    if (view !== "history" || target?.closest(".history-advanced-filters")) return;
    const details = document.querySelector<HTMLDetailsElement>(".history-advanced-filters[open]");
    if (details) details.open = false;
  }
  function activateDownloadDialog(node: HTMLDialogElement, closeChooser = () => {
    downloadRequest++;
    downloadTrack = null;
    downloadPlaylistContext = null;
    downloadCandidates = [];
    downloadCandidate = null;
  }) {
    return modalDialog(node, closeChooser);
  }

  let spotifyArtistRetryTrackId = $state("");
  let artistBandcampOrigin = $state<{ trackId: string; name: string; url: string; label: boolean } | null>(null);
  let artistLinkRequest = 0;
  async function openSharedArtistByName(name: string, track: Track | null = null, artistRef: ArtistRef | null = null) {
    leaveNowPlaying();
    rememberRoute();
    spotifyArtistId = ""; spotifyAlbumId = "";
    spotifyArtistSearchFallback = null;
    artistSection = "overview"; restoreArtistScroll(0);
    activeArtistTrack = track;
    activeArtistName = name;
    activeArtistRef = artistRef; linkedArtistRefs = []; artistProviderOnly = false;
    await navigate("artist", false);
  }
  async function openSavedAlbumArtist(name: string, savedTracks: readonly Track[]) {
    const ref = savedAlbumArtistRef(name, savedTracks, availableSources);
    if (ref) return discoverArtistRef(ref, "overview", [], name);
    await openSharedArtistByName(name);
  }
  async function addSpotifyChooserDetails(choices: readonly SpotifyTrackArtistRef[], request: number) {
    const detailed = await Promise.all(choices.map(async (choice, index) => {
      if (index >= 5) return choice;
      const page = await spotifyCatalogArtist(choice).catch(() => null);
      return page ? {
        ...choice, artworkUrl: page.artist.artworkUrl ?? choice.artworkUrl,
        followers: page.artist.followers ?? choice.followers,
        topRelease: page.releases.items[0]?.title ?? choice.topRelease,
      } : choice;
    }));
    if (request === artistLinkRequest && spotifyTrackArtistChoices.length === choices.length
      && spotifyTrackArtistChoices.every((choice, index) => choice.id === choices[index]?.id)) {
      spotifyTrackArtistChoices = detailed;
    }
  }
  async function discoverArtist(track: Track, { resolveFromRecording = false } = {}) {
    leaveNowPlaying();
    if (track.provider === "subsonic" || track.provider === "jellyfin") return openSubsonicTrackScope(track, "artist");
    const nativeArtist = youtubeMusicArtist(track);
    if (nativeArtist) return discoverArtistRef(nativeArtist);
    const featuredArtist = youtubeFeaturedArtist(track);
    if (featuredArtist) return openSharedArtistByName(featuredArtist);
    if (!track.artist.trim()) return;
    const request = ++artistLinkRequest;
    if (noticeState.owner === "artistLookup") setNotice("");
    const provenance=track.provenance as {source?:string;artistRef?:ArtistRef;catalog?:{provider?:string;providerId?:string;artists?:Array<{provider:string;id:string;name?:string}>;artistCount?:number}} | undefined;
    const artistRef = provenance?.artistRef;
    if (track.provider === "lastfm" && provenance?.source === "Last.fm top tracks"
      && artistRef?.id && track.providerId === `${artistRef.id}:${track.title.toLowerCase()}`
      && canBrowseArtistCredit(artistRef.provider)) {
      return discoverArtistRef(artistRef);
    }
    const owner = navigationRequest;
    const isCurrent = () => request === artistLinkRequest && owner === navigationRequest;
    const bandcampOrigin = bandcampReleaseArtist(track.sourceUrl);
    if (track.provider === "bandcamp" || bandcampOrigin) {
      const origin = bandcampOrigin;
      if (origin) {
        const profile = await getArtistProfile(origin).catch(() => null);
        if (!isCurrent()) return;
        const name = profile?.artist.name || new URL(origin.id).hostname;
        const label = profile?.artist.artistType === "Label";
        const creditedArtist = singleCatalogCreditedArtist(track, availableSources);
        if (creditedArtist) {
          artistBandcampOrigin = { trackId: track.id, name, url: origin.id, label };
          await openSharedArtistByName(track.artist, track, creditedArtist);
          return;
        }
        if (profile && !label && normalizeArtistLookup(name) === normalizeArtistLookup(track.artist)) {
          await discoverArtistRef(origin, "overview", [], track.artist);
          return;
        }
        artistBandcampOrigin = { trackId: track.id, name, url: origin.id, label };
        await openSharedArtistByName(track.artist, track);
        return;
      }
      const creditedArtist = singleCatalogCreditedArtist(track, availableSources);
      await openSharedArtistByName(track.artist, track, creditedArtist);
      return;
    }
    const singleCredited = singleCatalogCreditedArtist(track, availableSources);
    if (singleCredited) {
      return discoverArtistRef(singleCredited);
    }
    const uniqueSpotifyCredits = completeSpotifyTrackCredits(track);
    if (uniqueSpotifyCredits.length === 1) { await openSpotifyTrackArtist(uniqueSpotifyCredits[0]!); return; }
    if (uniqueSpotifyCredits.length > 1) { spotifyTrackArtistChoices = uniqueSpotifyCredits; return; }
    if (track.provider === "spotify") {
      const enabled = availableSources.find(source => source.id === "spotify")?.enabled !== false;
      let choices: SpotifyTrackArtistRef[] = [];
      const hasTrackId = isSpotifyTrackId(track.providerId);
      let failedTransiently = false;
      // One lookup attempt; a rejection is transient, an empty answer is a definitive miss.
      const resolveChoices = async (): Promise<SpotifyTrackArtistRef[]> => {
        if (enabled && hasTrackId) {
          return resolveSpotifyTrackCredits(track, item => call<Track>("browse_spotify_track", {
            trackId: item.providerId, listingId: item.id, artistName: item.artist,
          }));
        }
        if (!enabled) return [];
        const page = await call<{complete?:boolean; nextCursor?:string|null; results?:SearchRow[]}>("search_source", {
          query: track.artist.trim(), sourceIds: ["spotify"], kinds: ["artist"], cursor: null,
        });
        return page?.complete && !page.nextCursor ? exactSpotifyArtistCandidates(page.results, track.artist) : [];
      };
      try { choices = await resolveChoices(); } catch {
        // The page is not open yet, so no failure note can show while this retry is pending.
        await new Promise(resolve => setTimeout(resolve, 1200));
        if (!isCurrent()) return;
        try { choices = await resolveChoices(); } catch { failedTransiently = true; }
      }
      if (!isCurrent()) return;
      if (choices.length === 1) {
        await openSpotifyTrackArtist(choices[0]!);
        return;
      }
      if (choices.length > 1 && hasTrackId) {
        spotifyTrackArtistChoices = choices;
        return;
      }
      if (!choices.length) {
        // Spotify could not resolve the artist: a single strong exact-name MusicBrainz match opens directly.
        const page = await searchArtists(track.artist.trim(), 1).catch(() => null);
        const sole = page && !page.hasMore ? soleExactArtistMatch(page.results, track.artist) : null;
        if (!isCurrent()) return;
        if (sole) {
          spotifyArtistRetryTrackId = "";
          await discoverArtistRef(sole.artist, "overview", [], track.artist);
          return;
        }
      }
      // Quiet retry note only after the final attempt failed transiently; a definitive miss shows nothing.
      spotifyArtistRetryTrackId = showSpotifyLinkNote({ expected: true, pending: false, failedTransiently: !choices.length && failedTransiently, linkResolved: false }) ? track.id : "";
      await openSharedArtistByName(track.artist, track);
      if (request === artistLinkRequest && choices.length > 1) {
        spotifyTrackArtistChoices = choices;
        void addSpotifyChooserDetails(choices, request);
      }
      return;
    }
    if (resolveFromRecording) {
      const ownerNavigation = navigationRequest;
      setNotice("Finding artist…", "persistent", "artistLookup");
      const information = await trackArtistInformation.load(track).catch(() => null).finally(() => {
        if (request === artistLinkRequest && noticeState.owner === "artistLookup") setNotice("");
      });
      if (request !== artistLinkRequest || ownerNavigation !== navigationRequest || showFullNowPlaying || showPlayingInfo) return;
      const primary = information?.primaryArtist;
      if (primary && normalizeArtistLookup(primary.name) === normalizeArtistLookup(track.artist)) {
        await discoverArtistRef(primary.artist);
        return;
      }
    }
    await openSharedArtistByName(track.artist, track);
  }
  function canBrowseArtistCredit(provider: string | null | undefined): boolean {
    return canBrowseArtistCreditForSources(provider, availableSources);
  }
  function discoverRelatedArtist(artist: ArtistRef, name?: string) {
    if (canBrowseArtistCredit(artist.provider)) return discoverArtistRef(artist);
    if (name) return browseArtistProvider(name, "musicbrainz");
  }
  async function browseArtistProvider(name: string, target: string) {
    const artistName = name.trim();
    if (!artistName) return;
    const source = availableSources.find(item => item.id === target);
    if (availableSources.length && (!source || source.enabled === false)) {
      error = source?.detail || `${source?.name ?? target} artist search is unavailable. Check the connection in Settings.`;
      return;
    }
    rememberRoute();
    query = artistName;
    searchRelease = null;
    automationSearch = null;
    catalogSearchSource = target;
    catalogSearchKind = "artists";
    catalogSearchRequest++;
    await navigate("search", false);
  }
  async function searchArtistCatalogByName(name: string, title: string) {
    const source = availableSources.find(item => item.id === "musicbrainz");
    if (source?.enabled === false) {
      throw new Error(source.detail || "MusicBrainz recording search is unavailable.");
    }
    const phrase = (value: string) => value.replace(/["\\]/g, "\\$&");
    rememberRoute();
    searchNavigationSnapshotKey = null;
    searchRelease = null;
    automationSearch = null;
    query = `artist:"${phrase(name)}" AND recording:"${phrase(title)}"`;
    catalogSearchSource = "musicbrainz";
    catalogSearchKind = "tracks";
    catalogSearchRequest++;
    await navigate("search", false);
  }
  async function openSpotifyTrackArtist(artist: SpotifyTrackArtistRef) {
    if (!/^[A-Za-z0-9]{22}$/.test(artist.id)) return;
    spotifyTrackArtistChoices = [];
    await discoverArtistRef({ provider: "spotify", id: artist.id }, "overview", [], artist.name, false, artist.artworkUrl);
  }
  /**
   * Open a composer's MusicBrainz or Spotify artist page inside Burrata: the
   * credited ID when the library knows one, otherwise the best search result
   * whose name is the same composer (spellings merged), otherwise the
   * provider's artist search for the name.
   */
  async function openComposerArtist(name: string, target: ComposerArtistTarget, ids: { musicbrainz?: string | null; spotify?: string | null } = {}) {
    const composer = name.trim();
    if (!composer) return;
    const identity = composerIdentity(composer)?.key;
    const sameComposer = (candidate: string | null | undefined) => composerArtistNameMatches(composer, candidate, identity);
    const owner = navigationRequest;
    if (target === "musicbrainz") {
      if (ids.musicbrainz && canBrowseArtistCredit("musicbrainz")) return discoverArtistRef({ provider: "musicbrainz", id: ids.musicbrainz });
      if (canBrowseArtistCredit("musicbrainz")) {
        const page = await searchArtists(composer, 1, 10).catch(() => null);
        if (owner !== navigationRequest) return;
        const results = (page?.results ?? []).filter(row => row.artist.provider === "musicbrainz");
        const best = results.find(row => normalizeArtistLookup(row.name) === normalizeArtistLookup(composer))
          ?? results.find(row => sameComposer(row.name) || sameComposer(row.sortName));
        if (best) return discoverArtistRef(best.artist);
      }
      return browseArtistProvider(composer, "musicbrainz");
    }
    if (ids.spotify && /^[A-Za-z0-9]{22}$/.test(ids.spotify)) return openSpotifyTrackArtist({ provider: "spotify", id: ids.spotify, name: composer });
    if (availableSources.find(source => source.id === "spotify")?.enabled !== false) {
      const page = await call<{complete?:boolean; nextCursor?:string|null; results?:SearchRow[]}>("search_source", {
        query: composer, sourceIds: ["spotify"], kinds: ["artist"], cursor: null,
      }).catch(() => null);
      if (owner !== navigationRequest) return;
      const rows = (page?.results ?? []).filter(row => row.sourceId === "spotify" && row.kind === "artist" && /^spotify:(?:artist:)?[a-zA-Z0-9]{22}$/.test(row.id ?? ""));
      const best = rows.find(row => normalizeArtistLookup(row.title) === normalizeArtistLookup(composer)) ?? rows.find(row => sameComposer(row.title));
      if (best) return openRemoteSearchResult(best);
    }
    return browseArtistProvider(composer, "spotify");
  }
  setContext<(artist: ArtistRef) => void>(OPEN_CREDIT_ARTIST, artist => void discoverArtistRef(artist));
  async function discoverArtistRef(artist: ArtistRef, initialSection: typeof artistSection = "overview", linked: readonly ArtistRef[] = [], name = "", providerOnly = false, artworkUrl?: string | null, force = false) {
    leaveNowPlaying();
    // A proven-linked identity of the page already open is the same page: no new history entry.
    if (view === "artist" && !providerOnly && !artistProviderOnly && !spotifyArtistId && !spotifyAlbumId
      && !force && sameArtistPage(activeArtistRef, linkedArtistRefs, artist) && artistSection === initialSection) return;
    rememberRoute();
    spotifyNavigationSnapshotKey = null;
    spotifyArtistId = ""; // Spotify artists open on the shared artist page
    spotifyAlbumId = "";
    const previousSpotifyArtist = spotifyArtistSearchFallback;
    spotifyArtistSearchFallback = artist.provider === "spotify" ? {
      id: artist.id, title: name, url: `https://open.spotify.com/artist/${artist.id}`,
      artworkUrl: safeArtworkUrl(artworkUrl) ?? (previousSpotifyArtist?.id === artist.id ? previousSpotifyArtist.artworkUrl : null),
    } : null;
    activeArtistTrack = null;
    activeArtistName = name;
    artistProviderOnly = providerOnly;
    artistSection = initialSection; restoreArtistScroll(0);
    activeArtistRef = artist;
    linkedArtistRefs = linked;
    pendingArtistOverview = undefined;
    if (initialSection === "overview" && artist.provider === "musicbrainz" && !nativeArtistComponent && desktop()) {
      const profile = getArtistProfile(artist);
      void profile.catch(() => {}); // The lazy page handles this rejection when it mounts.
      pendingArtistOverview = { id: artist.id, navigation: navigationRequest + 1, profile };
    }
    await navigate("artist", false);
  }
  /** The open page is the requested catalog artist, or the canonical page it was proven linked to. */
  function automationArtistPageMatches(target: ArtistRef | undefined): boolean {
    return Boolean(target) && sameArtistPage(activeArtistRef, linkedArtistRefs, target!);
  }
  $effect(() => {
    const artist = activeArtistRef;
    // The URL-relation lookup needs only the identity; the name merely feeds the verified fallback.
    const name = untrack(() => activeArtistName.trim());
    if (!desktop() || view !== "artist" || artistProviderOnly || !artist || artist.provider === "bandcamp") return;
    let current = true;
    let retry: ReturnType<typeof setTimeout> | undefined;
    const lookup = (retryOnEmpty: boolean) => call<ArtistRef[]>("catalog_artist_crosswalk", { artist, name: name || untrack(() => activeArtistName.trim()) }).then(links => {
      if (!current) return;
      // A transient provider error also yields an empty answer; ask once more shortly (proven misses are cached).
      if ((!Array.isArray(links) || !links.length) && retryOnEmpty && artist.provider !== "musicbrainz") { retry = setTimeout(() => void lookup(false), 6000); return; }
      if (!Array.isArray(links) || !links.length) return;
      const merged = new Map(linkedArtistRefs.map(ref => [`${ref.provider}:${ref.id}`, ref]));
      for (const ref of links) merged.set(`${ref.provider}:${ref.id}`, ref);
      // Proven links (MusicBrainz relations / verified crosswalk) resolve to one canonical page.
      const canonical = canonicalArtist(artist, [...merged.values()]);
      if (canonical.artist.provider === "musicbrainz" && artist.provider !== "musicbrainz" && !artistProviderOnly && !spotifyArtistId && !spotifyAlbumId) {
        backRoutes = dropDuplicateArtistRoute(backRoutes, canonical.artist, artistSection);
        linkedArtistRefs = canonical.linked;
        activeArtistRef = canonical.artist;
        return;
      }
      linkedArtistRefs = [...merged.values()];
    }).catch(() => {});
    void lookup(true);
    return () => { current = false; if (retry) clearTimeout(retry); };
  });
  async function playReleaseAlbum(tracks: Track[], resource: LoudnessResourceIdentity | null) {
    if (!tracks.length) return;
    await playArtistTrack(tracks[0]!, tracks, 0, resource);
  }

  async function playArtistTrack(track: Track, displayed: Track[] = [track], index = 0, albumResource: LoudnessResourceIdentity | null = null) {
    cancelPendingArtistPlayback();
    clearTimeout(autoTimer);
    cancelNaturalQueueRadioContinuation();
    const trace = playbackOperationTrace();
    const rows = displayed ?? [track];
    const rowIndex = Number.isInteger(index) && index >= 0 && index < rows.length ? index : Math.max(0, rows.indexOf(track));
    let playableTrack = rows[rowIndex] ?? track;
    const matchRevision = artistPlaybackMatchRevision;
    if (playableTrack.provider !== "subsonic" && playableTrack.provider !== "jellyfin"
      && !exactYouTubeMusicTrack(playableTrack)
      && !(playableTrack.localAvailability === "available" && playableTrack.localPath)
      && preparedNoLocalArtistMatches.get(artistPlaybackMatchKey(playableTrack)) !== matchRevision) {
      const request = new AbortController();
      pendingArtistPlayback = request;
      const interrupted = new Promise<null>(resolve => {
        request.signal.addEventListener("abort", () => resolve(null), { once: true });
      });
      const timeout = setTimeout(() => request.abort(), ARTIST_LOCAL_MATCH_WAIT_MS);
      try {
        // Artist results can refer to a local file under a different catalog
        // listing. Give this optional match a short window before native playback.
        const matched = await Promise.race([matchArtistPlaybackSources([playableTrack]).catch(() => null), interrupted]);
        if (pendingArtistPlayback !== request) return;
        if (matchRevision === artistPlaybackMatchRevision) playableTrack = matched?.[0] ?? playableTrack;
      } finally {
        clearTimeout(timeout);
        if (pendingArtistPlayback === request) pendingArtistPlayback = null;
      }
    }
    const playableRows = playableTrack === rows[rowIndex] ? rows : rows.map((item, itemIndex) => itemIndex === rowIndex ? playableTrack : item);
    selected = playableTrack;
    await startPreview(playableTrack, false, false, playableRows, rowIndex, 0, null,
      false, undefined, albumResource, false, trace);
  }
  function queueArtistTracks(items: Track[], mode: "append" | "next", albumResource: LoudnessResourceIdentity | null = null) {
    if (!items.length) return;

     void nativeCommand({action:"queue",tracks:items,mode,loudnessAlbumResource:albumResource,origin:"userQueued"}); return;

  }
  function sortUpcoming(field:TrackSortField,direction:SortDirection) {

    void nativeCommand({action:"sort_upcoming",field,direction});
  }
  async function moveQueueItem(from:number,to:number,expectedQueueRevision?:number) {  try{return await nativeBridge.command({action:"reorder",from,to,...(expectedQueueRevision===undefined?{}:{expectedQueueRevision})});}catch(failure){error=String(failure);throw failure;} }
  async function removeQueueGlobalItems(indices:number[]) {
    const unique=[...new Set(indices)].filter(index=>Number.isInteger(index)&&index>=0&&index<queueTotal&&index!==queueIndex).sort((a,b)=>b-a);
    if(unique.length)await nativeCommand({action:"remove_many",indices:unique,expectedQueueRevision:nativeSnapshot?.queueRevision});
  }
  async function removeQueueItems(indices:number[]) {
    await removeQueueGlobalItems(indices.map(index=>globalQueueIndex(index,queueOffset)));
  }
  function clearQueueBelow(localIndex:number) { void removeQueueGlobalItems(Array.from({length:Math.max(0,queueTotal-queueOffset-localIndex-1)},(_,offset)=>queueOffset+localIndex+offset+1)); }
  function clearQueueExceptCurrent() { void removeQueueGlobalItems(Array.from({length:queueTotal},(_,index)=>index)); }
  function removeQueueItem(index:number) { void removeQueueItems([index]); }
  function toggleShuffle() { shuffleEnabled=!shuffleEnabled;void nativeCommand({action:"shuffle",enabled:shuffleEnabled}); }
  function cycleRepeat() { repeatMode=repeatMode==="off"?"all":repeatMode==="all"?"one":"off";void nativeCommand({action:"repeat",mode:repeatMode}); }
  function playQueueIndex(index:number) {
    clearPlaybackSkipNotice();
    const globalIndex=globalQueueIndex(index,queueOffset);
    const occurrence = nativeQueueSelectIdentity(globalIndex, queueTracks);
    if (!occurrence) { error = "The playback queue identity is unavailable. Refresh the queue and try again."; return; }
    void nativeCommand({action:"select",index:globalIndex,...occurrence,trackSelection:true});
  }
  function closePlaylistPicker() {
    playlistAlbumName = null;
    playlistPickerGeneration++;
    playlistTrack = null;
    playlistTracks = [];
    shortcutSlot = null;
  }
  async function openPlaylistPicker(items: Track[], albumName: string | null, closePlayerPanel = true) {
    if (!items.length) return;
    if (closePlayerPanel) openPlayerPanel(null);
    const generation = ++playlistPickerGeneration;
    playlistAlbumName = albumName;
    playlistDestinationQuery = albumName ?? "";
    playlistWriteError = "";
    if (albumName) playlistDestinationId = "";
    playlistTracks = [...items];
    playlistTrack = items[0];
    playlistDestinationsStatus = collections.length ? "ready" : "loading";
    if (playlistDestinationsStatus === "ready") return;
    try {
      const loaded = await call<Collection[]>("list_collections");
      if (generation !== playlistPickerGeneration) return;
      collections = loaded;
      playlistDestinationsStatus = "ready";
    } catch {
      if (generation === playlistPickerGeneration) playlistDestinationsStatus = "unavailable";
    }
  }
  function addArtistTrack(track: Track, closePlayerPanel = true) {
    return openPlaylistPicker([track], null, closePlayerPanel);
  }
  function addTracksToPlaylist(items: Track[]) {
    return openPlaylistPicker(items, null);
  }
  function addAlbumToPlaylist(items: Track[], title: string) {
    return openPlaylistPicker(items, title.trim() || items[0]?.album?.trim() || "New playlist");
  }
  async function addRemoteSearchPlaylist(row: { sourceId: string; kind: string; url?: string | null }, options: { signal: AbortSignal; onProgress: (message: string) => void }) {
    const provider = row.sourceId === "spotify" || row.sourceId === "youtube" ? row.sourceId : null;
    if (!provider || row.kind !== "playlist" || !row.url) throw new Error("This result is not a supported streaming playlist.");
    type ImportJob = { jobId?: string; state?: string; completed?: number; total?: number; results?: { complete?: boolean }[]; error?: string | null; errors?: { message?: string }[] };
    if (options.signal.aborted) return { cancelled: true };
    let job = await call<ImportJob>("import_remote_playlists", { provider, playlistIds: [row.url] });
    let cancelSent = false;
    const terminal = (state?: string) => ["completed", "partial", "cancelled", "failed"].includes((state ?? "").toLowerCase());
    while (job.jobId && !terminal(job.state)) {
      if (options.signal.aborted && !cancelSent) { await call("cancel_remote_playlist_import", { jobId: job.jobId }); cancelSent = true; }
      options.onProgress(`Adding playlist · ${Math.min(job.completed ?? 0, job.total ?? 1)} of ${job.total ?? 1}`);
      await new Promise<void>(resolve => setTimeout(resolve, 800));
      job = await call<ImportJob>("get_remote_playlist_import_job", { jobId: job.jobId });
    }
    if (job.state === "failed") throw new Error(job.error || job.errors?.[0]?.message || "Import failed.");
    const partial = job.state === "partial" || Boolean(job.errors?.length) || Boolean(job.results?.some(result => result.complete === false));
    if (partial && !job.results?.length && job.state !== "cancelled") throw new Error(job.error || job.errors?.[0]?.message || "No playlist was added. The provider returned an incomplete result.");
    await remotePlaylistsImported();
    if (job.state === "cancelled") return { cancelled: true };
    return { partial };
  }
  // Once the write succeeds, refresh failures must not invite a duplicate append.
  function refreshAfterPlaylistWrite(destinationId: string) {
    const refresh = destinationId === playlistPreferences.favoritesPlaylistId
      ? refreshFavorites() : refreshCollections();
    void refresh.catch(failure => setNotice(`Playlist saved; could not refresh its display: ${String(failure)}`));
    requestLocalPrefixRefresh(undefined, true);
  }
  async function finishPlaylistShortcut(destinationId: string, generation: number) {
    if (generation !== playlistPickerGeneration || shortcutSlot === null) return;
    const slot = shortcutSlot;
    shortcutSlot = null;
    try { playlistPreferences = await call<PlaylistPreferences>("set_playlist_shortcut", { slot, collectionId: destinationId }); }
    catch (failure) { setNotice(`Playlist saved; could not assign shortcut: ${String(failure)}`); }
  }
  async function addArtistTrackToPlaylist() {
    const track = playlistTrack;
    const destination = selectedPlaylistDestination;
    const name = newPlaylistDestinationName;
    if (!track || playlistWriteBusy || playlistDestinationsStatus !== "ready" || (!destination && !name)) return;
    const items = playlistTracks.length ? playlistTracks : [track];
    const generation = playlistPickerGeneration;
    playlistWriteBusy = true;
    playlistTrack = null;
    playlistWriteError = "";
    error = "";
    const pendingMessage = `Adding to ${destination?.name ?? name}…`;
    setNotice(pendingMessage, "persistent");
    try {
      const target = destination ?? await call<Collection>("create_collection", { name });
      if (!destination) collections = [...collections.filter(item => item.id !== target.id), target];
      if (generation === playlistPickerGeneration) {
        // If the append fails after creation, the same destination remains selected for retry.
        playlistDestinationId = target.id;
      }
      await appendPlaylistItems({ collectionId: target.id, tracks: items });
      if (generation === playlistPickerGeneration) playlistTracks = [];
      setNotice(`${items.length === 1 ? "Track" : `${items.length} tracks`} added to ${target.name}.`);
      void finishPlaylistShortcut(target.id, generation);
      refreshAfterPlaylistWrite(target.id);
    } catch (failure) {
      if (notice === pendingMessage) setNotice("");
      if (generation === playlistPickerGeneration) {
        playlistWriteError = String(failure);
        playlistTrack = track;
      } else {
        error = String(failure);
      }
    } finally {
      playlistWriteBusy = false;
    }
  }
  async function searchArtists(query: string, page: number, pageSize = 20) {
    return call<ArtistSearchPage>("search_artists", { query, page, pageSize });
  }
  type SpotifyCatalogArtistPage = {
    artist: { id: string; name: string; url: string; artworkUrl?: string | null; genres: string[]; followers?: number | null };
    albums: { id: string; title: string; url: string; artworkUrl?: string | null; albumType?: string | null;
      releaseDate?: string | null; totalTracks?: number | null; artists: string[] }[];
    nextCursor?: string | null;
  };
  async function spotifyCatalogArtist(artist: ArtistRef, cursor?: string | null) {
    const page = await call<SpotifyCatalogArtistPage>("browse_remote_artist", { artistId: artist.id, cursor });
    const sourceCoverage = [{ provider: "spotify", status: "available", detail: "Spotify", sourceUrl: page.artist.url }];
    const releases: ArtistReleasePage = {
      artist, nextCursor: page.nextCursor, sourceCoverage, warnings: [],
      items: page.albums.map(album => ({
        release: { provider: "spotify", id: album.id }, title: album.title, sourceUrl: album.url,
        artworkUrls: album.artworkUrl ? [album.artworkUrl] : [], releaseDate: album.releaseDate,
        year: Number(album.releaseDate?.slice(0, 4)) || null,
        primaryType: album.albumType, trackCount: album.totalTracks, tracks: [],
        credits: spotifyArtistReleaseCredits(artist, page.artist.name, album.artists, album.url),
      })),
    };
    return { artist: page.artist, releases, sourceCoverage };
  }
  const bandcampArtistReads = new ProviderReadCancellation((command, args) => call(command, args ?? {}));
  const artistReleaseReads = new ProviderReadCancellation(call);
  const artistNavigationReads = new ProviderReadCancellation(call);
  const runArtistSuggestions = createArtistSuggestionSearch();
  async function federatedArtistSuggestions(query: string, signal: AbortSignal, publish: (rows: readonly FederatedArtistSuggestion[]) => void) {
    const available = new Set(availableSources.filter(source => source.enabled && source.kinds?.includes("artist")).map(source => source.id));
    const source = (provider: ArtistProvider, scope: string): ArtistSuggestionSource => ({
      provider, scope,
      lookup: (query, signal) => artistNavigationReads.read("catalog_artist_suggestions", { provider, query }, signal),
    });
    const publicSources = identityProviders.filter(provider => provider !== "spotify"
      && (provider === "musicbrainz" || available.has(provider))).map(provider => source(provider, "public"));
    await Promise.all([
      runArtistSuggestions(query, publicSources, signal, (_, rows) => publish(rows)),
      (async () => {
        if (!available.has("spotify") || signal.aborted) return;
        const session = await call<{ running: boolean; spotifyAccountId?: string | null }>("get_managed_provider_session_status").catch(() => null);
        if (!session?.running || !session.spotifyAccountId || signal.aborted) return;
        await runArtistSuggestions(query, [source("spotify", session.spotifyAccountId)], signal, (_, rows) => publish(rows));
      })(),
    ]);
  }
  let playlistMenuOpen = $state(false);
  let playlistMenuAnchor = $state<{ left: number; top: number; right: number; bottom: number } | null>(null);
  let playlistHasNote = $state(false);
  let playlistNoteRevision = $state(0);
  $effect(() => {
    const refresh = () => playlistNoteRevision++;
    window.addEventListener(NOTES_CHANGED_EVENT, refresh);
    return () => window.removeEventListener(NOTES_CHANGED_EVENT, refresh);
  });
  $effect(() => {
    void playlistNoteRevision;
    const id = view === "collections" ? collectionId : "";
    if (!id) { playlistHasNote = false; return; }
    let current = true;
    void noteFor({ kind: "playlist", playlistId: id }).then(result => { if (current) playlistHasNote = Boolean(result?.note); }).catch(() => { if (current) playlistHasNote = false; });
    return () => { current = false; };
  });
  function getArtistPageProfile(artist: ArtistRef) {
    const pending = pendingArtistOverview;
    if (pending?.navigation === navigationRequest && artist.provider === "musicbrainz" && pending.id === artist.id) {
      pendingArtistOverview = undefined;
      return pending.profile;
    }
    return getArtistProfile(artist);
  }
  async function getArtistProfile(artist: ArtistRef): Promise<ArtistProfile> {
    if (artist.provider === "spotify") {
      const page = await spotifyCatalogArtist(artist);
      return {
        artist: { artist, name: page.artist.name, sourceUrl: page.artist.url },
        imageUrl: page.artist.artworkUrl ?? (spotifyArtistSearchFallback?.id === artist.id ? spotifyArtistSearchFallback.artworkUrl : null), genres: page.artist.genres, tags: [], sourceTags: [], aliases: [], links: [],
        topTracks: [], releases: page.releases, sourceCoverage: page.sourceCoverage, warnings: [],
        discogsAvailable: false, lastfmAvailable: false,
      };
    }
    if (artist.provider === "bandcamp") return bandcampArtistReads.read("get_artist_profile", { artist });
    return call<ArtistProfile>("get_artist_profile", { artist });
  }
  function prepareArtistProfileTopTracks(profile: ArtistProfile): Promise<Track[]> {
    if (["spotify", "youtube-music", "bandcamp"].includes(profile.artist.artist.provider)) {
      return Promise.resolve(profile.topTracks);
    }
    return matchArtistPlaybackSources(profile.topTracks, [profile.artist.name, ...profile.aliases].filter(Boolean));
  }
  async function loadArtistProfileArtwork(artist: ArtistRef) {
    // The linked catalog artist the person came from (Spotify first) backs up an artist with no image of its own.
    const others = linkedArtistRefs.filter(ref => ref.provider !== artist.provider);
    const origin = others.find(ref => ref.provider === "spotify") ?? others[0];
    return call<{imageUrl?:string|null}>("get_artist_artwork", { artist, ...(origin ? { origin } : {}), ...(activeArtistName ? { name: activeArtistName } : {}) });
  }
  async function getArtistReleases(artist: ArtistRef, cursor?: string | null) {
    if (artist.provider === "spotify") return (await spotifyCatalogArtist(artist, cursor)).releases;
    if (artist.provider === "bandcamp") return bandcampArtistReads.read<ArtistReleasePage>("get_artist_discography", { artist, cursor });
    return call<ArtistReleasePage>("get_artist_discography", { artist, cursor });
  }
  async function getReleaseEditions(release: ArtistReleaseRef, artist: ArtistRef, cursor?: string | null): Promise<ArtistReleasePage> {
    if (release.release.provider === "spotify") return { artist, items: [release], sourceCoverage: [], warnings: [] };
    return call<ArtistReleasePage>("get_release_editions", { release, artist, cursor });
  }
  async function getReleaseTracks(release: ArtistReleaseRef, artist?: ArtistRef, signal?: AbortSignal) {
    const read = <T,>(command: string, args: Record<string, unknown>) =>
      signal ? artistReleaseReads.read<T>(command, args, signal) : call<T>(command, args);
    const typedRelease = typedBandcampRelease(release);
    if (typedRelease.release.provider === "bandcamp" && /^(album|track):[1-9]\d*$/.test(typedRelease.release.id)) {
      const args = { release: typedRelease, artist };
      return signal ? read<Track[]>("get_release_tracks", args)
        : bandcampArtistReads.read<Track[]>("get_release_tracks", args);
    }
    if (release.release.provider === "spotify") {
      const tracks: Track[] = [];
      const cursors = new Set<string>();
      let cursor: string | null = null;
      do {
        const page: { tracks: Track[]; nextCursor?: string | null; total?: number | null; complete?: boolean } =
          await read("browse_remote_album_tracks", { albumId: release.release.id, cursor });
        tracks.push(...page.tracks);
        cursor = page.nextCursor ?? null;
        if (cursor) {
          if (!page.tracks.length || cursors.has(cursor) || cursors.size >= 100) throw new Error("Spotify returned an incomplete track list.");
          cursors.add(cursor);
        } else if (page.complete === false || (page.total != null && tracks.length < page.total)) {
          throw new Error("Spotify returned an incomplete track list.");
        }
      } while (cursor);
      return tracks;
    }
    const tracks = await read<Track[]>("get_release_tracks", { release, artist });
    signal?.throwIfAborted();
    return release.release.provider === "youtube-music" ? tracks : matchArtistPlaybackSources(tracks);
  }
  async function getArtistTracks(artist: ArtistRef, cursor?: string | null, query?: string): Promise<ArtistTrackPage> {
    if (artist.provider === "spotify") {
      const page = await call<{ tracks: Track[]; nextCursor?: string | null }>("browse_remote_artist_tracks", { artistId: artist.id, cursor });
      return { artist, items: page.tracks, nextCursor: page.nextCursor, source: "Spotify", warnings: [] };
    }
    const page = await call<ArtistTrackPage>("get_artist_tracks", query ? { artist, cursor, query } : { artist, cursor });
    return artist.provider === "youtube-music" ? page : { ...page, items: await matchArtistPlaybackSources(page.items) };
  }
  async function getArtistTopTracks(artist: ArtistRef, cursor?: string | null) {
    if (artist.provider === "spotify") return getArtistTracks(artist, cursor);
    return call<ArtistTrackPage>("get_artist_top_tracks", { artist, cursor });
  }
  async function getArtistCollaborations(artist: ArtistRef, cursor?: string | null) {
    return call<ArtistCollaborationPage>("get_artist_collaborations", { artist, cursor });
  }
  async function resolveRecordingMetadata(track: Track, release?: ArtistReleaseRef | null, recording?: ArtistRef | null) {
    return call<MetadataReviewData>("resolve_recording_metadata", { track, releaseRef: release, recordingRef: recording });
  }
  async function applyDownloadMetadata(track: Track, review: MetadataReviewData, acceptedFieldKeys: MetadataFieldKey[]) {
    const accepted = new Set(acceptedFieldKeys);
    const changes = Object.fromEntries(review.fields.filter((field) => accepted.has(field.key)).map((field) => [field.key, field.value]));
    if (!Object.keys(changes).length) return;
    const updated = await call<Track>("update_track", { track: { ...track, ...changes } });
    invalidateLegacyArtistAssets();
    tracks = tracks.map((item) => sameTrack(item, track) ? { ...item, ...updated } : item);
    if (selected && sameTrack(selected, track)) selected = { ...selected, ...updated };
    if (playingTrack && sameTrack(playingTrack, track)) playingTrack = { ...playingTrack, ...updated };
    downloadTrack = { ...track, ...updated };
    downloadMetadata = { ...downloadMetadata,
      artist: updated.artist, title: updated.title, version: updated.version ?? "",
      album: updated.album ?? "", label: updated.label ?? "", genre: updated.genre ?? "",
      bpm: updated.bpm == null ? "" : String(updated.bpm), key: updated.key ?? "",
      releaseDate: updated.releaseDate ?? "", isrc: updated.isrc ?? "", catalogNumber: updated.catalogNumber ?? "",
    };
    setNotice(assetIdForTrack(track) || track.localAvailability === "available"
      ? "Metadata saved; local tags are updating."
      : "Accepted metadata fields were saved.");
  }
  function sameTrack(a: Track, b: Track): boolean {
    return a.id === b.id || (a.provider === b.provider && a.providerId === b.providerId) || (Boolean(a.sourceUrl && b.sourceUrl) && a.sourceUrl === b.sourceUrl);
  }
  function assetIdForTrack(track: Track): string | undefined {
    const explicit = (track as Track & { assetId?: string | null }).assetId;
    return explicit ?? trackAsset(track)?.id;
  }

  function analysisAnnotation(track: Track, field: "bpm" | "key"): string {
    const provenance = track.provenance && typeof track.provenance === "object" ? track.provenance as Record<string, unknown> : {};
    if ((provenance.manualFields as Record<string,unknown> | undefined)?.[field] === true) return "";
    const analysis = provenance[field === "bpm" ? "bpmAnalysis" : "keyAnalysis"];
    if (!analysis || typeof analysis !== "object") return "";
    const record = analysis as Record<string, unknown>;
    const value = field === "bpm"
      ? record.bpm ?? record.estimatedBpm
      : record.key ?? record.estimatedKey ?? record.wholeTrackKey;
    const matches = field === "bpm" ? typeof value === "number" && track.bpm != null && Math.abs(value - track.bpm) <= 0.1
      : typeof value === "string" && track.key != null && value.trim().toLowerCase() === track.key.trim().toLowerCase();
    const status = String(record.status ?? "").replace(/[_-]+/g, " ");
    if (!matches || /failed|error|unavailable|no estimate|no confident estimate/i.test(status)) return "";
    return `Estimated from audio; not verified catalog metadata${record.method ? ` · ${record.method}` : ""}${record.confidence != null ? ` · ${field === "bpm" ? "rhythmic correlation" : "excerpt agreement"} ${record.confidence}` : ""}${field === "bpm" && typeof record.relatedTempoAlternativeBpm === "number" ? ` · alternative tempo ${record.relatedTempoAlternativeBpm} BPM` : ""}${record.uncertainty ? ` · ${record.uncertainty}` : ""}.`;
  }
  function analysisFieldIsManual(track: Track | undefined, field: "bpm" | "key"): boolean {
    const provenance = track?.provenance && typeof track.provenance === "object" ? track.provenance as Record<string, unknown> : {};
    return (provenance.manualFields as Record<string, unknown> | undefined)?.[field] === true;
  }
  function analysisFieldExists(track: Track | undefined, field: "bpm" | "key"): boolean {
    return field === "bpm" ? track?.bpm != null : track?.key != null;
  }
  function closeLibraryActionsPopover(): void {
    const details = document.querySelector<HTMLDetailsElement>(".header-library-tools[open]");
    if (!details) return;
    // The menu action becomes hidden when details closes. Give its visible
    // opener focus before the dialog captures the element to return to.
    details.querySelector<HTMLElement>(":scope > summary")?.focus({ preventScroll: true });
    details.removeAttribute("open");
  }
  async function analyzeLibraryAssets() {
    if (selectedAnalysisBusy) return;
    const selectedIds = checked.length ? [...new Set(checked)] : selected ? [selected.id] : playingTrack ? [playingTrack.id] : [];
    if (!selectedIds.length) { setNotice("Select one or more local tracks to analyze."); return; }
    if (selectedIds.length > 200) { setNotice("Analyze at most 200 selected tracks at a time."); return; }
    closeLibraryActionsPopover();
    const candidateTracks = [...new Map<string, Track>([...tracks, ...sorted, ...queueTracks, selected, playingTrack].filter((track): track is Track => Boolean(track)).map(track => [track.id, track] as const)).values()];
    const selectedTracks = selectedIds.map(id => candidateTracks.find(track => track.id === id) ?? scopedAssetsById.get(id)?.track).filter((track): track is Track => Boolean(track));
    const existingAssets = new Map<string, LocalAsset>();
    for (const track of selectedTracks) {
      const asset = trackAsset(track) ?? filesForTrack(track)[0];
      if (asset) existingAssets.set(track.id, asset);
    }
    const missingTracks = selectedTracks.filter(track => !existingAssets.has(track.id));
    if (missingTracks.length) {
      let groups: { trackId: string; files: LocalAsset[] }[];
      try { groups = await call<{ trackId: string; files: LocalAsset[] }[]>("list_track_files_for_recordings", { recordingIds: missingTracks.map(track => track.id) }); }
      catch (failure) { error = String(failure); return; }
      for (const group of groups) {
        const track = missingTracks.find(item => item.id === group.trackId);
        const asset = track?.assetId ? group.files.find(file => file.id === track.assetId) : null;
        if (track && (asset || group.files[0])) existingAssets.set(track.id, asset ?? group.files[0]!);
      }
    }
    const selectedAssets = [...new Map<string, LocalAsset>([...existingAssets.values()].map(asset => [asset.id, asset] as const)).values()];
    if (!selectedAssets.length) { setNotice("No selected tracks have a registered local audio file. Download a track or select a downloaded track to analyze it."); return; }
    if (selectedAssets.length > 200) { setNotice("Select at most 200 downloaded tracks at a time."); return; }
    const tracksByAsset = Object.fromEntries(selectedAssets.map(asset => [asset.id, asset.track]));
    selectedAnalysisTracks = tracksByAsset;
    selectedAnalysisApplied = [];
    selectedAnalysisJob = null;
    selectedAnalysisKind = "asset";
    selectedAnalysisOpen = true;
    selectedAnalysisBusy = true;
    analysisBusy = true;
    const request = ++selectedAnalysisRequest;
    try {
      const started = await call<SelectedAnalysisJob>("start_selected_asset_analysis", {
        assetIds: selectedAssets.map(asset => asset.id), fields: ["bpm", "key"],
      });
      selectedAnalysisJob = started;
      while (request === selectedAnalysisRequest) {
        const current = await call<SelectedAnalysisJob>("get_selected_asset_analysis", { jobId: started.jobId });
        if (request !== selectedAnalysisRequest) return;
        selectedAnalysisJob = current;
        if (["completed", "cancelled", "failed"].includes(current.state)) break;
        await new Promise(resolve => window.setTimeout(resolve, 650));
      }
      if (request === selectedAnalysisRequest && selectedAnalysisJob?.state === "completed") {
        const count = selectedAnalysisJob.results.filter(row => row.analysis).length;
        setNotice(`Analysis ready to review for ${count} of ${selectedAnalysisJob.total} selected track${selectedAnalysisJob.total === 1 ? "" : "s"}.`);
      }
    } catch (failure) { error = String(failure); }
    finally { if (request === selectedAnalysisRequest) { selectedAnalysisBusy = false; analysisBusy = false; } }
  }
  function isLoudnessPlaybackActive(): boolean {
    return Boolean((playingTrack || playingRadioStation || currentRadioSong) && !paused);
  }
  function currentLoudnessSelection(): Track[] {
    const occurrenceTracks = view === "collections" ? selectedLocalOccurrenceTracks : [];
    if (occurrenceTracks.length) return occurrenceTracks;
    const ids = checked.length ? [...new Set(checked)] : selected ? [selected.id] : playingTrack ? [playingTrack.id] : [];
    const candidates = [...new Map<string, Track>([...tracks, ...sorted, ...queueTracks, selected, playingTrack]
      .filter((track): track is Track => Boolean(track)).map(track => [track.id, track] as const)).values()];
    return ids.map(id => candidates.find(track => track.id === id) ?? scopedAssetsById.get(id)?.track).filter((track): track is Track => Boolean(track));
  }
  async function resolveLoudnessAssets(inputTracks: Track[]): Promise<LocalAsset[]> {
    const byTrack = new Map<string, LocalAsset>();
    for (const track of inputTracks) {
      const asset = trackAsset(track) ?? filesForTrack(track)[0];
      if (asset) byTrack.set(track.id, asset);
    }
    const missing = inputTracks.filter(track => !byTrack.has(track.id));
    if (missing.length) {
      const groups = await call<{ trackId: string; files: LocalAsset[] }[]>("list_track_files_for_recordings", { recordingIds: missing.map(track => track.id) });
      for (const group of groups) {
        const track = missing.find(item => item.id === group.trackId);
        const preferred = track?.assetId ? group.files.find(file => file.id === track.assetId) : null;
        if (track && (preferred || group.files[0])) byTrack.set(track.id, preferred ?? group.files[0]!);
      }
    }
    return [...new Map([...byTrack.values()].map(asset => [asset.id, asset] as const)).values()];
  }
  async function analyzeLoudnessTracks(inputTracks: Track[]) {
    if (loudnessAnalysisBusy) return;
    const uniqueTracks = [...new Map(inputTracks.map(track => [track.id, track] as const)).values()];
    if (!uniqueTracks.length) { setNotice("Select a downloaded track to analyze its loudness."); return; }
    let assets: LocalAsset[];
    try { assets = await resolveLoudnessAssets(uniqueTracks); }
    catch (failure) { error = String(failure); return; }
    if (!assets.length) { setNotice("No selected track has a registered local audio file. Loudness analysis does not change audio files or metadata."); return; }
    if (assets.length > 50) { setNotice("Analyze at most 50 selected tracks at a time."); return; }
    const assetIds = [...new Set(assets.map(asset => asset.id))];
    if (loudnessSettings.analyzeWhenIdle && isLoudnessPlaybackActive()) {
      loudnessRetryRequired = false;
      pendingLoudnessAssetIds = [...new Set([...pendingLoudnessAssetIds, ...assetIds])];
      loudnessAnalysisMessage = "Waiting for playback to pause. Selected files are untouched until analysis runs.";
      setNotice(loudnessAnalysisMessage);
      return;
    }
    loudnessRetryRequired = false;
    pendingLoudnessAssetIds = [];
    await launchLoudnessAnalysis(assetIds, loudnessSettings.analyzeWhenIdle);
  }
  async function launchLoudnessAnalysis(assetIds: string[], queued: boolean) {
    if (!assetIds.length || loudnessAnalysisBusy) return;
    const request = ++activeLoudnessJobRequest;
    activeLoudnessAssetIds = [...new Set(assetIds)];
    activeLoudnessJobIsQueued = queued;
    activeLoudnessJobId = "";
    loudnessAnalysisMessage = queued ? "Selected analysis will pause if playback resumes." : "";
    loudnessAnalysisBusy = true;
    try {
      const jobId = await call<string>("start_loudness_analysis", { assetIds: activeLoudnessAssetIds });
      if (request !== activeLoudnessJobRequest) { await call("cancel_loudness_analysis", { jobId }).catch(() => {}); return; }
      activeLoudnessJobId = jobId;
      const initial = await call<LoudnessAnalysisJobStatus>("get_loudness_analysis_status", { jobId });
      loudnessAnalysisJob = initial;
      if (queued && isLoudnessPlaybackActive()) {
        await pauseQueuedLoudnessAnalysis();
        return;
      }
      while (request === activeLoudnessJobRequest) {
        const current = await call<LoudnessAnalysisJobStatus>("get_loudness_analysis_status", { jobId });
        if (request !== activeLoudnessJobRequest) return;
        loudnessAnalysisJob = current;
        if (["completed", "cancelled", "failed"].includes(current.status)) {
          if (current.status === "completed") {
            pendingLoudnessAssetIds = [];
            loudnessAnalysisMessage = "Selected loudness measurements are ready. Audio files and recording metadata were not changed.";
          } else if (current.status === "failed") {
            pendingLoudnessAssetIds = activeLoudnessJobIsQueued ? activeLoudnessAssetIds : [];
            loudnessRetryRequired = activeLoudnessJobIsQueued;
            loudnessAnalysisMessage = current.error ?? "Loudness analysis failed.";
          }
          break;
        }
        await new Promise(resolve => window.setTimeout(resolve, 650));
      }
    } catch (failure) {
      if (request === activeLoudnessJobRequest) {
        pendingLoudnessAssetIds = queued ? activeLoudnessAssetIds : [];
        loudnessRetryRequired = queued;
        loudnessAnalysisMessage = String(failure);
        error = String(failure);
      }
    } finally {
      if (request === activeLoudnessJobRequest) {
        loudnessAnalysisBusy = false;
        activeLoudnessJobId = "";
        activeLoudnessAssetIds = [];
        activeLoudnessJobIsQueued = false;
      }
    }
  }
  async function pauseQueuedLoudnessAnalysis() {
    if (!activeLoudnessJobIsQueued || !activeLoudnessJobId) return;
    const ids = activeLoudnessAssetIds;
    const jobId = activeLoudnessJobId;
    const request = activeLoudnessJobRequest;
    try {
      await call("cancel_loudness_analysis", { jobId });
    } catch (failure) {
      if (request !== activeLoudnessJobRequest || activeLoudnessJobId !== jobId) return;
      const detail = failure instanceof Error ? failure.message : String(failure);
      loudnessAnalysisMessage = `Playback resumed, but analysis could not be canceled and is still running. Retry cancel or wait for it to finish. ${detail}`;
      return;
    }
    if (request !== activeLoudnessJobRequest || activeLoudnessJobId !== jobId) return;
    activeLoudnessJobRequest++;
    pendingLoudnessAssetIds = [...new Set([...ids, ...pendingLoudnessAssetIds])];
    loudnessRetryRequired = false;
    loudnessAnalysisJob = loudnessAnalysisJob ? { ...loudnessAnalysisJob, status: "cancelled" } : null;
    loudnessAnalysisMessage = "Playback resumed. Analysis was canceled and the selected tracks are queued to retry when playback is idle.";
    loudnessAnalysisBusy = false;
    activeLoudnessJobId = "";
    activeLoudnessAssetIds = [];
    activeLoudnessJobIsQueued = false;
  }
  async function cancelLoudnessAnalysis() {
    const jobId = activeLoudnessJobId;
    const request = activeLoudnessJobRequest;
    if (jobId) {
      try {
        await call("cancel_loudness_analysis", { jobId });
      } catch (failure) {
        if (request !== activeLoudnessJobRequest || activeLoudnessJobId !== jobId) return;
        const detail = failure instanceof Error ? failure.message : String(failure);
        loudnessAnalysisMessage = `Loudness analysis is still running because cancellation failed. Retry cancel or wait for it to finish. ${detail}`;
        return;
      }
      if (request !== activeLoudnessJobRequest || activeLoudnessJobId !== jobId) return;
    } else if (request !== activeLoudnessJobRequest) {
      return;
    }
    activeLoudnessJobRequest++;
    pendingLoudnessAssetIds = [];
    loudnessRetryRequired = false;
    loudnessAnalysisBusy = false;
    activeLoudnessJobId = "";
    activeLoudnessAssetIds = [];
    activeLoudnessJobIsQueued = false;
    loudnessAnalysisJob = jobId ? { jobId, status: "cancelled", total: loudnessAnalysisJob?.total ?? 0, completed: loudnessAnalysisJob?.completed ?? 0, error: null } : null;
    loudnessAnalysisMessage = "Selected loudness analysis canceled.";
  }
  function retryQueuedLoudnessAnalysis() {
    if (!pendingLoudnessAssetIds.length) return;
    if (isLoudnessPlaybackActive()) { loudnessAnalysisMessage = "Pause playback before retrying selected analysis."; return; }
    loudnessRetryRequired = false;
    void launchLoudnessAnalysis(pendingLoudnessAssetIds, loudnessSettings.analyzeWhenIdle);
  }
  let previousLoudnessPlaybackActive = false;
  $effect(() => {
    const active = isLoudnessPlaybackActive();
    if (active === previousLoudnessPlaybackActive) return;
    previousLoudnessPlaybackActive = active;
    if (active) void pauseQueuedLoudnessAnalysis();
  });
  $effect(() => {
    const pending = pendingLoudnessAssetIds;
    const enabled = loudnessSettings.analyzeWhenIdle;
    const idle = !isLoudnessPlaybackActive();
    if (!pending.length || !enabled || !idle || loudnessAnalysisBusy || loudnessLaunchScheduled || loudnessRetryRequired) return;
    loudnessLaunchScheduled = true;
    queueMicrotask(() => {
      loudnessLaunchScheduled = false;
      if (pendingLoudnessAssetIds.length && loudnessSettings.analyzeWhenIdle && !isLoudnessPlaybackActive() && !loudnessAnalysisBusy) {
        void launchLoudnessAnalysis(pendingLoudnessAssetIds, true);
      }
    });
  });
  async function analyzeSelectedStreamTracks() {
    if (selectedAnalysisBusy) return;
    const occurrenceTracks = view === "collections" ? selectedLocalOccurrenceTracks : [];
    const ids = occurrenceTracks.length
      ? [...new Set(occurrenceTracks.map(track => track.id))]
      : checked.length ? [...new Set(checked)] : selected ? [selected.id] : playingTrack ? [playingTrack.id] : [];
    if (!ids.length) { setNotice("Select one or more saved recordings to analyze their verified streaming sources."); return; }
    if (ids.length > 25) { setNotice("Analyze at most 25 streaming sources at a time."); return; }
    closeLibraryActionsPopover();
    const available = [...new Map<string, Track>([...tracks, ...sorted, ...queueTracks, selected, playingTrack]
      .filter((track): track is Track => Boolean(track)).map(track => [track.id, track] as const)).values()];
    const tracksById = Object.fromEntries(ids.flatMap(id => {
      const track = available.find(item => item.id === id);
      return track ? [[id, track] as const] : [];
    }));
    selectedAnalysisTracks = tracksById;
    selectedAnalysisApplied = [];
    selectedAnalysisJob = null;
    selectedAnalysisKind = "stream";
    selectedAnalysisOpen = true;
    selectedAnalysisBusy = true;
    analysisBusy = true;
    const request = ++selectedAnalysisRequest;
    const normalize = (job: {
      jobId: string; state: string; total: number; completed: number;
      results: { trackId: string; recordingId: string; status: string; provider?: string | null; sourceId?: string | null; analysis: WholeTrackAnalysisDto | null; error?: string | null }[];
    }): SelectedAnalysisJob => ({
      jobId: job.jobId, state: job.state, total: job.total, completed: job.completed,
      results: job.results.map(row => ({
        assetId: row.trackId, recordingId: row.recordingId, status: row.status,
        analysis: row.analysis, error: row.error, kind: "stream",
        sourceProvider: row.provider, sourceId: row.sourceId,
      })),
    });
    try {
      const started = normalize(await call<SelectedStreamJobDto>("start_selected_stream_analysis", {
        trackIds: ids, fields: ["bpm", "key"],
      }));
      selectedAnalysisJob = started;
      while (request === selectedAnalysisRequest) {
        const current = normalize(await call<SelectedStreamJobDto>("get_selected_stream_analysis", { jobId: started.jobId }));
        if (request !== selectedAnalysisRequest) return;
        selectedAnalysisJob = current;
        if (["completed", "cancelled", "failed"].includes(current.state)) break;
        await new Promise(resolve => window.setTimeout(resolve, 650));
      }
      if (request === selectedAnalysisRequest && selectedAnalysisJob?.state === "completed") {
        const count = selectedAnalysisJob.results.filter(row => row.analysis).length;
        setNotice(`Streaming analysis ready to review for ${count} of ${selectedAnalysisJob.total} selected recording${selectedAnalysisJob.total === 1 ? "" : "s"}.`);
      }
    } catch (failure) { error = String(failure); }
    finally { if (request === selectedAnalysisRequest) { selectedAnalysisBusy = false; analysisBusy = false; } }
  }
  type SelectedStreamJobDto = {
    jobId: string; state: string; total: number; completed: number;
    results: { trackId: string; recordingId: string; status: string; provider?: string | null; sourceId?: string | null; analysis: WholeTrackAnalysisDto | null; error?: string | null }[];
  };
  async function cancelSelectedAnalysis() {
    const jobId = selectedAnalysisJob?.jobId;
    if (!jobId) return;
    try { await call(selectedAnalysisKind === "stream" ? "cancel_selected_stream_analysis" : "cancel_selected_asset_analysis", { jobId }); }
    catch (failure) { error = String(failure); }
  }
  function closeSelectedAnalysis() {
    if (selectedAnalysisBusy && selectedAnalysisJob?.jobId) void cancelSelectedAnalysis();
    selectedAnalysisRequest++;
    selectedAnalysisOpen = false;
    selectedAnalysisBusy = false;
    analysisBusy = false;
  }
  async function applySelectedAnalysis() {
    const job = selectedAnalysisJob;
    if (!job || selectedAnalysisBusy) return;
    const fields = [applyAnalysisBpm ? "bpm" : null, applyAnalysisKey ? "key" : null].filter((field): field is "bpm" | "key" => field !== null);
    if (!fields.length) { setNotice("Choose BPM, key, or both before applying analysis."); return; }
    const policies = {
      bpm: replaceAnalysisBpm ? "replace" : "fillMissing",
      key: replaceAnalysisKey ? "replace" : "fillMissing",
    };
    selectedAnalysisBusy = true;
    analysisBusy = true;
    try {
      for (const row of job.results) {
        if (row.status !== "completed" || !row.analysis || selectedAnalysisApplied.includes(row.assetId)) continue;
        const track = await call<Track>(row.kind === "stream" ? "apply_selected_stream_analysis" : "apply_selected_asset_analysis", {
          jobId: job.jobId,
          ...(row.kind === "stream" ? { trackId: row.assetId } : { assetId: row.assetId }),
          selection: { fields, policies },
        });
        mergeLibraryTrack(track);
        selectedAnalysisTracks = { ...selectedAnalysisTracks, [row.assetId]: track };
        selectedAnalysisApplied = [...selectedAnalysisApplied, row.assetId];
      }
      setNotice(selectedAnalysisKind === "stream"
        ? `Applied reviewed analysis to ${selectedAnalysisApplied.length} selected streamed recording${selectedAnalysisApplied.length === 1 ? "" : "s"}.`
        : `Applied reviewed analysis to ${selectedAnalysisApplied.length} selected local asset${selectedAnalysisApplied.length === 1 ? "" : "s"}.`);
      closeSelectedAnalysis();
      await refreshCurrentAssetFiles();
    } catch (failure) { error = String(failure); }
    finally { selectedAnalysisBusy = false; analysisBusy = false; }
  }
  function mergeLibraryTrack(updated: Track) {
    invalidateLegacyArtistAssets();
    const merge = (track: Track) => sameTrack(track, updated) ? { ...track, ...updated } : track;
    tracks = tracks.map(merge);
    if (selected && sameTrack(selected, updated)) selected = merge(selected);
    if (playingTrack && sameTrack(playingTrack, updated)) playingTrack = merge(playingTrack);
    if (chart) chart = { ...chart, tracks: chart.tracks.map(merge) };
    for (const [key, context] of contexts) {
      contexts.set(key, { ...context, tracks: context.tracks.map(merge), selected: context.selected && sameTrack(context.selected, updated) ? merge(context.selected) : context.selected });
    }
    const updateAssets = (items: LocalAsset[]) => items.map((asset) => asset.recordingId === updated.id || sameTrack(asset.track, updated) ? { ...asset, track: merge(asset.track) } : asset);
    assets = updateAssets(assets);
  }
  async function saveLibraryArtistCredits(track: Track, credits: ArtistCreditDraft[]) {
    const updated = await call<Track>("update_track", { track, libraryArtistCredits: credits });
    if (infoTrack?.id === updated.id) infoTrack = updated;
    window.dispatchEvent(new Event("library-changed"));
    await handleLibraryUpdated(updated);
    setNotice(credits.length ? "Library artist credits saved." : "Original artist credits restored.");
  }
  async function handleLibraryUpdated(updated: Track) {
    mergeLibraryTrack(updated);
    if (!["library", "favorites", "collections"].includes(view)) return;
    requestLocalPrefixRefresh(updated);
  }
  async function applyArtistMetadata(track: Track, review: MetadataReviewData, acceptedFieldKeys: MetadataFieldKey[]) {
    const accepted = new Set(acceptedFieldKeys);
    const changes = Object.fromEntries(review.fields.filter((field) => accepted.has(field.key)).map((field) => [field.key, field.value]));
    if (!Object.keys(changes).length) return;
    const updated = await call<Track>("update_track", { track: { ...track, ...changes } });
    invalidateLegacyArtistAssets();
    tracks = tracks.map((item) => sameTrack(item, track) ? { ...item, ...updated } : item);
    if (selected && sameTrack(selected, track)) selected = { ...selected, ...updated };
    if (activeArtistTrack && sameTrack(activeArtistTrack, track)) activeArtistTrack = { ...activeArtistTrack, ...updated };
    setNotice(assetIdForTrack(track) || track.localAvailability === "available"
      ? "Metadata saved; local tags are updating."
      : "Accepted metadata fields were saved.");
  }
  async function search() {
    const staleSearchId = soulseekSearchId;
    soulseekSearchId = "";
    if (staleSearchId) void call("cancel_slskd_search", { searchId: staleSearchId }).catch(() => {});
    selectionRequest++;
    clearTimeout(autoTimer);
    const request = ++searchRequest;
    await run(async () => {
      const result = await call<Track[]>("search_tracks", {
        query,
        providerIds: ["beatport", "traxsource"],
      });
      if (request === searchRequest) {
        tracks = result;
        audioSearchTrackIds = new Set();
        selected = null;
        candidates = [];
      }
    });
  }

  async function findSources() {
    if (!selected) return;
    const t = selected,
      request = selectionRequest;
    await run(async () => {
      const result = await call<Candidate[]>("find_candidates", {
        track: t,
        providerIds: ["youtube", "soundcloud"],
      });
      if (request === selectionRequest) candidates = result;
    });
  }
  async function mergeSelected() {
    if (checked.length < 2 || !mergeConfirmed) return;
    await run(async () => {
      await call("merge_recordings", {
        primaryId: checked[0],
        otherIds: checked.slice(1),
      });
      checked = [];
      mergeConfirmed = false;
      setNotice("Verified recordings merged. Provider chart rankings are retained.");
      if (view === "charts") await loadChart();
      else await navigate(view);
    });
  }
  async function addSource() {
    if (!selected || !sourceUrl.trim()) return;
    const t = selected,
      request = selectionRequest;
    const c: Candidate = {
      id: sourceUrl,
      provider: sourceProvider,
      url: sourceUrl.trim(),
      title: t.title,
      uploader: null,
      durationSeconds: null,
      artworkUrl: null,
      formats: [],
      permission: "unknown",
      confidence: "review",
      score: 0,
      reasons: [
        "User supplied URL; verify recording identity and download permission.",
      ],
      official: false,
    };
    await run(async () => {
      const result = await call<Candidate>("inspect_candidate", {
        track: t,
        candidate: { ...c, id: sourceProvider === "direct" ? sourceUrl : "" },
      });
      if (request === selectionRequest) {
        candidates = [
          result,
          ...candidates.filter((x) => x.url !== result.url),
        ];
        sourceUrl = "";
      }
    });
  }
  async function inspect(c: Candidate) {
    if (!selected) return;
    const t = selected,
      request = selectionRequest;
    await run(async () => {
      const result = await call<Candidate>("inspect_candidate", {
        track: t,
        candidate: c,
      });
      if (request === selectionRequest)
        candidates = candidates.map((x) => (x.id === c.id ? result : x));
    });
  }
  async function download(c: Candidate) {
    if (!selected) return;
    await openDownloadChooser(selected, c);
  }
  async function downloadOnServerAutomatically(track: Track, playlistContext?: PlaylistContext) {
    await run(async () => {
      const result = await enqueueOnServer(track, { auto: true, playlistContext });
      setNotice(result.watching ? "Waiting for a Soulseek source; the server will download it when one appears." : "Added to the server's download queue.");
      void serverDownloads.refresh();
    });
  }
  async function openDownloadChooser(track: Track, initialCandidate?: Candidate, initialChapterId?: string, playlistContext?: PlaylistContext, preferredProvider?: DownloadProvider) {
    if(track.playbackRange) {
      const provenance=track.provenance as {parentTrack?:Track};const candidate=importedAudioCandidate(track);
      const chapter=candidate?.chapters?.find(ch=>ch.id===track.playbackRange!.chapterId);
      if(provenance.parentTrack && candidate && chapter)return downloadChapter(provenance.parentTrack,candidate,chapter);
    }
    if (downloadLink.profile.paired && await chooseLinked([track], "track", track.title)) return;
    const destination = defaultDestination();
    if (!destination && webDevice.active?.guest && webDevice.allowed.downloadOnServer) {
      // A guest the host allowed to download: ask the host's server for this one track; no chooser, no queue access.
      await run(async () => {
        await webDevice.active!.http.callTool("download_on_server", { kind: "track", trackId: track.id });
        setNotice("Asked the host's server to download it.");
      });
      return;
    }
    if (!destination) { setNotice("Guests cannot download. Pair this device to download on the server."); return; }
    downloadDestination = destination;
    // With automatic picking on, a download to the server needs no source picker.
    if (destination === "server" && settings.autoPickDownloadSource === true && !initialCandidate && !initialChapterId && !preferredProvider) {
      return downloadOnServerAutomatically(track, playlistContext);
    }
    const request = ++downloadRequest;
    const typedDirectory = capabilities().tauri ? settings.musicDirectory : "";
    let cached = initialCandidate ?? (preferredProvider || portablePlaybackSource(track) ? undefined : linkedSearchCandidate(track));
    openPlayerPanel(null);
    downloadTrack = track;
    downloadPlaylistContext = playlistContext ? { ...playlistContext } : null;
    downloadDisposition = {mode:"keep"};
    downloadFiles = filesForTrack(track);
    void fetchTrackInfoFiles(track.id).then(files=>{if(request===downloadRequest)downloadFiles=files;}).catch(()=>{});
    focusedDownloadChapterId = initialChapterId ?? null;
    splitChapters = Boolean(initialChapterId); selectedChapterIds = initialChapterId ? [initialChapterId] : [];
    downloadCandidates = cached ? [cached] : [];
    downloadCandidate = cached ?? null;
    downloadSoulseekStatus = "";
    downloadMetadata = {
      artist: track.artist, title: track.title, version: track.version ?? "", album: track.album ?? "",
      label: track.label ?? "", genre: track.genre ?? "", bpm: track.bpm == null ? "" : String(track.bpm),
      key: track.key ?? "", releaseDate: track.releaseDate ?? "", isrc: track.isrc ?? "", catalogNumber: track.catalogNumber ?? "",
    };
    downloadLoading = true;
    await tick();
    await run(async () => {
      try {
        const freshSettings = await call<Settings>("get_settings");
        if (request !== downloadRequest || downloadTrack?.id !== track.id) return;
        persistedMusicDirectory = freshSettings.musicDirectory;
        settings = { ...freshSettings, musicDirectory: typedDirectory || freshSettings.musicDirectory };
        const searchSource = view === "search" && searchMode !== "audio" ? searchMode === "soulseek" ? "slskd" : searchMode : undefined;
        const preferred = preferredProvider ?? searchSource ?? preferredSource(freshSettings);
        if (!cached && portablePlaybackSource(track)) {
          try {
            const bound = await call<Candidate | null>("resolve_portable_playback_candidate", { track });
            if (request !== downloadRequest || downloadTrack?.id !== track.id) return;
            const source = portablePlaybackSource(track)!;
            if (bound?.provider === source.provider && bound.id === `${source.provider}:${source.sourceId}`) {
              cached = bound;
              downloadCandidates = [bound, ...downloadCandidates];
              downloadCandidate = bound;
            }
          } catch { /* Provider search still offers alternatives when the saved identity is unavailable. */ }
        }
        const inspect = async (candidate: Candidate) => {
          if (candidate.provider === "slskd" || (candidate.formats?.length && (candidate.provider !== "youtube" || candidate.chapters))) return;
          try {
            const inspected = await call<Candidate>("inspect_candidate", { track, candidate });
            if (request !== downloadRequest || downloadTrack?.id !== track.id) return;
            downloadCandidates = downloadCandidates.map(item => candidateKey(item) === candidateKey(candidate) ? inspected : item);
            if (downloadCandidate && candidateKey(downloadCandidate) === candidateKey(candidate)) {
              downloadCandidate = inspected;
              if (focusedDownloadChapterId) {
                splitChapters = true;
                selectedChapterIds = inspected.chapters?.some(chapter => chapter.id === focusedDownloadChapterId) ? [focusedDownloadChapterId] : [];
              } else selectedChapterIds = inspected.chapters?.map(chapter => chapter.id) ?? [];
            }
          } catch { /* Best available remains usable; the job validates the source. */ }
        };
        const currentDownload = () => request === downloadRequest && downloadTrack?.id === track.id;
        const findProvider = async (provider: DownloadProvider) => {
          const found = await call<Candidate[]>("find_candidates", { track, providerIds: [provider] });
          if (!currentDownload()) return;
          const matches = found.filter(item => item.provider === provider);
          const existing = new Set(downloadCandidates.map(candidateKey));
          downloadCandidates = [...downloadCandidates, ...matches.filter(item => !existing.has(candidateKey(item)))];
          if (!downloadCandidate && !portablePlaybackSource(track) && provider === preferred) {
            const recommended = provider === "slskd"
              ? matches.filter(item => item.source?.kind === "soulseek").sort((a, b) => b.score - a.score)[0]
              : provider === "bandcamp" ? recommendedBandcampDownload(track, matches) : choosePreviewCandidate(track, matches, provider);
            if (recommended) { downloadCandidate = recommended; await inspect(recommended); }
          }
          return matches.length;
        };
        const findSoulseek = async () => {
          if (cached?.source?.kind === "soulseek") return;
          try {
            const connection = await call<SoulseekConnectionStatus>("get_connections");
            if (!currentDownload()) return;
            if (!isSoulseekConfigured(connection)) return;
            downloadSoulseekStatus = "Searching Soulseek…";
            const count = await findProvider("slskd");
            if (currentDownload()) downloadSoulseekStatus = count ? "" : "Soulseek returned no files for this search.";
          } catch {
            if (currentDownload()) downloadSoulseekStatus = "Soulseek search failed. Check your connection in Settings.";
          }
        };
        const webProviders: DownloadProvider[] = ["monochrome", "youtube", "soundcloud"];
        if (bandcampDownloadsAvailable) webProviders.push("bandcamp");
        await Promise.allSettled([
          ...(cached ? [inspect(cached)] : []),
          ...webProviders.map(findProvider),
          findSoulseek(),
        ]);
        if (currentDownload() && !downloadCandidate && !portablePlaybackSource(track)
          && !downloadCandidates.some(candidate => candidate.provider !== "bandcamp" && candidate.permission !== "restricted")) {
          downloadCandidate = recommendedBandcampDownload(track, downloadCandidates) ?? null;
        }
      } finally { if (request === downloadRequest) downloadLoading = false; }
    });
  }
  async function startSongRadio(track: Track) {
    const request = ++radioRequest;
    radioBusy = track.id;
    await run(async () => {
      try {
        let seed = playingTrack?.id === track.id && playingCandidate?.provider === "youtube" ? playingCandidate : linkedSearchCandidate(track);
        if (seed?.provider !== "youtube") {
          const found = await call<Candidate[]>("find_candidates", { track, providerIds: ["youtube"] });
          seed = choosePreviewCandidate(track, found, "youtube");
        }
        if (!seed || seed.provider !== "youtube") throw new Error("Find a playable YouTube source for this song before starting radio.");
        const result = await call<{ tracks: Track[]; total: number }>("get_song_radio", { track, candidate: seed, limit: 25 });
        if (request !== radioRequest) return;
        if (!result.tracks.length) throw new Error("YouTube returned no radio recommendations for this song.");
        const keepPlaying = (playingTrack?.id === track.id || currentRadioSong?.id === track.id) && preview && !paused;
        const seedTrack = keepPlaying ? track : { ...track, provenance: { ...(track.provenance && typeof track.provenance === "object" ? track.provenance : {}), sourceKind: "youtubeRadio", audioCandidate: seed } };
        const queue = [seedTrack, ...result.tracks];
         await nativeCommand({action:"queue",tracks:queue,mode:"replace",preserveCurrent:Boolean(keepPlaying),contextName:`${track.title.trim() || "Song"} radio`.slice(0,120)}); if(!keepPlaying)await startPreview(seedTrack,false,false,queue,0);
        if (request !== radioRequest) return;
        openPlayerPanel("queue");
        setNotice(`Song radio · ${result.total} YouTube recommendations.`);
      } finally { if (request === radioRequest) radioBusy = null; }
    });
  }
  // "Play from" / "Download from" lists: the first enabled source is the
  // preferred source and the rest are the fallback order (stored fields unchanged).
  async function saveSourceOrder(kind: "streaming" | "download", primary: string, enabled: boolean, sources: string[]) {
    const name = (id: string) => id === "slskd" ? "Soulseek" : id === "monochrome" ? "Monochrome" : id === "soundcloud" ? "SoundCloud" : id === "bandcamp" ? "Bandcamp" : "YouTube";
    if (kind === "streaming") {
      const primaryChanged = (settings.preferredStreamingSource ?? "youtube") !== primary;
      settings = { ...settings, preferredStreamingSource: primary, streamingFallbackEnabled: enabled, streamingFallbackSources: sources, streamingFallbackPolicyVersion: 1, bandcampFallbackEnabled: sources.includes("bandcamp") };
      await saveSettingsFields(["preferredStreamingSource", "streamingFallbackEnabled", "streamingFallbackSources", "streamingFallbackPolicyVersion", "bandcampFallbackEnabled"], primaryChanged ? `Streaming source saved: ${name(primary)}.` : "Playback source order saved.");
    } else {
      const primaryChanged = visiblePreferredDownloadSource !== primary;
      settings = { ...settings, preferredDownloadSource: primary, downloadFallbackEnabled: enabled, downloadFallbackSources: sources };
      await saveSettingsFields(["preferredDownloadSource", "downloadFallbackEnabled", "downloadFallbackSources"], primaryChanged ? `Preferred download source saved: ${name(primary)}.` : "Download source order saved.");
    }
  }
  function preferredSource(settingsValue: Settings): DownloadProvider {
    const source = settingsValue.preferredDownloadSource;
    return isDownloadProvider(source) && (source !== "bandcamp" || bandcampDownloadsAvailable) ? source : "youtube";
  }
  async function inspectDownloadCandidate(candidate: Candidate) {
    if (!downloadTrack) return;
    const track = downloadTrack, request = downloadRequest;
    downloadCandidate = candidate;
    if (focusedDownloadChapterId && !candidate.chapters?.some((chapter) => chapter.id === focusedDownloadChapterId)) focusedDownloadChapterId = null;
    splitChapters = Boolean(focusedDownloadChapterId); selectedChapterIds = focusedDownloadChapterId ? [focusedDownloadChapterId] : candidate.chapters?.map((chapter) => chapter.id) ?? [];
    if (candidate.provider === "slskd" || (candidate.formats?.length && (candidate.provider !== "youtube" || candidate.chapters))) return;
    await run(async () => {
      const inspected = await call<Candidate>("inspect_candidate", { track, candidate });
      if (request === downloadRequest && downloadTrack?.id === track.id && downloadCandidate && candidateKey(downloadCandidate)===candidateKey(candidate)) {
        downloadCandidates = downloadCandidates.map((item) => candidateKey(item) === candidateKey(candidate) ? inspected : item);
        downloadCandidate = inspected;
        if (focusedDownloadChapterId) {
          splitChapters = true;
          selectedChapterIds = inspected.chapters?.some((chapter) => chapter.id === focusedDownloadChapterId) ? [focusedDownloadChapterId] : [];
        } else selectedChapterIds = inspected.chapters?.map((chapter) => chapter.id) ?? [];
      }
    });
  }
  function focusDownloadChapter(chapterId: string) {
    focusedDownloadChapterId = chapterId;
    splitChapters = true;
    selectedChapterIds = [chapterId];
  }
  async function downloadSingleChapter(chapter: Chapter) {
    if (!downloadCandidate) return;
    focusDownloadChapter(chapter.id);
    await queueDownloadChoice();
  }
  async function queueDownloadChoice() {
    const track = downloadTrack, candidate = downloadCandidate;
    if (!track || !candidate || downloadSubmitting) return;
    if (downloadDisposition.mode === "replace" && splitChapters) { error = "Replace applies to one recording file. Keep existing files when downloading chapters."; return; }
    if (splitChapters && !selectedChapterIds.length) { error = "Choose at least one chapter."; return; }
    const bpmText = String(downloadMetadata.bpm ?? "").trim();
    if (bpmText && (!Number.isFinite(Number(bpmText)) || Number(bpmText) <= 0 || Number(bpmText) > 1000)) {
      error = "Enter a BPM value from 0 to 1000, or leave the tag blank.";
      return;
    }
    downloadSubmitting = true;
    if (downloadDestination === "server") {
      await run(async () => {
        await enqueueOnServer(track, {
          candidate,
          outputProfile,
          formatId: candidateFormats[candidateKey(candidate)] || null,
          chapterIds: splitChapters ? selectedChapterIds : null,
          playlistContext: downloadPlaylistContext,
          disposition: downloadDisposition,
        });
        setNotice("Added to the server's download queue.");
        void serverDownloads.refresh();
        downloadRequest++;
        downloadTrack = null;
        downloadPlaylistContext = null;
        downloadCandidate = null;
        downloadCandidates = [];
        focusedDownloadChapterId = null;
      });
      downloadSubmitting = false;
      return;
    }
    await run(async () => {
      const latestSettings = await deviceCall<Settings>("get_settings");
      const selectedDirectory = capabilities().tauri ? settings.musicDirectory.trim() : "";
      const targetDirectory = selectedDirectory || latestSettings.musicDirectory.trim();
      if (!targetDirectory) {
        settings = latestSettings;
        persistedMusicDirectory = latestSettings.musicDirectory;
        throw new Error("Choose a music folder and save it before queuing downloads.");
      }
      if (selectedDirectory && selectedDirectory !== latestSettings.musicDirectory) {
        latestSettings.musicDirectory = selectedDirectory;
        await deviceCall("save_settings", { settings: latestSettings });
        persistedMusicDirectory = selectedDirectory;
      } else {
        latestSettings.musicDirectory = targetDirectory;
        persistedMusicDirectory = targetDirectory;
      }
      if (capabilities().tauri) settings = latestSettings;
      requestBatteryExemptionIfNeeded();
      const job = await deviceCall<DownloadJob>("enqueue_download", {
        request: {
          chapterIds: splitChapters ? selectedChapterIds : null,
          ...(downloadPlaylistContext ? { playlistContext: downloadPlaylistContext } : {}),
          disposition: downloadDisposition,
          track: {
            ...track,
            provenance: {...(track.provenance as Record<string, unknown>), userSelectedSource: true},
            artist: downloadMetadata.artist,
            title: downloadMetadata.title,
            version: downloadMetadata.version || null,
            album: downloadMetadata.album || null,
            label: downloadMetadata.label || null,
            genre: downloadMetadata.genre || null,
            bpm: bpmText ? Number(bpmText) : null,
            key: downloadMetadata.key || null,
            releaseDate: downloadMetadata.releaseDate || null,
            isrc: downloadMetadata.isrc || null,
            catalogNumber: downloadMetadata.catalogNumber || null,
          },
          candidate,
          formatId: candidateFormats[candidateKey(candidate)] || null,
          outputProfile,
        },
      });
      rememberDownloadJob(job);
      setNotice("Added to download queue.");
      downloadRequest++;
      downloadTrack = null;
      downloadPlaylistContext = null;
      downloadCandidate = null;
      downloadCandidates = [];
      focusedDownloadChapterId = null;
    });
    downloadSubmitting = false;
  }
  type AlbumBatchReceipt={status:"accepted"|"running"|"completed"|"cancelled"|"busy"|"empty"|"failed";requestedCount:number;completedCount:number;queuedJobs:Array<{index:number;trackId:string;jobId:string}>;skipped:Array<{index:number;trackId:string;reason:string}>;failed:Array<{index:number;trackId:string;reason:string}>};
  function stopBatchMatching() {
    batchCancelled = true;
    const requestId = activeBatchReadId;
    if (requestId) void call("cancel_remote_read", { requestId }).catch(() => {});
  }

  let linkPrompt = $state<{ name: string; track?: Track; resolve: (choice: Destination | null) => void } | null>(null);
  let linkChoosing = $state(false);
  let linkPick = $state<{ key: string } | null>(null);
  let linkChoice = $state<Destination>("device");
  let linkSource = $state<DownloadSourceChoice>("best");
  function finishLinkChoice(choice: Destination | null) {
    linkPrompt?.resolve(choice);
    linkPrompt = null;
    linkChoosing = false;
  }
  async function chooseLinked(items: Track[], kind: "track" | "album" | "playlist", name: string): Promise<AlbumBatchReceipt | null> {
    finishLinkChoice(null);
    linkChoice = preferredDestination();
    linkSource = preferredLinkedSource();
    linkPick = null;
    const choice = await new Promise<Destination | null>(resolve => linkPrompt = { name, track: kind === "track" && items.length === 1 ? items[0] : undefined, resolve });
    const pick = choice === "server" ? (linkPick as { key: string } | null) : null;
    if (choice) { rememberDestination(choice); rememberSource(linkSource); }
    if (choice === "device") return null;
    const receipt: AlbumBatchReceipt = { status: "cancelled", requestedCount: items.length, completedCount: 0, queuedJobs: [], skipped: [], failed: [] };
    if (!choice) return receipt;
    try {
      await linkCall("start", { tracks: items, kind, name: name.slice(0, 200), operationId: randomUuid(), sourceProvider: linkSource, ...(pick ? { pickCandidateId: pick.key } : {}) });
      receipt.status = "accepted";
      setNotice(`Downloading ${name} on ${downloadLink.profile.name}.`);
      void downloadLink.refresh();
    } catch (reason) {
      receipt.status = "failed";
      error = typeof reason === "string" ? reason : "Could not start the download. Check your download server in Settings.";
      receipt.failed.push({ index: -1, trackId: "", reason: error });
    }
    return receipt;
  }

  const albumDownloadOwnership = createAlbumDownloadOwnership(call);
  async function queueAlbumWithOwnership(items: Track[], queue = (tracks: Track[]) => queueSelected(tracks)) {
    if (destinationAvailability().server) return downloadAlbumToServer(items);
    if (downloadLink.profile.paired && items.length) {
      const receipt = await chooseLinked(items, "album", items[0].album || "Album");
      if (receipt) return receipt;
    }
    return albumDownloadOwnership.run(items, queue, (status): AlbumBatchReceipt => ({
      status,
      requestedCount: items.length, completedCount: 0, queuedJobs: [], skipped: [], failed: [],
    }));
  }
  function queueReleaseDownload(items: Track[], release: ArtistReleaseRef, onReceipt?: (receipt: AlbumBatchReceipt) => void | Promise<void>, preferredProvider?: DownloadProvider) {
    if (destinationAvailability().server) return downloadAlbumToServer(items, release.title);
    if (release.release.provider === "bandcamp" && (!preferredProvider || preferredProvider === "bandcamp")) {
      if (completeLibraryAlbumTrackCount(items, release.trackCount) === null) throw new IncompleteAlbumTracklistError("The complete Bandcamp tracklist is required.");
      const queue = (tracks: Track[]) => queueSelected(tracks, onReceipt, { bandcampRelease: typedBandcampRelease(release) });
      return onReceipt ? queue(items) : queueAlbumWithOwnership(items, queue);
    }
    if (release.release.provider !== "bandcamp" && completeLibraryAlbumTrackCount(items, release.trackCount) === null) {
      throw new IncompleteAlbumTracklistError("The complete album tracklist is required.");
    }
    const queue = (tracks: Track[]) => queueSelected(tracks, onReceipt, preferredProvider);
    return onReceipt ? queue(items) : queueAlbumWithOwnership(items, queue);
  }

  /** Tracks downloaded on the server one by one: each is a loose track (the server places it in its extras folder). */
  async function queueSelectedOnServer(items: Track[] | undefined, playlistContext: PlaylistContext | undefined, onReceipt?: (receipt: AlbumBatchReceipt) => void | Promise<void>): Promise<AlbumBatchReceipt> {
    const batch = items ?? tracks.filter((t) => checked.includes(t.id));
    const receipt: AlbumBatchReceipt = { status: batch.length ? "running" : "empty", requestedCount: batch.length, completedCount: 0, queuedJobs: [], skipped: [], failed: [] };
    if (!batch.length) return receipt;
    for (const [index, track] of batch.entries()) {
      try {
        const result = await enqueueOnServer(track, { auto: true, playlistContext });
        if (result.job) receipt.queuedJobs.push({ index, trackId: track.id, jobId: result.job.id });
      } catch (failure) {
        receipt.failed.push({ index, trackId: track.id, reason: String(failure) });
      }
      receipt.completedCount = index + 1;
      await onReceipt?.(receipt);
    }
    receipt.status = "completed";
    if (receipt.failed.length) error = `Could not download ${receipt.failed.length} of ${batch.length}: ${receipt.failed[0].reason.replace(/^Error:\s*/, "")}`;
    else setNotice(`Added ${receipt.queuedJobs.length} of ${batch.length} to the server's download queue.`);
    void serverDownloads.refresh();
    await onReceipt?.(receipt);
    return receipt;
  }

  /** A whole saved playlist as one operation on the server. */
  async function downloadPlaylistToServer(id: string, name: string) {
    await run(async () => {
      await downloadPlaylistOnServer(id);
      setNotice(`Downloading ${name} on the server.`);
      void serverDownloads.refresh();
    });
  }

  async function downloadAlbumToServer(items: Track[], name?: string): Promise<AlbumBatchReceipt> {
    const receipt: AlbumBatchReceipt = { status: "accepted", requestedCount: items.length, completedCount: 0, queuedJobs: [], skipped: [], failed: [] };
    try {
      const started = await downloadAlbumOnServer(items, { name: name ?? items[0]?.album ?? undefined });
      setNotice(`Downloading ${started.name || "the album"} on the server.`);
      void serverDownloads.refresh();
    } catch (failure) {
      receipt.status = "failed";
      receipt.failed.push({ index: -1, trackId: "", reason: String(failure) });
      error = String(failure);
    }
    return receipt;
  }

  async function queueSelected(items?: Track[], onReceipt?:(receipt:AlbumBatchReceipt)=>void|Promise<void>, sourceProviderOverride?: DownloadProvider | { bandcampRelease: ArtistReleaseRef }, playlistContext?: PlaylistContext):Promise<AlbumBatchReceipt> {
    if (destinationAvailability().server) return queueSelectedOnServer(items, playlistContext, onReceipt);
    const batch = items ?? tracks.filter((t) => checked.includes(t.id));
    const receipt:AlbumBatchReceipt={status:batchRunning?"busy":batch.length?"accepted":"empty",requestedCount:batch.length,completedCount:0,queuedJobs:[],skipped:[],failed:[]};
    if (batchRunning || !batch.length) return receipt;
    // Reserve the single batch slot before settings refreshes, so concurrent
    // automation requests cannot both pass the busy check and enqueue twice.
    batchRunning=true;
    batchCancelled=false;
    const typedDirectory = settings.musicDirectory.trim();
    let latestSettings: Settings;
    try {
      latestSettings = await call<Settings>("get_settings");
    } catch (failure) {
      error = `Could not refresh the saved music folder: ${String(failure)}`;
      receipt.status="failed";receipt.failed.push({index:-1,trackId:"",reason:error});batchRunning=false;await onReceipt?.(receipt);return receipt;
    }
    const targetDirectory = typedDirectory || latestSettings.musicDirectory.trim();
    if (!targetDirectory) {
      settings = latestSettings;
      persistedMusicDirectory = latestSettings.musicDirectory;
      error = "Configure a music directory in Settings before batch acquisition.";
      receipt.status="failed";receipt.failed.push({index:-1,trackId:"",reason:error});batchRunning=false;await onReceipt?.(receipt);return receipt;
    }
    if (typedDirectory && typedDirectory !== latestSettings.musicDirectory) {
      latestSettings.musicDirectory = typedDirectory;
      try {
        await call("save_settings", { settings: latestSettings });
      } catch (failure) {
        error = `Could not save the music folder: ${String(failure)}`;
        receipt.status="failed";receipt.failed.push({index:-1,trackId:"",reason:error});batchRunning=false;await onReceipt?.(receipt);return receipt;
      }
    } else {
      latestSettings.musicDirectory = targetDirectory;
    }
    settings = latestSettings;
    persistedMusicDirectory = targetDirectory;
    const exactBandcampRelease = typeof sourceProviderOverride === "object" ? sourceProviderOverride.bandcampRelease : undefined;
    const source = typeof sourceProviderOverride === "string" ? sourceProviderOverride : preferredSource(latestSettings);
    const profile = outputProfile;
    let queued = 0, skipped = 0, failed = 0;
    const failures: string[] = [];
    const albumKey = (value: string | null | undefined) => (value ?? "")
      .normalize("NFKC").toLocaleLowerCase().replace(/[^\p{L}\p{N}]+/gu, " ").trim();
    const requestedAlbum = albumKey(batch[0]?.album);
    const canSearchSoulseekAlbum = batch.length > 1 && Boolean(requestedAlbum) &&
      batch.every((track) => albumKey(track.album) === requestedAlbum);
    let soulseekAlbumSearchAttempted = false;
    const soulseekAlbumCandidates = new Map<string, Candidate>();
    try {
      receipt.status="running";await onReceipt?.(receipt);
      for (let i = 0; i < batch.length && !batchCancelled; i++) {
        const track = batch[i];
        batchStatus = `Matching ${i + 1}/${batch.length}: ${track.title}`;
        try {
          const current = queueCandidates[track.id] ?? (playingTrack?.id === track.id ? playingCandidate ?? undefined : undefined);
          const sourceHint = current ?? linkedSearchCandidate(track) ?? importedAudioCandidate(track);
          const linked = exactBandcampRelease || (sourceHint?.provider === "bandcamp" && source !== "bandcamp")
            || (source === "bandcamp" && sourceHint?.provider !== "bandcamp") ? undefined : sourceHint;
          const providers = exactBandcampRelease ? [] : [...new Set([
            ...(linked ? [linked.provider] : []),
            ...downloadProviderOrder(source, latestSettings.downloadFallbackEnabled === true,
              latestSettings.downloadFallbackSources ?? defaultDownloadFallbackSources),
          ])].filter(provider => provider !== "bandcamp" || bandcampDownloadsAvailable);
          if (providers.some((provider) => provider !== "slskd")) {
            batchStatus = `Finding audio ${i + 1}/${batch.length}: ${track.title}`;
            const requestId = randomUuid();
            activeBatchReadId = requestId;
            try {
              await call("prepare_download_match_identity", { track, requestId });
            } catch {
              if (batchCancelled) break;
              // Identity enrichment is best-effort. Canonical provider search
              // and the shared assessor still run when metadata is unavailable.
            } finally {
              if (activeBatchReadId === requestId) activeBatchReadId = null;
            }
            if (batchCancelled) break;
          }
          let explicitFolderSourceId: string | undefined;
          const resolution = exactBandcampRelease ? {
            candidate: bandcampDownloadsAvailable ? bandcampAlbumDownloadCandidate(track, exactBandcampRelease) : undefined,
            failures: [bandcampDownloadsAvailable ? "Missing the exact Bandcamp track identity for this release." : "Bandcamp downloads are disabled."],
            waitingForSoulseek: false,
          } : await resolveBatchSource(
            providers,
            linked,
            async (provider) => {
              if (provider === "slskd") {
                if (canSearchSoulseekAlbum) {
                  if (!soulseekAlbumSearchAttempted) {
                    soulseekAlbumSearchAttempted = true;
                    const requestId = randomUuid();
                    activeBatchReadId = requestId;
                    try {
                      const assignments = await call<Array<{trackId:string;candidate:Candidate}>>(
                        "find_soulseek_album_candidates", { tracks: batch, requestId },
                      );
                      for (const assignment of assignments) {
                        if (assignment?.trackId && assignment.candidate?.provider === "slskd") {
                          soulseekAlbumCandidates.set(assignment.trackId, assignment.candidate);
                        }
                      }
                    } catch (failure) {
                      if (batchCancelled) throw failure;
                      // The album query is an optimization. Preserve the ordinary
                      // per-track Soulseek fallback if it cannot return a group.
                    } finally {
                      if (activeBatchReadId === requestId) activeBatchReadId = null;
                    }
                  }
                  const albumCandidate = soulseekAlbumCandidates.get(track.id);
                  if (albumCandidate) return [albumCandidate];
                }
                return call<Candidate[]>("find_candidates", { track, providerIds: [provider] });
              }
              const requestId = randomUuid();
              activeBatchReadId = requestId;
              try {
                return await call<Candidate[]>("find_download_candidates", {
                  track,
                  providerId: provider,
                  requestId,
                });
              } finally {
                if (activeBatchReadId === requestId) activeBatchReadId = null;
              }
            },
            (provider, candidates) => provider === "slskd"
              ? candidates.filter(item => item.provider === "slskd" && item.source?.kind === "soulseek" &&
                  item.source.username?.trim() && item.source.filename?.trim() && item.permission !== "restricted")
                  .sort((a,b) => b.score-a.score)
              : candidates.filter(item => item.provider === provider && item.permission !== "restricted")
                  .sort((a,b) => b.score-a.score),
            (candidate) => call<Candidate>("inspect_candidate", { track, candidate }),
            (candidate) => call<BatchMatchAssessment>("assess_download_candidate", { track, candidate }),
            () => batchCancelled,
            (candidate) => candidate.provider === "slskd" && candidate.source?.kind === "soulseek" &&
              Boolean(candidate.source.username?.trim() && candidate.source.filename?.trim()) &&
              candidate.permission !== "restricted",
            (candidate) => call<BatchMatchAssessment>("assess_download_candidate", { track, candidate }),
            (candidate, assessment) => {
              if (isExplicitSoulseekFolderSource(track, candidate, assessment)) {
                explicitFolderSourceId = candidate.id;
                return true;
              }
              return isExplicitUnresolvedAudioSearchSource(track, candidate, assessment);
            },
            latestSettings.soulseekWaitForSource === true,
          );
          const chosen = resolution.candidate;
          if (batchCancelled) break;
          if (!chosen && resolution.waitingForSoulseek) {
            await call("queue_download_watch", {request:{track,outputProfile:profile,playlistContext:playlistContext ?? null,requiresLossless:false}});
            queued++;receipt.completedCount=i+1;await onReceipt?.(receipt);
            continue;
          }
          if (!chosen) {
            skipped++;
            const reason = resolution.failures.slice(-3).join("; ") || "no suitable source found";
            receipt.skipped.push({index:i,trackId:track.id,reason});receipt.completedCount=i+1;await onReceipt?.(receipt);
            failures.push(`${track.artist} — ${track.title}: ${reason}`);
            continue;
          }
          const job = await call<DownloadJob>("enqueue_download", {
            request: {
              track: explicitFolderSourceId === chosen.id
                ? {...track, provenance:{...(track.provenance && typeof track.provenance === "object" ? track.provenance : {}),userSelectedSource:true}}
                : track,
              ...(playlistContext ? { playlistContext } : {}),
              candidate: chosen,
              formatId: null,
              outputProfile: profile,
            },
          });
          rememberDownloadJob(job);
          queued++;
          receipt.queuedJobs.push({index:i,trackId:track.id,jobId:job.id});receipt.completedCount=i+1;await onReceipt?.(receipt);
        } catch (e) {
          failed++;
          receipt.failed.push({index:i,trackId:track.id,reason:String(e)});receipt.completedCount=i+1;await onReceipt?.(receipt);
          failures.push(`${track.artist} — ${track.title}: ${String(e)}`);
        }
      }
      setNotice(`Batch ${batchCancelled ? "stopped" : "complete"}: ${queued} queued; ${skipped} need review; ${failed} failed.`);
      if (failures.length) error = [...failures.slice(0, 5), ...(failures.length > 5 ? [`${failures.length - 5} more track details in the download status`] : [])].join(" · ");
      receipt.status=batchCancelled?"cancelled":"completed";await onReceipt?.(receipt);
    } finally {
      batchRunning = false;
      batchStatus = "";
    }
    return receipt;
  }
  function localPlaylistSnapshot(items: Track[]) {
    const source=JSON.stringify(items.map((track,index)=>[index,track.id,track.provider,track.providerId,track.sourceUrl,track.artist,track.title,track.version,track.album,track.albumArtist,track.label,track.genre,track.durationSeconds,track.releaseDate,track.isrc,track.catalogNumber,track.trackNumber,track.discNumber,track.assetId,track.localPath]));
    let hash=2166136261;
    for(let index=0;index<source.length;index++)hash=Math.imul(hash^source.charCodeAt(index),16777619);
    return {trackCount:items.length,revision:`${items.length}:${(hash>>>0).toString(16).padStart(8,"0")}`};
  }
  async function downloadPlaylist(id: string, useDisplayed = false, expectedRevision?:string, onReceipt?:(receipt:AlbumBatchReceipt)=>void|Promise<void>) {
    // A local playlist download includes the entire stored order, beyond its visible page.
    // Imported snapshots retain their explicitly selected import version.
    const isDisplayedImport = Boolean(useDisplayed && activeBrowserImport?.collectionId === id);
    const items = isDisplayedImport ? [...tracks] : await call<Track[]>("list_tracks", { view: "collections", collectionId: id });
    if(expectedRevision && localPlaylistSnapshot(items).revision!==expectedRevision)throw new Error("Playlist changed; reopen the exact local playlist before downloading");
    if (!onReceipt && downloadLink.profile.paired && items.length) {
      const receipt = await chooseLinked(items, "playlist", collections.find(c => c.id === id)?.name || "Playlist");
      if (receipt) return receipt;
    }
    return await queueSelected(items,onReceipt,undefined,isDisplayedImport ? undefined : savedPlaylistContext(id));
  }
  async function playCurrentPlaylist(mode: "play" | "queue" | "shuffle") {
    const id = collectionId;
    if (view !== "collections" || !id || playlistPlaybackAction) return;
    const request = ++playlistPlaybackRequest;
    const context = activeContext;
    const navigation = navigationRequest;
    const isCurrent = () => request === playlistPlaybackRequest && view === "collections"
      && collectionId === id && activeContext === context && navigationRequest === navigation;
    playlistPlaybackAction = mode;
    error = "";
    const canonicalView = { view: "collections", collectionId: id, sortField: "sourceOrder", direction: "asc" };
    const usesNativeQueue = () => mode !== "queue" && !capabilities().browserAudio;
    async function playOversized(first: Track | undefined) {
      if (mode === "shuffle") {
        setNotice("Shuffle supports up to 10,000 tracks. Choose a smaller playlist.");
        return;
      }
      if (!first) throw new Error("The first saved playlist track could not be read.");
      playViewOverride = { ...canonicalView, startTrackId: first.id, startIndex: 0 };
      await startPreview(first, false, false, [first], 0);
    }
    try {
      // Collection counts are canonical occurrence counts, independent of filters.
      // The full read below still handles growth since the sidebar was loaded.
      const count = currentCollection?.trackCount;
      const knownSmall = typeof count === "number" && Number.isSafeInteger(count)
        && count >= 0 && count <= MAX_INLINE_PLAYLIST_TRACKS;
      if (usesNativeQueue() && !knownSmall) {
        const probe = await requestLocalTrackPage<Track>(
          args => call<LocalTrackPage<Track>>("list_tracks_page", args), canonicalView, 0, isCurrent, 1,
        );
        if (probe.kind === "stale") return;
        if (probe.kind !== "ready" || !Number.isSafeInteger(probe.page.total) || probe.page.total < 0) {
          throw new Error("The saved playlist could not be read.");
        }
        if (usesNativeQueue() && probe.page.total > MAX_INLINE_PLAYLIST_TRACKS) {
          await playOversized(probe.page.tracks[0]);
          return;
        }
      }
      // Small playlists keep their complete stored order, including duplicates
      // and one-shot shuffle. The visible page may be filtered or sorted.
      const items = await call<Track[]>("list_tracks", { view: "collections", collectionId: id });
      if (!isCurrent()) return;
      if (!Array.isArray(items)) throw new Error("The saved playlist could not be read.");
      if (!items.length) {
        setNotice("This playlist has no saved tracks to play.");
        return;
      }
      // The playlist may have grown between the count and the second read.
      if (usesNativeQueue() && items.length > MAX_INLINE_PLAYLIST_TRACKS) {
        await playOversized(items[0]);
        return;
      }
      if (mode === "shuffle") {
        const order = [...items];
        for (let i = order.length - 1; i > 0; i--) { const j = Math.floor(Math.random() * (i + 1)); [order[i], order[j]] = [order[j]!, order[i]!]; }
        await startPreview(order[0]!, false, false, order, 0);
      } else if (mode === "play") await startPreview(items[0]!, false, false, items, 0);
      else await nativeCommand({ action: "queue", tracks: items, mode: "append", origin: "userQueued" });
    } catch (failure) {
      if (isCurrent()) error = String(failure);
    } finally {
      if (request === playlistPlaybackRequest) playlistPlaybackAction = null;
    }
  }
  async function queueSavedPlaylist(id: string) {
    if (view === "collections" && collectionId === id) return playCurrentPlaylist("queue");
    try {
      const items = view === "charts" && activeBrowserImport?.collectionId === id
        ? [...tracks]
        : await call<Track[]>("list_tracks", { view: "collections", collectionId: id });
      if (!Array.isArray(items)) throw new Error("The saved playlist could not be read.");
      if (items.length) await nativeCommand({ action: "queue", tracks: items, mode: "append", origin: "userQueued" });
      else setNotice("This playlist has no saved tracks to queue.");
    } catch (failure) { error = String(failure); }
  }
  // A paged first page cannot establish that a field is globally absent from the
  // active history query. Keep all choices available until every matching play
  // has been loaded; then derive availability from the complete loaded result.
  const historySortAvailability = $derived(historyHasMore
    ? allTrackSortFieldsAvailable()
    : trackSortAvailability(historyItems.map(item => item.track)));
  // History uses the unified Sort & filter panel; it reads and writes the page's own variables here.
  const HISTORY_SOURCES = [{ id: "", label: "All sources" }, { id: "radio", label: "Radio" }, { id: "non-radio", label: "Other playback" }, { id: "youtube", label: "YouTube" }, { id: "soundcloud", label: "SoundCloud" }, { id: "local", label: "Local files" }];
  const historySpec: ListFilterSpec = $derived({
    ...trackListSpec({ id: "history", sorts: trackSortChoices({ id: "sourceOrder", label: "Play order" }, historySortAvailability, (field, label) => trackSortOptionLabel(historySortAvailability, field as never, label)), downloads: true, length: true, defaultSort: "sourceOrder" }),
    defaultDir: "desc",
    extras: [
      { id: "source", label: "Source", section: "source", none: "", choices: HISTORY_SOURCES },
      ...(historyProvider === "radio" ? [{ id: "station", label: "Station", section: "source" as const, none: "", choices: [{ id: "", label: "All stations" }, ...radioStations.map(station => ({ id: station.id, label: station.name }))] }] : []),
    ],
  });
  const historyView: ListFilterState = $derived({ ...defaultState(historySpec), sort: historySortField, dir: historySortDirection,
    show: historyDownloadAvailability === "all" ? [] : [historyDownloadAvailability], length: presetFor(historyMinDuration, historyMaxDuration),
    extras: { source: historyProvider, ...(historyProvider === "radio" ? { station: historyStationId } : {}) } });
  function setHistoryView(next: ListFilterState, reload = true) {
    historySortField = next.sort as TrackSortField; historySortDirection = next.dir;
    historyDownloadAvailability = downloadAvailabilityOf(next);
    const bounds = lengthBounds(next.length); historyMinDuration = bounds.min; historyMaxDuration = bounds.max;
    historyProvider = next.extras.source ?? ""; historyStationId = historyProvider === "radio" ? next.extras.station ?? "" : ""; 
    if (reload) void loadHistory();
  }
  $effect(() => { if (view === "history") { const spec = untrack(() => historySpec); untrack(() => restoreSavedOnce(spec, state => setHistoryView(state, false))); } });
  const mainSortAvailability = $derived(["library", "favorites", "collections"].includes(view)
    ? localSortAvailabilityPending ? allTrackSortFieldsAvailable() : localSortAvailability ?? (localPageLoading || localPageTotal > tracks.length ? allTrackSortFieldsAvailable() : trackSortAvailability(tracks))
    : trackSortAvailability(tracks));
  // The main track lists (Tracks, Liked Songs, playlists, collections) use the unified Sort & filter panel.
  const mainSpec: ListFilterSpec = $derived({
    ...trackListSpec({ id: `main-${view === "library" || view === "favorites" ? view : "playlist"}`, sorts: trackSortChoices({ id: "rank", label: "Original order" }, mainSortAvailability, (field, label) => trackSortOptionLabel(mainSortAvailability, field as never, label)),
      downloads: true, length: true, notes: view === "library" || view === "collections", defaultSort: "rank" }),
    extras: [
      { id: "files", label: "Files", section: "show", none: "", choices: [{ id: "", label: "Any" }, { id: "missing", label: "Missing files" }] },
      ...(view === "library" && settings.showLibraryCatalogFilter === true ? [{ id: "addedFrom", label: "Added from", section: "source" as const, none: "", choices: [{ id: "", label: "All origins" }, ...LIBRARY_ORIGIN_OPTIONS.map(origin => ({ id: origin.id, label: origin.label }))] }] : []),
      ...(view === "library" ? [
        { id: "classical", label: "Classical", section: "type" as const, none: "", choices: [{ id: "", label: "All tracks" }, { id: "only", label: "Classical works only" }] },
        { id: "duplicates", label: "Duplicates", section: "type" as const, none: "show", choices: [{ id: "show", label: "Show all" }, { id: "hide", label: "Hide duplicates" }] },
      ] : []),
    ],
  });
  const mainView: ListFilterState = $derived({ ...defaultState(mainSpec), sort, dir: descending ? "desc" : "asc",
    show: [...(localFilter === "local" ? ["downloaded" as const] : localFilter === "not-local" ? ["not-downloaded" as const] : []), ...(notedOnly ? ["notes" as const] : [])],
    length: presetFor(durationMinimum, durationMaximum),
    extras: { files: localFilter === "missing" ? "missing" : "", addedFrom: libraryAddedFrom, classical: classicalOnly ? "only" : "", duplicates: settings.hideLibraryDuplicates === true ? "hide" : "show" } });
  function setMainView(next: ListFilterState) {
    sort = next.sort; descending = next.dir === "desc";
    localFilter = next.extras.files === "missing" ? "missing" : next.show.includes("downloaded") ? "local" : next.show.includes("not-downloaded") ? "not-local" : "all";
    notedOnly = next.show.includes("notes");
    const bounds = lengthBounds(next.length); durationMinimum = bounds.min; durationMaximum = bounds.max;
    if (view === "library") {
      libraryAddedFrom = next.extras.addedFrom ?? ""; classicalOnly = next.extras.classical === "only";
      const hide = next.extras.duplicates === "hide";
      if (hide !== (settings.hideLibraryDuplicates === true)) void setHideLibraryDuplicates(hide);
    }
  }
  $effect(() => { if (["library", "favorites", "collections"].includes(view)) { const spec = untrack(() => mainSpec); untrack(() => restoreSavedOnce(spec, setMainView)); } });
  type DownloadsPresence = { trackId: string; localAvailability: "available" | "missing"; assetId: string; localPath: string | null };

  function setVisibleDownloadPaths(paths: string[]) {
    if (paths.length === visibleDownloadPaths.length &&
        paths.every((path, index) => path === visibleDownloadPaths[index])) return;
    visibleDownloadPaths = paths;
    const visible = new Set(paths);
    downloadPresenceByPath = new Map([...downloadPresenceByPath].filter(([path]) => visible.has(path)));
    requestDownloadPresence();
  }

  $effect(() => {
    if (!showDownloads) untrack(() => {
      pendingDownloadPresence = null;
      setVisibleDownloadPaths([]);
    });
  });

  function requestDownloadPresence() {
    if (!desktop() || !showDownloads) return;
    pendingDownloadPresence = visibleDownloadPaths;
    if (!downloadPresenceReading) void readDownloadPresence();
  }

  async function readDownloadPresence() {
    downloadPresenceReading = true;
    try {
      while (pendingDownloadPresence) {
        const paths = pendingDownloadPresence;
        pendingDownloadPresence = null;
        const checked = new Map<string, TrackInfoFile>();
        try {
          for (let index = 0; index < paths.length; index += 200) {
            const rows = await call<TrackInfoFile[]>("list_asset_presence_for_paths", {
              paths: paths.slice(index, index + 200),
            });
            if (paths !== visibleDownloadPaths || pendingDownloadPresence) break;
            for (const row of rows) checked.set(row.path, row);
          }
        } catch {
          // Unverified or unavailable evidence cannot qualify a badge.
        }
        if (showDownloads && paths === visibleDownloadPaths && !pendingDownloadPresence) {
          downloadPresenceByPath = checked;
        }
      }
    } finally {
      downloadPresenceReading = false;
    }
  }

  function rememberDownloadJob(job: DownloadJob) {
    downloadJobRefresh?.set(job.id, job);
    jobs = jobs.some(item => item.id === job.id)
      ? jobs.map(item => item.id === job.id ? job : item)
      : [job, ...jobs];
  }

  async function refreshJobs(background = false) {
    if (webDownloads) return serverDownloads.refresh();
    const updates = new Map<string, DownloadJob>();
    downloadJobRefresh = updates;
    const load = async () => {
      try {
        const snapshot = await call<DownloadJob[]>("list_jobs");
        if (downloadJobRefresh !== updates) return;
        const snapshotIds = new Set(snapshot.map(job => job.id));
        jobs = [
          ...jobs.filter(job => updates.has(job.id) && !snapshotIds.has(job.id)),
          ...snapshot.map(job => updates.get(job.id) ?? job),
        ];
        requestDownloadPresence();
      } finally {
        if (downloadJobRefresh === updates) downloadJobRefresh = null;
      }
    };
    if (background) await load().catch(() => { /* Optional phone badges. */ });
    else await run(load);
  }
  async function openAutotagReview(assetId: string) {
    autotagReviewId = assetId;
    autotagReviewAsset = await call<LocalAsset | null>("get_asset_by_id", { assetId });
    showDownloads = false;
  }
  const namedCollections=$derived(visibleCollections.map(item=>{
    const binding=remotePlaylistBindings.find(binding=>binding.collectionId===item.id || binding.sourceCollectionId===item.id);
    return {...item,sortName:item.name,...(binding ? {ownerName:binding.ownerName,ownerId:binding.ownerId} : {}),name:sidebarLayout.names?.[item.id]??(binding?item.name.replace(/ \(remote copy\)$/," ").trim():item.name)};
  }));
  const organizedPhonePlaylists = $derived(organizePlaylists(
    namedCollections, playlistOrganization, sidebarLayout.sections, sidebarLayout.assignments,
    DOWNLOADS_PLAYLIST_ID, playlistPreferences.favoritesPlaylistId,
  ));
  const phonePlaylistGroups = $derived(groupPlaylistsBySource({
    collections: organizedPhonePlaylists.ordered.filter(item => !organizedPhonePlaylists.moved.has(item.id)),
    browserImports: sidebarImports.filter(item => !organizedPhonePlaylists.moved.has(item.collectionId)),
    compareIds: organizedPhonePlaylists.compareIds,
    localPlaylistIds, sections: sidebarLayout.sections, assignments: sidebarLayout.assignments,
    downloadsId: DOWNLOADS_PLAYLIST_ID, favoritesPlaylistId: playlistPreferences.favoritesPlaylistId,
  }));
  const openSpotifyAlbumTitle = $derived(
    view === "artist" && (spotifyArtistId || spotifyAlbumId)
      ? spotifyArtistComponent?.getOpenAlbumTitle() ?? null
      : null
  );
  const pageHeading = $derived(
    view === "directory-browser" ? "Folders"
      : view === "search" && searchRelease ? "Album"
      : view === "library" && libraryBrowser.entity?.kind === "album" ? "Album"
      : view === "artist" && (spotifyAlbumId || openSpotifyAlbumTitle !== null) ? "Album"
      : view === "source-browser" ? ({ spotify: "Spotify", youtube: "YouTube", lastfm: "Last.fm", shazam: "Shazam" }[provider] ?? "Bandcamp")
      : view === "charts" ? (activeBrowserImport ? (sidebarLayout.names?.[activeBrowserImport.collectionId] ?? playlistTitle(activeBrowserImport.title, activeBrowserImport.provider)) : chart?.title ?? "Top 100")
      : view === "collections" ? (namedCollections.find(item => item.id === collectionId)?.name ?? "Playlists")
      : view === "favorites" ? (sidebarLayout.names?.favorites ?? "Liked Songs")
      : view === "history" ? (sidebarLayout.names?.history ?? "Listening history")
      // A phone category page names itself in the header ("← Playback"); there is no second big heading under "Settings".
      : view === "settings" && phone && !settingsHome ? (settingsCategories.find(category => category.id === settingsCategory)?.label ?? "Settings")
      : view[0].toUpperCase() + view.slice(1)
  );
  import PageHeading from "./PageHeading.svelte";
  const activeWorkspaceLabel = $derived(
    view === "artist" ? openSpotifyAlbumTitle || activeArtistName || pageHeading
      : view === "library" ? libraryBrowser.entity?.name || pageHeading
      : view === "search" ? searchRelease?.title || query.trim() || pageHeading
      : view === "radio" ? radioStations.find(station => station.id === selectedRadioStationId)?.name || pageHeading
      : pageHeading
  );
  // Shown as "Next from: …" in the queue for the list that started playback.
  // Entry notes for Now Playing: the playlist the occurrence was started from
  // (any view), else the playlist being viewed.
  const nowPlayingNotesSource = $derived.by(() => {
    const source = nativeSnapshot?.engine === "native" && nativeSnapshot.track?.id === playingTrack?.id ? nativeSnapshot.queueSource : null;
    if (source?.playlistId && source.occurrenceId) return { playlistId: source.playlistId, occurrenceId: source.occurrenceId, position: null };
    const position = view === "collections" && playingTrack ? playlistPosition(playingTrack) : null;
    return { playlistId: view === "collections" ? collectionId : null, occurrenceId: null, position: position !== null ? position - 1 : null };
  });
  // The playlist this list is being played from, so Now Playing finds the entry
  // notes without the playlist being open. The backend resolves occurrence ids
  // and ignores rows that do not hold the same track.
  function playlistQueueSource(list: readonly Track[]) {
    if (view !== "collections" || !collectionId) return {};
    const positions = list.map(track => { const position = playlistPosition(track); return position === null ? null : position - 1; });
    return positions.some(position => position !== null) ? { queueSource: { playlistId: collectionId, positions } } : {};
  }
  function playbackContextNameFor(list: readonly Track[]): string | null {
    const name = list.length ? activeWorkspaceLabel.trim() : "";
    return name ? name.slice(0, 120) : null;
  }
  const displayedWorkspaceTabs = $derived(workspaceTabs.map(tab => tab.id === activeWorkspaceTab
    ? { ...tab, label: activeWorkspaceLabel } : tab));

  const playlistDestinationName = $derived(playlistDestinationQuery.trim());
  const playlistDestinationSearch = $derived(searchFold(playlistDestinationName));
  // A guest may add to its own browser playlists and to host playlists it is allowed to edit.
  const guestMayAddTo = (id: string) => {
    if (id.startsWith("guest:")) return true;
    const edit = webDevice.me?.permissions?.editPlaylists;
    return edit?.mode === "all" || edit?.playlists?.includes(id) === true;
  };
  const playlistDestinations = $derived(namedCollections.filter(item => searchFold(item.name).includes(playlistDestinationSearch) && (!webDevice.active?.guest || guestMayAddTo(item.id))));
  const exactPlaylistDestination = $derived(playlistDestinations.find(item => item.name.toLocaleLowerCase() === playlistDestinationName.toLocaleLowerCase()));
  const canCreatePlaylistDestination = $derived(Boolean(playlistDestinationName && !exactPlaylistDestination));
  const newPlaylistDestinationName = $derived(
    canCreatePlaylistDestination && (!playlistDestinations.length || playlistDestinationId === CREATE_PLAYLIST_DESTINATION) ? playlistDestinationName : ""
  );
  const selectedPlaylistDestination = $derived(newPlaylistDestinationName ? undefined : (
    playlistDestinations.find(item => item.id === playlistDestinationId)
    ?? exactPlaylistDestination
    ?? (playlistDestinations.length === 1 ? playlistDestinations[0] : undefined)
    ?? (!playlistDestinationSearch ? playlistDestinations.find(item => item.id === collectionId) ?? playlistDestinations[0] : undefined)
  ));
  async function persistSidebar(layout:typeof sidebarLayout) {
    await run(async()=>{sidebarLayout=await call<typeof sidebarLayout>("save_sidebar_layout",{layout});});
  }
  function createSection(name:string) {void persistSidebar({...sidebarLayout,sections:[...sidebarLayout.sections,{id:randomUuid(),name}]});}
  function renameSection(id:string,name:string) {void persistSidebar({...sidebarLayout,sections:sidebarLayout.sections.map(section=>section.id===id?{...section,name}:section)});}
  function deleteSection(id:string) {void persistSidebar({...sidebarLayout,sections:sidebarLayout.sections.filter(section=>section.id!==id),assignments:Object.fromEntries(Object.entries(sidebarLayout.assignments).filter(([,section])=>section!==id))});}
  function movePlaylistToSection(playlistId:string,sectionId:string|null) {
    const assignments={...sidebarLayout.assignments};if(sectionId)assignments[playlistId]=sectionId;else delete assignments[playlistId];void persistSidebar({...sidebarLayout,assignments});
  }
  async function createNewPlaylist(sectionId?:string) {
    let name="New playlist",n=2;while(collections.some(c=>c.name===name))name=`New playlist ${n++}`;
    await run(async()=>{const created=await call<Collection>("create_collection",{name});collections=[...collections,created];
      if(sectionId)sidebarLayout=await call<typeof sidebarLayout>("save_sidebar_layout",{layout:{...sidebarLayout,assignments:{...sidebarLayout.assignments,[created.id]:sectionId}}});
      closeImportDialog();importTargetCollectionId=null;await openPlaylist(created.id);renamePlaylistName=name;renamingPlaylist=true;});
  }
  async function renameCurrentPlaylist(){if(!currentCollection||!renamePlaylistName.trim())return;await run(async()=>{await call("rename_collection",{collectionId:currentCollection!.id,name:renamePlaylistName.trim()});if(sidebarLayout.names?.[currentCollection!.id])sidebarLayout=await call<typeof sidebarLayout>("save_sidebar_layout",{layout:{...sidebarLayout,names:{...sidebarLayout.names,[currentCollection!.id]:renamePlaylistName.trim()}}});collections=await call<Collection[]>("list_collections");renamingPlaylist=false;});}
  async function removeSidebarStation(station:RadioStation){
    await run(async()=>{
      radioStations=await call<RadioStation[]>("remove_radio_station",{stationId:station.id});
      if(selectedRadioStationId===station.id)selectedRadioStationId=radioStations[0]?.id??"";
      setNotice(`Removed station “${station.name}”.`);
    });
  }
  function startSidebarRename(kind:"playlist"|"radio",id:string,name:string){renameTarget={kind,id,name};sidebarRenameValue=name;}
  async function saveSidebarRename(){
    const target=renameTarget;const name=sidebarRenameValue.trim();if(!target||!name)return;
    await run(async()=>{
      if(target.kind==="radio")radioStations=await call<RadioStation[]>("rename_radio_station",{stationId:target.id,name});
      else {
        if(collections.some(item=>item.id===target.id))await call("rename_collection",{collectionId:target.id,name});
        sidebarLayout=await call<typeof sidebarLayout>("save_sidebar_layout",{layout:{...sidebarLayout,names:{...sidebarLayout.names,[target.id]:name}}});
        collections=await call<Collection[]>("list_collections");
      }
      renameTarget=null;
    });
  }
  function captureBackupFrontendPreferences(): Record<string, unknown> {
    const preferences: Record<string, unknown> = {};
    if (typeof localStorage === "undefined") return preferences;
    const jsonKeys = [
      "burrata.discovery.search-scope.v2",
      "burrata.discovery.sources.v1",
      "burrata.discovery.search-history.v1",
      "burrata.soulseek.wishlist.v1",
      "burrata.lyrics-timing.v1",
    ];
    for (const key of jsonKeys) {
      try {
        const raw = localStorage.getItem(key);
        if (raw != null) preferences[key] = JSON.parse(raw);
      } catch { /* The native allowlist ignores malformed local values. */ }
    }
    for (const key of ["burrata.discovery.continue-search.v1", "burrata.queue-end-radio.v1", "burrata.waveform-enabled.v1", "burrata.stream-media-analysis-enabled.v1", "burrata.playlist.include-ytdlp-search.v1"]) {
      const raw = localStorage.getItem(key);
      if (raw === "true" || raw === "false") preferences[key] = raw === "true";
    }
    for (const kind of ["sidebar", "info"] as const) {
      const raw = localStorage.getItem(`burrata.layout.${kind}.v1`);
      const width = raw == null ? NaN : Number(raw);
      if (Number.isFinite(width)) preferences[`burrata.layout.${kind}.v1`] = width;
    }
    preferences[SIDEBAR_COLLAPSED_KEY] = sidebarCollapsed;
    return preferences;
  }

  async function applyPendingBackupFrontendPreferences(preloaded?: BackupStartupReads): Promise<boolean> {
    if (!tauriApp()) return true;
    const { playback, preferences } = preloaded ?? beginBackupStartupReads(call);
    try {
      await timeStartupStep("hydration.preferencesApply", () => hydrateBackupFrontendPreferences(() => preferences));
    } catch (failure) {
      // Keep the native pending envelope so the next startup can retry.
      backupHydrationError = String(failure);
      backupHydrationFailureKind = "preferences";
      return false;
    }
    try {
      await playback;
      await timeStartupStep("hydration.playbackApply", () => applyPendingBackupPlaybackRestore(
        () => playback,
        localStorage,
        (nonce, receiptSessionId) => call<BackupPlaybackRestoreAck>("ack_backup_playback_restore", { nonce, receiptSessionId }),
        values => values.forEach((value, key) => backupStartupStorageOverrides.set(key, value)),
      ));
      return true;
    } catch (failure) {
      backupHydrationError = String(failure);
      backupHydrationFailureKind = "playback";
      return false;
    }
  }
  function hydrateBackupFrontendPreferences(
    read = () => call<PendingBackupFrontendPreferences | null>("get_backup_frontend_preferences"),
  ) {
    return applyBackupFrontendPreferences(
      read,
      localStorage,
      (nonce, receiptSessionId) => call<BackupFrontendPreferenceAck>("ack_backup_frontend_preferences", { nonce, receiptSessionId }),
      values => values.forEach((value, key) => backupStartupStorageOverrides.set(key, value)),
    );
  }
  let backupHydrationError = $state<string | null>(null);
  let backupHydrationFailureKind = $state<"preferences" | "playback" | null>(null);
  let backupHydrationReady = $state(false);
  const startupPending = $derived(desktop() && (!backupHydrationReady || !playbackControlsOwned));
  const startupError = $derived(backupHydrationError ?? playbackStartupError);
  let startupLibraryPageSettled = $state(false);
  let startupLibraryPageMs: number | undefined;
  const startupLibraryPagePending = $derived(desktop() && !startupLibraryPageSettled && !guestLibraryAccess
    && view === "library" && showsLocalTrackTable(view));
  let publishStartupMaintenanceReady: (() => void) | undefined;
  // Nonessential reads wait until playback and the foreground library request
  // have both finished, while an explicit startup error still releases them.
  let startupDeferredTasks: (() => void)[] | null = [];
  function afterStartup(task: () => void) {
    if (startupDeferredTasks) startupDeferredTasks.push(task);
    else task();
  }
  $effect(() => {
    if ((startupPending || startupLibraryPagePending) && !startupError) return;
    const tasks = startupDeferredTasks;
    if (!tasks) return;
    startupDeferredTasks = null;
    untrack(() => {
      publishStartupMaintenanceReady?.();
      startupMark("deferred.begin");
      for (const task of tasks) { try { task(); } catch { /* Each deferred read reports its own failures. */ } }
    });
  });
  let retryBackupStartup = $state<(() => void) | null>(null);
  $effect(() => {
    if (!desktop() || !backupHydrationReady || !playbackControlsOwned) return;
    persistPlaybackControlsWhenOwned(
      localStorage,
      { volume, shuffle: shuffleEnabled },
      { desktop: desktop(), hydrated: backupHydrationReady, engineOwned: playbackControlsOwned },
    );
  });
  const backupFrontendHydration = timeStartupStep("hydration", () => applyPendingBackupFrontendPreferences(startupBackupReads));

  async function pausePlaybackForRestoreCheckpoint(request: BackupCheckpointRequest) {
    cancelPendingArtistPlayback();
    const deadline = Date.now() + Math.max(250, Math.min(request.deadlineMs, 7_500));
    const wait = (ms: number) => new Promise(resolve => setTimeout(resolve, ms));

      await nativeBridge.command({ action: "pause" });
      let previous: { position: number; revision: number | undefined; entryIds: string[] } | null = null;
      while (Date.now() < deadline) {
        const snapshot = await call<NativePlaybackSnapshot & { queueTotal: number; queueEntryIds: string[] }>("get_playback_snapshot");
        const stable = snapshot.engine === "native" && snapshot.paused === true
          && ["paused", "idle", "ended", "failed"].includes(snapshot.status)
          && Number.isFinite(snapshot.position)
          && Array.isArray(snapshot.queueEntryIds) && snapshot.queueEntryIds.length === snapshot.queue.length
          && previous?.position === snapshot.position
          && previous?.revision === snapshot.queueRevision
          && JSON.stringify(previous?.entryIds) === JSON.stringify(snapshot.queueEntryIds);
        if (stable) {
          applyNativeSnapshot(snapshot);
          return;
        }
        previous = { position: snapshot.position, revision: snapshot.queueRevision, entryIds: [...(snapshot.queueEntryIds ?? [])] };
        await wait(60);
      }
      throw new Error("Native playback did not reach a stable paused checkpoint");

  }

  function captureBackupPlayback(): Record<string, unknown> {
    const queue = playbackQueue.snapshot();
    const tracks = [...queue.tracks];
    const entryIds = [...(queue.entryIds ?? [])];
    return {
      queue: {
        tracks, entryIds, currentIndex: queue.currentIndex, repeat: queue.repeat,
        ...(queue.queueLoudnessContexts ? { queueLoudnessContexts: queue.queueLoudnessContexts } : {}),
      },
      session: {
        index: queue.currentIndex,
        position: (position),
        repeat: queue.repeat,
        shuffle: shuffleEnabled,
        volume,
        queueRevision: playbackQueueGeneration,
      },
    };
  }

  async function waitForBackupJob(jobId: string, report: (progress: BackupProgress) => void) {
    const unlisten = await listen<BackupProgress>("backup-progress", event => {
      if (event.payload.jobId === jobId) report(event.payload);
    });
    try {
      while (true) {
        const status = await call<BackupProgress>("get_backup_job", { jobId });
        report(status);
        if (status.state === "complete") return { jobId };
        if (status.state === "failed" || status.state === "canceled") {
          throw new Error(status.message || `Backup job ${status.state}`);
        }
        await new Promise(resolve => setTimeout(resolve, 500));
      }
    } finally { unlisten(); }
  }

  /** The Android app keeps backups in its private storage: this saves the newest one where the person chooses. */
  const saveBackupCopyForUi = androidBackupSaveAvailable() ? () => saveAndroidBackupFile() : undefined;
  async function inspectBackupForUi() {
    if (!desktop()) return null;
    return await call<BackupInspection | null>("inspect_backup");
  }
  async function previewBackupRestore(previewId: string, options: { mode: "merge" | "replace"; componentIds: string[]; pathMappings: { rootKey: string; destinationToken: string }[] }) {
    return call<NonNullable<BackupInspection["summary"]>>("preview_backup_restore", { previewId, options });
  }
  async function createBackupForUi(options: { includeMedia: boolean }, report: (progress: BackupProgress) => void) {
    const { jobId } = await call<{ jobId: string | null }>("create_backup", { options: { includeMedia: options.includeMedia } });
    if (jobId) return waitForBackupJob(jobId, report);
  }
  async function restoreBackupForUi(previewId: string, options: { mode: "merge" | "replace"; componentIds: string[]; pathMappings: { rootKey: string; destinationToken: string }[] }, report: (progress: BackupProgress) => void) {
    return startRestoreAndWaitForCompletion(
      () => call<{ jobId: string }>("restore_backup", { previewId, options }),
      waitForBackupJob,
      report,
    );
  }
  async function chooseBackupMediaRoot(previewId: string, rootKey: string) {
    return call<BackupMediaRootPreview | null>("choose_backup_restore_root", { previewId, rootKey });
  }
  async function estimateBackupForUi(includeMedia: boolean) { return call<BackupMediaEstimate>("estimate_backup", { includeMedia }); }
  async function cancelBackupJob(jobId: string) { await call("cancel_backup_job", { jobId }); }
  async function loadBackupSchedule() { return call<BackupSchedule>("get_backup_schedule"); }
  async function loadActiveBackupJob() { return call<BackupProgress | null>("get_active_backup_job"); }
  async function subscribeBackupProgress(handler: (progress: BackupProgress) => void) {
    return listen<BackupProgress>("backup-progress", event => handler(event.payload));
  }
  async function saveBackupSchedule(schedule: BackupSchedule) { return call<BackupSchedule>("set_backup_schedule", { schedule }); }
  async function chooseBackupScheduleDestination() { return call<string | null>("choose_backup_schedule_destination"); }
  async function exportBackupSettings() {
    return call<boolean>("export_backup_settings");
  }
  async function inspectBackupSettings() { return call<SettingsImportPreview | null>("inspect_backup_settings"); }
  async function applyBackupSettings(previewId: string, selection: SettingsImportSelection, preview: SettingsImportPreview) {
    const importsBackgroundWork = selection.preferenceKeys.includes("autotag.settings") ||
      selection.frontendPreferenceKeys.includes("burrata.stream-media-analysis-enabled.v1") ||
      selection.application && preview.applicationFields.includes("backgroundSourcePreparation");
    if (importsBackgroundWork) {
      streamMediaAnalysisRestorePolicyReady = false;
      streamMediaAnalysisRestorePaused = true;
    }
    const result = await call<{ frontendPreferences?: Record<string, unknown> }>("apply_backup_settings", { previewId, selection });
    let frontendPreferencesPending = false;
    if (result.frontendPreferences && Object.keys(result.frontendPreferences).length) {
      try {
        frontendPreferencesPending = (await hydrateBackupFrontendPreferences()) === "deferred";
      } catch {
        throw new Error("Native settings were applied, but imported interface preferences could not be saved. They remain queued for retry when app storage is available.");
      }
    }
    const importedStreamAnalysis = result.frontendPreferences?.["burrata.stream-media-analysis-enabled.v1"];
    if (typeof importedStreamAnalysis === "boolean") {
      streamMediaAnalysisEnabled = importedStreamAnalysis;
      streamMediaAnalysisPreferenceReady = true;
    }
    if (selection.application || selection.preferenceKeys.length > 0 || selection.frontendPreferenceKeys.length > 0) {
      await refreshStreamMediaAnalysisRestorePolicy();
    }
    const refreshed = await call<Settings>("get_settings");
    settings = { ...refreshed, matchingLevel: refreshed.matchingLevel ?? "balanced", playbackStartupTimeoutSeconds: refreshed.playbackStartupTimeoutSeconds ?? 20 };
    return frontendPreferencesPending ? { frontendPreferencesPending: true } : undefined;
  }

  function preventFileDropNavigation(event: DragEvent) {
    const types = Array.from(event.dataTransfer?.types ?? []);
    const alreadyHandled = event.defaultPrevented;
    if (types.includes("Files") || types.includes("text/uri-list")) event.preventDefault();
    if (event.type !== "drop" || alreadyHandled) return;
    const files = Array.from(event.dataTransfer?.files ?? []);
    if (files.length === 1 && files[0].name.toLowerCase().endsWith(".burrata-backup")) {
      droppedBackupPreview = null;
      importChoice = "restore-backup";
      showImport = true;
      setNotice("Select the dropped backup in Restore Backup to review its contents.");
    }
  }

  function openPlaylistImport(){droppedBackupPreview=null;importTargetCollectionId=view==="collections"?collectionId:null;importChoice=null;showImport=true;void refreshBrowser().catch(()=>{});}
  function openDroppedBackupPreview(preview: BackupInspection) {
    droppedBackupPreview = preview;
    importChoice = "restore-backup";
  }
  function closeImportDialog() {
    nativeBackupDropRequest++;
    droppedBackupPreview = null;
    showImport = false;
  }
  function returnToImportChoices() {
    nativeBackupDropRequest++;
    droppedBackupPreview = null;
    importChoice = null;
  }
  onMount(() => {
    if (!capabilities().fileDrop) return;
    let disposed = false;
    let unlisten: (() => void) | undefined;
    void listen<NativeImportFileDrop>("import-file-drop", ({ payload }) => {
      if (!payload || payload.kind !== "backup" || typeof payload.token !== "string" || !payload.token) return;
      const request = ++nativeBackupDropRequest;
      void call<ConsumedImportDrop>("consume_import_drop", { token: payload.token }).then((result) => {
        if (disposed || request !== nativeBackupDropRequest) return;
        if (result.kind !== "backup") throw new Error("The dropped item did not contain a supported backup.");
        openDroppedBackupPreview(result.preview);
        showImport = true;
      }).catch((failure) => {
        if (!disposed && request === nativeBackupDropRequest) setNotice(`Could not inspect dropped backup: ${String(failure)}`);
      });
    }).then((stop) => {
      if (disposed) stop();
      else unlisten = stop;
    }).catch((failure) => {
      if (!disposed) setNotice(`Could not listen for dropped backups: ${String(failure)}`);
    });
    return () => {
      disposed = true;
      nativeBackupDropRequest++;
      unlisten?.();
    };
  });

  async function finishBrowserImport(imported:BrowserImportResult){
    await refreshBrowser();
    if(importTargetCollectionId){const target=importTargetCollectionId;const importedChart=await call<Chart>("load_browser_import",{id:imported.id});await appendPlaylistItems({collectionId:target,tracks:importedChart.tracks});collections=await call<Collection[]>("list_collections");closeImportDialog();importTargetCollectionId=null;await openPlaylist(target);}
    else await openBrowserImport(imported);
  }
  let localOccurrenceAnchor: number | null = null;
  let mergeDialogOpen = $state(false);
  function selectTrackRow(track:Track,event:MouseEvent,rowIndex = 0){
    if (view === "collections") {
      // One selection state on a playlist page: the occurrence selection that the list's checkboxes and the selection bar use.
      const absolute = (virtualized ? startRow : 0) + rowIndex;
      const key = localOccurrenceRows[absolute]?.key;
      if (!key) { select(track); return; }
      if (event.shiftKey && localOccurrenceAnchor !== null) {
        const from = Math.min(localOccurrenceAnchor, absolute), to = Math.max(localOccurrenceAnchor, absolute);
        selectedLocalOccurrences = [...new Set([...selectedLocalOccurrences, ...localOccurrenceRows.slice(from, to + 1).map(row => row.key)])];
        localPlaylistSelectionMode = true;
      } else if (event.ctrlKey || event.metaKey || localPlaylistSelectionMode) {
        toggleLocalOccurrence(absolute, !selectedLocalOccurrences.includes(key));
        localOccurrenceAnchor = absolute; localPlaylistSelectionMode = true;
      } else { localOccurrenceAnchor = absolute; select(track); }
      selected = track; return;
    }
    if(event.shiftKey || event.ctrlKey || event.metaKey){
      batchSelectionMode = true;
      const at=sorted.findIndex(t=>t.id===track.id);const anchor=sorted.findIndex(t=>t.id===(selectionAnchorId??selected?.id));
      if(event.shiftKey&&anchor>=0&&at>=0){checked=[...new Set([...checked,...sorted.slice(Math.min(at,anchor),Math.max(at,anchor)+1).map(t=>t.id)])];}
      else {checked=checked.includes(track.id)?checked.filter(id=>id!==track.id):[...checked,track.id];selectionAnchorId=track.id;}
      selected=track;mergeConfirmed=false;return;
    }
    if (batchSelectionMode) { checked = checked.includes(track.id) ? checked.filter(id => id !== track.id) : [...checked, track.id]; selectionAnchorId = track.id; selected = track; return; }
    selectionAnchorId=track.id;if(checked.length){checked=[track.id];selected=track;return;}select(track);
  }
  async function handleSelectionAction(action: "playlist" | "download" | "like" | "remove" | "play" | "next" | "queue" | "merge", picked: Track[]) {
    if (!picked.length) return;
    if (action === "playlist") return addTracksToPlaylist(picked);
    if (action === "download") { await queueSelected(picked, undefined, undefined, currentSavedPlaylistContext()); return; }
    if (action === "play") { await startPreview(picked[0]!, false, false, picked, 0); return; }
    if (action === "next") { queueArtistTracks(picked, "next"); return; }
    if (action === "queue") { queueArtistTracks(picked, "append"); return; }
    if (action === "merge") { checked = [...new Set(picked.map(item => item.id))]; mergeConfirmed = false; mergeDialogOpen = true; return; }
    if (action === "remove") { await removePlaylistOccurrenceKeys(selectedLocalOccurrences); return; }
    await likeTracks(picked);
  }
  let playlistFoldMenu = $state<DOMRect | null>(null);
  let playlistsPageEl = $state<HTMLElement | null>(null);
  function openPlaylistFoldMenu(rect: DOMRect) { playlistFoldMenu = rect; }
  function cancelListSelection() {
    if (view === "collections") { selectedLocalOccurrences = []; localPlaylistSelectionMode = false; localOccurrenceAnchor = null; }
    else { checked = []; batchSelectionMode = false; mergeConfirmed = false; }
  }
  const playingRadioStationId = $derived.by(() => {
    if (!liveRadioPlayback || !playingTrack) return "";
    const provenance = playingTrack.provenance as {stationId?:string;radioStationId?:string} | undefined;
    return provenance?.radioStationId || provenance?.stationId || playingTrack.providerId || "";
  });
  const playingRadioStation = $derived(radioStations.find(station => station.id === playingRadioStationId) ?? null);
  // Full-screen radio: a larger station image while no song artwork is known.
  let radioLargeArtwork = $state<{ stationId: string; url: string | null } | null>(null);
  $effect(() => {
    const station = playingRadioStation;
    // Resolved whenever a station plays: full screen uses it as the cover and the
    // mini player falls back to it when the listed favicon fails.
    if (!station) return;
    if (untrack(() => radioLargeArtwork?.stationId === station.id)) return;
    const stationId = station.id;
    radioLargeArtwork = { stationId, url: null };
    // A larger image when the station has one, else its regular logo (both resolved by the host, so a
    // plain-http logo still shows); the player draws a placeholder only when neither exists.
    void call<string | null>("resolve_radio_station_artwork_large", { stationId })
      .then(url => (typeof url === "string" && url.startsWith("data:image/") ? url : resolveStationLogo(stationId)))
      .catch(() => resolveStationLogo(stationId))
      .then(url => {
        if (radioLargeArtwork?.stationId === stationId) radioLargeArtwork = { stationId, url: typeof url === "string" && url.startsWith("data:image/") ? url : null };
      }).catch(() => {});
  });
  const radioStationCover = $derived(playingRadioStation && radioLargeArtwork?.stationId === playingRadioStation.id && !currentRadioSong?.artworkUrl && !activeDetectedArtwork
    && !((playingTrack?.provenance as { radioMetadata?: { artworkUrl?: string | null } } | undefined)?.radioMetadata?.artworkUrl)
    ? radioCover({ stationLogo: radioLargeArtwork.url }) : null);
  const coverTintUrl = $derived(highResArtworkSources([radioStationCover, artworkDisplayUrls[playingTrack?.artworkUrl ?? ""], playingTrack?.artworkUrl, playingFallbackCover]).find(Boolean) ?? null);
  const playingRadioStationName = $derived.by(() => {
    if (!liveRadioPlayback) return "";
    const provenance = playingTrack?.provenance as {radioStationName?:string} | undefined;
    return playingRadioStation?.name || provenance?.radioStationName || nativeSnapshot?.radioNowPlaying?.stationName || "Radio";
  });
  function radioStationTrack(station: RadioStation): Track {
    return {
      id: `radio:${station.id}`,
      provider: "radio",
      providerId: station.id,
      title: station.name,
      artist: station.provider === "radio_paradise" ? "Radio Paradise" : "Internet radio",
      artworkUrl: directStationLogo(station.faviconUrl) || undefined,
      sourceUrl: station.homepageUrl ?? station.sourceUrl,
      favorite: false,
      provenance: { stationId: station.id, radioStreamUrl: station.streamUrl, sourceKind: "radio" },
    };
  }
  function openRadioStation(station: RadioStation) {
    showAddRadio = false;
    selectedRadioStationId = station.id;
    void navigate("radio");
  }
  function selectRadioStation(station: RadioStation) {
    openRadioStation(station);
    if (settings.playRadioOnClick && playingRadioStationId !== station.id) playRadioStation(station);
  }
  function playRadioStation(station: RadioStation) {
    showAddRadio = false;
    selectedRadioStationId = station.id;
    const track = radioStationTrack(station);
    void startPreview(track, false, false, [track], 0);
  }
  async function createCollection() {
    if (!newCollection.trim()) return;
    const startingView = view, startingContext = activeContext;
    await run(async () => {
      const c = await call<Collection>("create_collection", {
        name: newCollection.trim(),
      });
      collections = [...collections, c];
      newCollection = "";
      if (view === startingView && activeContext === startingContext) collectionId = c.id;
      if (startingView === "collections" && view === startingView && activeContext === startingContext) {
        activeContext = contextKey();
        tracks = [];
        localPageTotal = 0;
        selected = null;
        checked = [];
        contexts.set(activeContext, { tracks, selected: null, filter, sort, descending, scroll: 0 });
      }
    });
  }
  async function createAndAddPlaylist() {
    const toAdd = checked.length ? tracks.filter((track) => checked.includes(track.id)) : selected ? [selected] : [];
    if (!newCollection.trim() || !toAdd.length) return;
    const startingView = view, startingContext = activeContext;
    await run(async () => {
      const created = await call<Collection>("create_collection", { name: newCollection.trim() });
      await appendPlaylistItems( { collectionId: created.id, tracks: toAdd });
      collections = await call<Collection[]>("list_collections");
      newCollection = "";
      const stillCurrent = view === startingView && activeContext === startingContext;
      if (stillCurrent) {
        collectionId = created.id;
        checked = [];
        setNotice(`Created ${created.name} and added ${toAdd.length} recording${toAdd.length === 1 ? "" : "s"}.`);
      }
      if (startingView === "collections" && stillCurrent) {
        activeContext = contextKey();
        tracks = [];
        localPageTotal = 0;
        selected = null;
        contexts.set(activeContext, { tracks, selected, filter, sort, descending, scroll: 0 });
      }
    });
  }

  function selectedPlaylistIndex() {
    if (!selected) return -1;
    const position = playlistPosition(selected);
    return position == null ? -1 : position - 1;
  }
  let playlistReordering = $state(false);
  async function moveSelectedPlaylistEntry(direction: number) {
    const from = selectedPlaylistIndex();
    await movePlaylistEntry(from, from + direction);
  }
  async function movePlaylistEntry(from: number, to: number) {
    if (playlistReordering || localPageLoading || view !== "collections" || !collectionId) throw new Error("Playlist order could not be changed in the current view.");
    if (!Number.isInteger(from) || !Number.isInteger(to) || from < 0 || to < 0 || from === to || to >= playlistMoveLimit) throw new Error("Playlist move is outside the saved playlist order.");
    const targetId = collectionId, targetContext = activeContext, movedTrack = selected;
    playlistReordering = true;
    try {
      const editedId = await call<string>("move_playlist_entry", { collectionId: targetId, from, to });
      collections = await call<Collection[]>("list_collections");
      if (view !== "collections" || collectionId !== targetId || activeContext !== targetContext) throw new Error("Playlist changed before the new order could be shown.");
      if (editedId && editedId !== targetId) {
        collectionId = editedId; activeContext = contextKey(); tracks = []; localPageTotal = 0;
        setNotice("Created a local playlist copy with the new order.");
      }
      selectedLocalOccurrences = [];
      if (movedTrack && selected === movedTrack) {
        const selectedPosition = playlistPosition(movedTrack);
        if (selectedPosition != null) {
          const old = selectedPosition - 1;
          const next = old === from ? to : from < old && to >= old ? old - 1 : from > old && to <= old ? old + 1 : old;
          selected = {...movedTrack,provenance:{...(movedTrack.provenance as Record<string,unknown> ?? {}),playlistPosition:next+1}};
        }
      }
      requestLocalPrefixRefresh(undefined, true);
    } catch (failure) {
      error = String(failure);
      throw failure;
    } finally { playlistReordering = false; }
  }
  let lastDownloadsPageCheckAt = -Infinity;
  let downloadsPageCheckRunning = false;

  function downloadsWindowVisible() {
    return document.visibilityState !== "hidden";
  }

  async function recheckVisibleDownloads() {
    if (!supports("check_downloads_page") || !desktop() || !downloadsWindowVisible() || view !== "collections"
        || collectionId !== DOWNLOADS_PLAYLIST_ID || localPageLoading || downloadsPageCheckRunning) return;
    const now = performance.now();
    if (now - lastDownloadsPageCheckAt < 30_000) return;
    const ids = [...new Set(visibleTracks.slice(0, 200).map(track => track.id))];
    if (!ids.length) return;
    lastDownloadsPageCheckAt = now;
    downloadsPageCheckRunning = true;
    const request = localPageRequest;
    try {
      const values = await call<DownloadsPresence[]>("check_downloads_page", { trackIds: ids });
      if (!Array.isArray(values) || request !== localPageRequest || view !== "collections"
          || collectionId !== DOWNLOADS_PLAYLIST_ID || !downloadsWindowVisible()) return;
      const byId = new Map(values.map(value => [value.trackId, value]));
      let changed = false;
      const updated = tracks.map(track => {
        const availability = byId.get(track.id);
        if (!availability || (track.localAvailability === availability.localAvailability
            && track.assetId === availability.assetId && (track.localPath ?? null) === availability.localPath)) return track;
        changed = true;
        const { trackId: _id, ...fields } = availability;
        return { ...track, ...fields };
      });
      if (changed) tracks = updated;
    } catch {
      // A background check can fail on a disconnected filesystem. Keep the last known page.
    } finally {
      downloadsPageCheckRunning = false;
    }
  }

  async function removeMissingDownloads(trackId?: string) {
    const context = activeContext;
    await run(async () => {
      const removed = await call<number>("remove_missing_downloads", { trackId: trackId ?? null });
      await refreshCollections();
      if (activeContext === context && collectionId === DOWNLOADS_PLAYLIST_ID) {
        requestLocalPrefixRefresh(undefined, true);
      }
      setNotice(removed === 0 ? "No confirmed missing downloads were removed."
        : `Removed ${removed} missing ${removed === 1 ? "recording" : "recordings"} from Downloads.`);
    });
  }

  let downloadsRedownloadConfirmation = $state<{ context: string; items: Track[] } | null>(null);

  async function previewAbsentDownloads() {
    const context = activeContext;
    downloadsRedownloadConfirmation = null;
    await run(async () => {
      const saved = await call<Track[]>("list_tracks", { view: "collections", collectionId: DOWNLOADS_PLAYLIST_ID });
      if (activeContext !== context || collectionId !== DOWNLOADS_PLAYLIST_ID) return;
      const items = [...new Map(saved.filter(track => track.localAvailability === "missing")
        .map(track => [track.id, track])).values()];
      if (!items.length) {
        setNotice("No missing registered files in this playlist.");
        return;
      }
      downloadsRedownloadConfirmation = { context, items };
    });
  }

  async function confirmAbsentDownloads() {
    const pending = downloadsRedownloadConfirmation;
    downloadsRedownloadConfirmation = null;
    if (!pending || pending.context !== activeContext || collectionId !== DOWNLOADS_PLAYLIST_ID) return;
    await queueSelected(pending.items, undefined, undefined, savedPlaylistContext(DOWNLOADS_PLAYLIST_ID));
  }

  async function removeHistoryEntry(index: number) {
    const item = displayedHistoryItems[index];
    if (!item) return;
    await run(async () => {
      await call("remove_playback_history_entry", { sessionId: item.sessionId });
      historyItems = historyItems.filter(row => row.sessionId !== item.sessionId);
      historyTotal = Math.max(0, historyTotal - 1);
      setNotice("Removed from history.");
    });
  }
  /** Removes only the clicked playlist entry: the n-th copy of the recording, not every copy. */
  async function removePlaylistEntryAt(track: Track, absoluteIndex: number) {
    if (view !== "collections" || !collectionId) return;
    // The Downloads playlist is virtual and lists each file once, so removing the recording is exactly one entry.
    if (collectionId === DOWNLOADS_PLAYLIST_ID) { await removePlaylistRecordingOccurrences(track); return; }
    const row = localOccurrenceRows[absoluteIndex];
    const ordinal = row && row.track.id === track.id ? row.ordinal : null;
    // Never widen to every copy of the recording when this exact entry cannot be resolved.
    if (ordinal === null) { setNotice("Could not tell which entry to remove. Nothing was removed; reload the playlist and try again."); return; }
    const targetId = collectionId, targetContext = activeContext;
    await run(async () => {
      const result = await call<{ playlistId: string; removed: unknown[] }>("remove_playlist_entries", { playlistId: targetId, entries: [{ trackId: track.id, ordinal }] });
      collections = await call<Collection[]>("list_collections");
      const stillCurrent = view === "collections" && collectionId === targetId && activeContext === targetContext;
      if (stillCurrent && result.playlistId !== targetId) {
        collectionId = result.playlistId;
        activeContext = contextKey();
        tracks = [];
        localPageTotal = 0;
      } else if (stillCurrent) requestLocalPrefixRefresh(undefined, true);
      if (stillCurrent) selectedLocalOccurrences = [];
      setNotice(result.removed.length ? "Removed from the playlist." : "That entry was already gone.");
    });
  }
  /** Removes exactly the selected playlist entries (by occurrence key), leaving other copies of the same recording. */
  async function removePlaylistOccurrenceKeys(keys: string[]) {
    if (view !== "collections" || !collectionId || !keys.length) return;
    const byKey = new Map(localOccurrenceRows.map(row => [row.key, row]));
    const entries = keys.flatMap(key => { const row = byKey.get(key); return row && row.ordinal !== null ? [{ trackId: row.track.id, ordinal: row.ordinal }] : []; });
    if (entries.length !== keys.length) { setNotice("Could not tell which entries to remove. Nothing was removed; reload the playlist and try again."); return; }
    if (collectionId === DOWNLOADS_PLAYLIST_ID) {
      const picked = localOccurrenceRows.filter(row => keys.includes(row.key)).map(row => row.track);
      for (const track of [...new Map(picked.map(item => [item.id, item])).values()]) await removePlaylistRecordingOccurrences(track);
      return;
    }
    // Highest ordinal first: removing a later copy never shifts the ordinal of an earlier copy in a following chunk.
    entries.sort((a, b) => b.ordinal - a.ordinal);
    const targetId = collectionId, targetContext = activeContext;
    await run(async () => {
      let currentId = targetId, removed = 0;
      for (let at = 0; at < entries.length; at += 500) {
        const result = await call<{ playlistId: string; removed: unknown[] }>("remove_playlist_entries", { playlistId: currentId, entries: entries.slice(at, at + 500) });
        removed += result.removed.length;
        currentId = result.playlistId;
      }
      collections = await call<Collection[]>("list_collections");
      const stillCurrent = view === "collections" && collectionId === targetId && activeContext === targetContext;
      if (stillCurrent && currentId !== targetId) { collectionId = currentId; activeContext = contextKey(); tracks = []; localPageTotal = 0; }
      else if (stillCurrent) requestLocalPrefixRefresh(undefined, true);
      if (stillCurrent) { selectedLocalOccurrences = []; localPlaylistSelectionMode = false; }
      setNotice(removed ? `Removed ${removed} ${removed === 1 ? "entry" : "entries"} from the playlist.` : "Those entries were already gone.");
    });
  }
  async function removePlaylistRecordingOccurrences(track: Track) {
    if (view !== "collections" || !collectionId) return;
    if (collectionId === DOWNLOADS_PLAYLIST_ID && track.localAvailability === "missing") {
      await removeMissingDownloads(track.id);
      return;
    }
    const targetId = collectionId, targetContext = activeContext;
    await run(async () => {
      const editedId = await call<string | null>("remove_from_collection", { collectionId: targetId, trackIds: [track.id] }) || targetId;
      collections = await call<Collection[]>("list_collections");
      const stillCurrent = view === "collections" && collectionId === targetId && activeContext === targetContext;
      if (stillCurrent && editedId !== targetId) {
        collectionId = editedId;
        activeContext = contextKey();
        tracks = [];
        localPageTotal = 0;
      } else if (stillCurrent) requestLocalPrefixRefresh(undefined, true);
      if (stillCurrent) {
        checked = checked.filter(id => id !== track.id);
        if (selected?.id === track.id) selected = null;
      }
      setNotice("Removed all occurrences of this recording from the playlist.");
    });
  }
  async function redownloadLegacyChapters() {
    if (!legacyChapterPlaylist || !collectionId) return;
    const target = collectionId;
    await run(async () => {
      const receipt = await call<{ queuedChapters: number; skipped: number; issues: string[] }>(
        "redownload_legacy_chapters", { collectionId: target },
      );
      if (!receipt.queuedChapters && !receipt.skipped) {
        setNotice("No missing chapters in this playlist.");
        return;
      }
      const skip = receipt.skipped ? ` ${receipt.skipped} skipped.` : "";
      const issue = receipt.issues[0] ? ` ${receipt.issues[0]}` : "";
      setNotice(`Queued ${receipt.queuedChapters} ${receipt.queuedChapters === 1 ? "chapter" : "chapters"}.${skip}${issue}`);
      if (receipt.queuedChapters) await refreshJobs();
    });
  }

  async function deletePlaylist(target = currentCollection) {
    if (!target) return;
    await run(async () => {
      await call("delete_collection", { collectionId: target.id });
      deletedPlaylist = target;
      collections = await call<Collection[]>("list_collections");
      browserImports = await call<typeof browserImports>("list_browser_imports");
      if ((view === "collections" || view === "charts") && collectionId === target.id) await navigate("library");

    });
  }
  async function undoDeletePlaylist(target = deletedPlaylist) {
    if (!target) return;
    await run(async () => {
      await call("restore_collection", { collectionId: target.id });
      collections = await call<Collection[]>("list_collections");
      browserImports = await call<typeof browserImports>("list_browser_imports");
      deletedPlaylist = null;
      deletedCollections = null;
      await openPlaylist(target.id);
      setNotice("Playlist restored.");
    });
  }
  async function removeSelectedFromPlaylist() {
    if (view !== "collections" || !collectionId || !checked.length) return;
    const targetId = collectionId, targetContext = activeContext, targetTrackIds = [...checked];
    await run(async () => {
      const editedId = await call<string | null>("remove_from_collection", { collectionId: targetId, trackIds: targetTrackIds }) || targetId;
      collections = await call<Collection[]>("list_collections");
      if (view === "collections" && collectionId === targetId && activeContext === targetContext) {
        if (editedId !== targetId) {
          collectionId = editedId;
          activeContext = contextKey();
          tracks = [];
          localPageTotal = 0;
        } else requestLocalPrefixRefresh(undefined, true);
        checked = [];
        selected = null;
      }
      setNotice("Removed selected recordings from this playlist.");
    });
  }
  async function addSelected() {
    if ((!selected && !checked.length) || !collectionId) return;
    await run(async () => {
      await appendPlaylistItems( {
        collectionId,
        tracks: checked.length
          ? tracks.filter((t) => checked.includes(t.id))
          : [selected!],
      });
      collections = await call<Collection[]>("list_collections");
      setNotice("Track added to playlist.");
    });
  }

  async function applySourceImport(incoming: Track[], options: { destinationId: string; newPlaylistName: string; folderPath: string; sectionName: string; duplicatePolicy: "keep" | "skip-repeated"; localAssetsImported?: boolean }) {
    const targetId = importTargetCollectionId ?? options.destinationId;
    let target = targetId;
    if (!target) {
      const name = options.newPlaylistName.trim();
      if (!name) throw new Error("Choose a destination playlist or enter a new playlist name.");
      const created = await call<Collection>("create_collection", { name });
      target = created.id;
    }
    const isUniqueTarget = target === "favorites" || target === "history" || target === DOWNLOADS_PLAYLIST_ID || target === playlistPreferences.favoritesPlaylistId;
    if (isUniqueTarget && (options.folderPath.trim() || options.sectionName.trim())) throw new Error("Folders and sections can only be applied to regular playlists.");
    const sourceTracks = options.duplicatePolicy === "skip-repeated"
      ? incoming.filter((track, index) => incoming.findIndex(candidate => candidate.id === track.id) === index)
      : incoming;
    const imported = sourceTracks.map(track => track.provider === "local" && track.localPath ? track : null);
    const prepared: Track[] = [];
    for (let index = 0; index < sourceTracks.length; index++) {
      const track = sourceTracks[index];
      if (imported[index] && !options.localAssetsImported) prepared.push(await call<Track>("import_local_file", { path: track.localPath! }));
      else prepared.push(track);
    }
    const previousCount = collections.find(item => item.id === target)?.trackCount ?? 0;
    await call(isUniqueTarget || options.duplicatePolicy === "skip-repeated" ? "add_to_collection" : "append_playlist_entries", { collectionId: target, tracks: prepared });
    collections = await call<Collection[]>("list_collections");
    const placedCount = options.duplicatePolicy === "skip-repeated"
      ? Math.max(0, (collections.find(item => item.id === target)?.trackCount ?? previousCount) - previousCount)
      : prepared.length;
    if (options.folderPath.trim() || options.sectionName.trim()) {
      await call("place_imported_playlist_items", { collectionId: target, folderPath: options.folderPath, sectionName: options.sectionName, occurrenceCount: placedCount });
    }
    await refreshFavorites();
    setNotice(`Applied ${prepared.length} tracks to ${collections.find(item => item.id === target)?.name ?? "playlist"}.`);
    closeImportDialog(); importChoice = null; importTargetCollectionId = null;
  }

  function isCandidatePreviewCurrent(candidate: Candidate, track: Track | null): boolean {
    return Boolean(track && nativeSnapshot?.trackId === track.id &&
      nativeSnapshot.candidate?.provider === candidate.provider && nativeSnapshot.candidate.id === candidate.id &&
      ["resolving", "buffering", "playing", "paused"].includes(nativeSnapshot.status));
  }
  async function previewCandidate(candidate: Candidate, track: Track | null = selected) {
    if (!track) return;
    cancelPendingArtistPlayback();
    clearTimeout(autoTimer);
    setAutomationPlaybackOwner(null);
    if (isCandidatePreviewCurrent(candidate, track)) {
      await nativeCommand({action: nativeSnapshot?.status === "paused" ? "resume" : "pause"});
      return;
    }
    await run(() => nativeBridge.command({action:"play",tracks:[track],index:0,candidate,candidateOnly:true,...playbackOperationTrace()}));
  }
  async function closePreview(preserveQueuedOwner=false) {

    if(preserveQueuedOwner && queuedOwnerForResume())reportQueuedPlaybackPhase("paused");else setAutomationPlaybackOwner(null);
    nextPreviewRequest();
     playbackLoadSequence++; playbackRunGeneration++; queueRadio.cancel(); pendingPlaybackTrack=null; bufferingAudio=false; await nativeCommand({action:"stop"}); return;

  }
  let browserRefreshInFlight: Promise<void> | null = null;
  function refreshBrowser(): Promise<void> {
    if (browserRefreshInFlight) return browserRefreshInFlight;
    browserRefreshInFlight = (async () => {
      try {
        // The browser companion pairs with the desktop app; a server client only lists the imports.
        const [status, imports] = await Promise.all([
          supports("get_browser_status") ? call<BrowserStatus>("get_browser_status") : Promise.resolve(browserStatus), call<BrowserImportResult[]>("list_browser_imports"),
        ]);
        browserStatus = status; browserImports = imports;
      } finally { browserRefreshInFlight = null; }
    })();
    return browserRefreshInFlight;
  }
  async function openBrowserImport(result: BrowserImportResult, revealImportDetails = false, recordRoute = true) {
    if (recordRoute) rememberRoute();
    const request = ++navigationRequest;
    const loaded = await call<Chart>("load_browser_import", { id: result.id });
    if (request !== navigationRequest) return;
    if(!collections.some(item=>item.id===result.collectionId))collections=await call<Collection[]>("list_collections");
    if (request !== navigationRequest) return;
    contexts.set(activeContext, {
      tracks,
      selected,
      filter,
      sort,
      descending,
      scroll: table?.scrollTop ?? 0,
    });
    selectionRequest++; clearTimeout(autoTimer);
    view = "charts"; activeContext = contextKey(); chart = loaded; tracks = loaded.tracks; selected = null;
    checked = []; candidates = []; memberships = []; filter = ""; sort = "rank"; descending = false;
    contexts.set(activeContext, { tracks, selected: null, filter, sort, descending, scroll: 0 });
    if (result.kind === "chart" && ["beatport", "traxsource"].includes(result.provider.toLowerCase())) {
      provider = result.provider.toLowerCase();
      genreUrl = loaded.sourceUrl;
      void loadGenres(false);
    } else if (!genres.length) {
      void loadGenres();
    }
    activeBrowserImport = result; importDateFilter = result.id; collectionId = result.collectionId; showImport = revealImportDetails;
    setNotice(revealImportDetails ? `${result.title}: ${result.capturedCount} tracks imported${result.complete ? "." : " (partial capture)."}` : "");
  }
  async function copyCurrentImport() {
    if (!activeBrowserImport) return;
    const date = importDateFilter === "all" ? "all dates" : new Date(activeBrowserImport.fetchedAt).toLocaleDateString();
    const copy = await call<Collection>("create_collection", { name: `${activeBrowserImport.title} (${date})`.slice(0, 160) });
    await appendPlaylistItems( { collectionId: copy.id, tracks });
    collections = await call<Collection[]>("list_collections"); await openPlaylist(copy.id);
  }
  async function copyFavoritesPlaylist() {
    await run(async () => {
      const tracks = await call<Track[]>("list_tracks", { view: "favorites" });
      const name = namedCollections.find(item => item.id === playlistPreferences.favoritesPlaylistId)?.name ?? sidebarLayout.names?.favorites ?? "Liked Songs";
      const copy = await call<Collection>("create_collection", { name: `${name} (Copy)`.slice(0, 160) });
      await appendPlaylistItems({ collectionId: copy.id, tracks });
      collections = await call<Collection[]>("list_collections");
      await openPlaylist(copy.id);
      setNotice(`Made an editable copy of ${name}.`);
    });
  }
  async function refreshLinkedPlaylist(id: string) {
    const binding = remotePlaylistBindings.find(binding => binding.collectionId === id || binding.sourceCollectionId === id);
    if (!binding) return;
    await run(async () => {
      await call("refresh_remote_playlist_binding", { bindingId: binding.bindingId });
      await refreshRemotePlaylistBindings();
      await refreshCollections();
      if (collectionId === binding.collectionId || collectionId === binding.sourceCollectionId) await openPlaylist(binding.collectionId);
      setNotice("Playlist refreshed. Local edits are preserved.");
    });
  }
  function openCurrentPlaylistMenu(event: MouseEvent) {
    const collection = view === "collections" ? currentCollection : (activeBrowserImport ? { id: activeBrowserImport.collectionId, name: playlistTitle(activeBrowserImport.title, activeBrowserImport.provider), trackCount: tracks.length } : chart ? { id: chart.id, name: chart.title, trackCount: tracks.length } : null);
    if (!collection) return;
    const rect = (event.currentTarget as HTMLElement).getBoundingClientRect();
    playlistActions = { collection, anchor: { x: rect.right - 260, y: rect.bottom + 4 } };
  }
  function playlistMirrorCollections(): Collection[] {
    const byId = new Map(collections.map((collection) => [collection.id, collection]));
    byId.set("favorites", { id: "favorites", name: "Liked Songs", trackCount: favoriteTrackIds.length });
    byId.set("history", { id: "history", name: "Listening history", trackCount: 0 });
    return [...byId.values()];
  }
  async function showAllImportDates() {
    if (!activeBrowserImport) return;
    const sourceUrl = activeBrowserImport.sourceUrl, request = ++navigationRequest;
    const versions = browserImports.filter((item) => item.sourceUrl === sourceUrl);
    const captures = await Promise.all(versions.map((item) => call<Chart>("load_browser_import", { id: item.id })));
    if (request !== navigationRequest || activeBrowserImport?.sourceUrl !== sourceUrl) return;
    const recordings = new Map<string, Track>();
    for (const capture of captures) for (const track of capture.tracks) {
      const previous = recordings.get(track.id);
      const dates = previous ? ((previous.provenance as Record<string, unknown>).importDates as string[]) : [];
      recordings.set(track.id, { ...(previous ?? track), provenance: { ...((previous ?? track).provenance as Record<string, unknown>), importDates: [...new Set([...dates, capture.fetchedAt])] } });
    }
    tracks = [...recordings.values()]; selected = null; checked = []; importDateFilter = "all";
    setNotice(""); filter = "";
  }
  async function requestBrowserImport(allowCompanion = true) {
    await run(async () => {
      const url=browserUrl.trim();browserRequest="direct";browserMessage="Reading the public source…";
      if (!importTargetCollectionId) { urlImportDestinationId="";urlImportNewPlaylistName="";urlImportFolderPath="";urlImportSectionName="";urlImportDuplicatePolicy="keep"; }
      try {
        const preview=await call<CollectionImportPreview>("preview_collection_import",{url});
        if (!allowCompanion && (!showImport || importChoice !== "import-url" || browserUrl.trim() !== url)) {
          browserRequest="";
          browserMessage="";
          return;
        }
        collectionImportPreview=preview;
        showImport=true;
        browserRequest="";browserMessage="Import preview ready. Review the changes below.";
      }catch(failure){
        browserRequest="";
        const reason=String(failure);
        if (!allowCompanion) {
          browserMessage=reason;
          return;
        }
        try {
          browserRequest=await call<string>("request_browser_import",{url});
          browserMessage = `Direct import unavailable. ${reason} Sent to the connected browser. Use the companion to capture the latest tracklist.`;
        } catch (companionError) {
          browserMessage = String(companionError);
        }
        await refreshBrowser();
      }
    });
  }
  async function applyCollectionImportPreview() {
    if (!collectionImportPreview) return;
    const previewId=collectionImportPreview.previewId;
    await run(async()=>{
      const contextualTarget = importTargetCollectionId;
      let destinationId = contextualTarget ?? urlImportDestinationId;
      const wantsPlacement = Boolean(urlImportFolderPath.trim() || urlImportSectionName.trim());
      if (!contextualTarget && !destinationId && urlImportNewPlaylistName.trim()) {
        destinationId = (await call<Collection>("create_collection", { name: urlImportNewPlaylistName.trim() })).id;
      }
      if (!contextualTarget && wantsPlacement && !destinationId) throw new Error("Choose a destination playlist or name a new playlist before applying folder or section placement.");
      const args: Record<string, unknown> = { previewId };
      if (!contextualTarget && destinationId) {
        args.destinationCollectionId = destinationId;
        args.duplicatePolicy = urlImportDuplicatePolicy;
        args.folderPath = urlImportFolderPath;
        args.sectionName = urlImportSectionName;
      }
      const result=await call<BrowserImportResult>("apply_collection_import",args);
      collectionImportPreview=null;
      await finishBrowserImport(result);
      if (!contextualTarget && destinationId) await openPlaylist(destinationId);
    });
  }
  async function retryFailedImport() {
    if (!activeBrowserImport) return;
    await run(async()=>{collectionImportPreview=await call<CollectionImportPreview>("retry_import_failures",{importId:activeBrowserImport!.id});});
  }

  async function chooseMusicDirectory() {
    await run(async () => {
      const directory = await call<string | null>("choose_music_directory");
      if (!directory) return;
      settings = { ...settings, musicDirectory: directory };
      persistedMusicDirectory = directory;
      setNotice("Music folder saved.");
    });
  }
  async function savePlaybackDiagnosticsEnabled(enabled: boolean) {
    if (!enabled && settings.playbackDiagnosticsEnabled) {
      const context = false;

    }
    await call("set_playback_diagnostics_enabled", {enabled});
    settings = {...settings, playbackDiagnosticsEnabled:enabled};

  }

  let settingsSaveQueue: Promise<unknown> = Promise.resolve();
  async function resetApplicationSettings() {
    await settingsSaveQueue;
    return call<Settings>("reset_application_settings");
  }
  function applyApplicationSettingsReset(reset: Settings) {
    settings = reset;
    persistedMusicDirectory = reset.musicDirectory;
    invalidateLegacyArtistAssets();
  }
  // Spotify lookups report rate limits as "RATE_LIMITED: … Try again in N seconds. (phase=…, HTTP 429)".
  function friendlySpotifyError(failure: unknown): string {
    const message = failure instanceof Error ? failure.message : String(failure);
    if (/RATE_LIMITED|HTTP 429/.test(message)) {
      const seconds = message.match(/(\d+)\s*seconds?/)?.[1];
      return seconds ? `Spotify is busy; try again in about ${seconds} seconds.` : "Spotify is busy; try again shortly.";
    }
    return message;
  }
  async function setHideLibraryDuplicates(hide: boolean) {
    settings = { ...settings, hideLibraryDuplicates: hide };
    try {
      const fresh = await call<Settings>("get_settings");
      await call("save_settings", { settings: { ...fresh, hideLibraryDuplicates: hide } });
      await loadLocalPage(false);
    } catch (failure) {
      settings = { ...settings, hideLibraryDuplicates: !hide };
      error = String(failure);
    }
  }
  async function saveSettingsFields(keys: (keyof Settings)[], message: string) {
    const changes = Object.fromEntries(keys.map(key=>[key,settings[key]]));
    // Capture each edit now, but read persisted settings only after earlier saves.
    // Rapid edits must not overwrite one another with a stale full-settings copy.
    const save = settingsSaveQueue.then(() => run(async()=>{
      const fresh = await call<Settings>("get_settings");
      await call("save_settings",{settings:{...fresh,...changes}});
      if (keys.includes("matchingLevel") || keys.includes("flexibleMatching")) invalidateLegacyArtistAssets();
      if(keys.includes("musicDirectory")) persistedMusicDirectory=changes.musicDirectory as string;
      if(keys.includes("playlistDirectories") || keys.includes("playlistFolderId")) void syncMirrors();
      if(keys.includes("playlistMirroringEnabled") && changes.playlistMirroringEnabled !== false) void syncMirrors();
      if (keys.includes("djXmlTargetMusicRoot") || keys.includes("musicDirectory")) void syncMirrors();
      setNotice(message);
    }));
    settingsSaveQueue = save.catch(() => {});
    await save;
  }
  async function saveAutotagSettings() {
    await run(async () => { autotagSettings = await call("save_autotag_settings", { enabled: autotagSettings.enabled, shazamFallback: autotagSettings.shazamFallback }); });
  }
  async function openSettingsCategory(category: SettingsCategory, targetId?: string) {
    // On a phone, a settings category is a page of its own: Back returns to the Settings list.
    if (phone && view === "settings" && settingsHome && !restoringRoute && pageHistoryInstalled) rememberRoute();
    settingsCategory = category;
    settingsHome = false;
    if (category === "connections") connectionsVisited = true;
    if (!targetId) return;
    await tick();
    if (view !== "settings" || settingsCategory !== category) return;
    const target = document.getElementById(targetId);
    if (!target?.closest(".settings")) { setNotice("That setting is not available here right now. It may depend on another option or on this screen size."); return; }
    for (let group = target.closest("details"); group; group = group.parentElement?.closest("details") ?? null) {
      group.open = true;
    }
    // A collapsed section opens when a search result targets it directly.
    const ownDetails = target instanceof HTMLDetailsElement ? target : target.querySelector<HTMLDetailsElement>(":scope > details");
    if (ownDetails) ownDetails.open = true;
    const focus = target.closest("summary") ?? (ownDetails?.querySelector("summary") ?? target);
    if (focus.tabIndex < 0) focus.tabIndex = -1;
    focus.focus({ preventScroll: true });
    target.scrollIntoView({ block: "center" });
  }

  function configureAcoustId() {
    return openSettingsCategory("connections", "acoustid-connection");
  }

  function saveMusicDirectory() {
    const directory = settings.musicDirectory.trim();
    if (directory === persistedMusicDirectory.trim()) return;
    settings.musicDirectory = directory;
    void saveSettingsFields(["musicDirectory"], "Music folder saved.");
  }
  function initializeAppLifecycle(): () => void {
    startupMark("lifecycle.begin");
    let disposed = false;
    // Restore local playback state first, then start native playback restore
    // before any other startup reads: it is the only IPC the shell waits on.
    const restored = loadPlaybackQueue(backupStartupReadStorage);
    if (restored) { playbackQueue.restore(restored.snapshot()); repeatMode = playbackQueue.repeat; refreshQueue(); playingTrack = playbackQueue.current; }
    restorePlaybackPosition();
    try {
      const controls = consumeStartupPlaybackControls(backupStartupReadStorage);
      if (controls) { volume = controls.volume; shuffleEnabled = controls.shuffle; }
    } catch { /* Keep the last in-memory/default controls if storage is unavailable. */ }
    sidebarCollapsed = readSidebarCollapsed(sidebarCollapsed);
    sidebarWidth = readLayoutWidth("sidebar", sidebarWidth);
    infoPanelWidth = readLayoutWidth("info", infoPanelWidth);
    let frontendListenersReady = false;
    let frontendPublished = false;
    let maintenancePublished = false;
    let readinessPublication: Promise<void> | undefined;
    const publishFrontendReady = () => {
      if (disposed || !frontendListenersReady || !playbackControlsOwned) return;
      const startupLibraryComplete = !startupLibraryPagePending;
      if (frontendPublished && (!startupLibraryComplete || maintenancePublished)) return;
      const report = takeStartupTimingReport();
      frontendPublished = true;
      maintenancePublished = startupLibraryComplete;
      const args = { ready: true, startupLibraryComplete, startupLibraryPageMs, ...report };
      const publish = async () => {
        if (!disposed && supports("set_automation_frontend_ready")) await call("set_automation_frontend_ready", args);
      };
      readinessPublication = (readinessPublication ? readinessPublication.then(publish) : publish()).catch(() => {});
    };
    publishStartupMaintenanceReady = publishFrontendReady;
    const restorePlayback = async () => {
      playbackStartupError = null;
      try {
        // A browser player owns its own queue: there is no native store to migrate.
        if (tauriApp()) await timeStartupStep("playback.migrate", () => migrateNativePlayback(call, backupStartupReadStorage, {volume,shuffle:shuffleEnabled}, restored ? {queue:restored.snapshot(),position} : undefined));
        if (disposed) return;
        await timeStartupStep("playback.nativeInit", () => nativeBridge.initialize(snapshot => {
          if (!disposed) applyNativeSnapshot(snapshot);
        }, event => { if (!disposed) applyNativePosition(event); }));
        if (disposed) { nativeBridge.dispose(); return; }
        playbackControlsOwned = true;
        startupMark("shell.interactive");
        publishFrontendReady();
      } catch (failure) {
        if (!disposed) playbackStartupError = String(failure);
      }
    };
    const retryPlayback = () => { void restorePlayback(); };
    if (tauriApp() || capabilities().webPlayback) { retryPlaybackStartup = retryPlayback; retryPlayback(); }
    // Browser sessions without a web player have nothing to adopt.
    else if (desktop()) playbackControlsOwned = true;
    const deferred = (task: () => void) => afterStartup(() => { if (!disposed) task(); });
    if (playingTrack) void cacheCover(playingTrack);
    if (desktop() && !capabilities().webPlayback && supports("get_release_setup")) deferred(() => {
      void call<{ setupComplete: boolean; musicDirectory?: string | null }>("get_release_setup").then(status => {
        const musicDirectory = status?.musicDirectory === undefined ? settings.musicDirectory : status.musicDirectory;
        if (!disposed && status && !status.setupComplete && !musicDirectory) showReleaseSetup = true;
      }).catch(() => {});
    });
    deferred(() => { void ensureLoudnessSettings(); });

    void refreshPlaylistOrganization().then(() => refreshFavorites()).catch(() => {});
    deferred(() => {
      if (supports("get_radio_history_setting")) void call<boolean>("get_radio_history_setting").then(value=>includeRadioHistory=value).catch(()=>{});
      void call<RadioStation[]>("get_radio_stations").then(stations=>{radioStations=stations??[];}).catch(()=>{});
      if (desktop()) {
        void refreshSearchSources();
        void call<LibraryFilesCheckReport | null>("check_library_files")
          .then(report => {
            if (disposed || !report) return;
            const observed = new Map((report.roots ?? []).map(root => [root.root, root]));
            if (report.flaggedRoot) observed.set(report.flaggedRoot.root, report.flaggedRoot);
            const previous = loadMissingRootDismissals(localStorage);
            // An exhausted budget can omit a folder or report only a prefix.
            const dismissals = report.budgetExhausted ? previous : reconcileMissingRootDismissals(observed, previous);
            if (!report.budgetExhausted) saveMissingRootDismissals(localStorage, dismissals);
            // A folder without a usable name (web sessions hide host paths) cannot be located or remembered.
            missingLibraryRoots = [...observed.values()]
              .filter(root => root.triggered && root.root.trim() !== "" && shouldShowMissingRootNotice(root.root, root, dismissals))
              .sort((a, b) => Number(b.isConfiguredRoot) - Number(a.isConfiguredRoot) || b.missingCount - a.missingCount);
            // "Notice only the first time": remember each folder as soon as its notice is shown, so a
            // later launch repeats it only when more files have gone missing.
            if (!report.budgetExhausted) {
              let remembered = dismissals;
              for (const shown of missingLibraryRoots) {
                if (!remembered[shown.root]) remembered = recordMissingRootDismissal(shown.root, shown, remembered, false);
              }
              if (remembered !== dismissals) saveMissingRootDismissals(localStorage, remembered);
            }
          })
          .catch(() => {});
        void call<RelocateUndoSummary | null>("get_relocate_assets_undo")
          .then(undo => {
            if (!disposed) relocateUndoSummary = undo;
          })
          .catch(() => {});
        void call<{ repairedCount?: number } | null>("repair_soulseek_metadata")
          .then(report => {
            if (!disposed && report && (report.repairedCount ?? 0) > 0) {
              void refreshAfterRelocate();
            }
          })
          .catch(() => {});
      }
    });
    const automationTimer = setInterval(() => { void queuedPlaybackOutbox.flush();  }, 1000);
    const recheckDownloads = () => { if (!disposed) void recheckVisibleDownloads(); };
    const downloadsAvailabilityTimer = setInterval(recheckDownloads, 30_000);
    window.addEventListener("focus", recheckDownloads);
    document.addEventListener("visibilitychange", recheckDownloads);
    const syncTimer = setInterval(() => {
      if (desktop() && supports("playlist_watcher_running")) void runPeriodicPlaylistSyncFallback(
        () => call<boolean>("playlist_watcher_running"),
        syncMirrors,
      );
    }, 60000);
    if (desktop()) { if (supports("playlist_watcher_running")) deferred(() => void runPeriodicPlaylistSyncFallback(() => call<boolean>("playlist_watcher_running"), syncMirrors)); if (view !== "library") void navigate("library", false); }
    let unlisten: (() => void) | undefined;
    let unlistenWarning: (() => void) | undefined;
    const refreshOpenSearchSources = () => {
      if (disposed || view !== "search" || searchRelease) return;
      const navigation = navigationRequest;
      void refreshSearchSources(() => !disposed && navigationRequest === navigation && view === "search" && !searchRelease);
    };
    if (desktop()) window.addEventListener("focus", refreshOpenSearchSources);
    const extraListeners: (() => void)[] = [];
    const register = <T,>(event: string, handler: (payload: T) => void): Promise<boolean> =>
      listen<T>(event, (e) => handler(e.payload)).then((fn) => {
        if (disposed) { fn(); return false; }
        extraListeners.push(fn);
        return true;
      }).catch((e) => { error = String(e); return false; });
    void register<StreamAnalysisUpdatedEvent>("stream-analysis-updated", event => { void applyStreamAnalysisUpdated(event); })
      .then(ready => { if (!disposed) cachedStreamAnalysisEventsReady = ready; });
    void register<{ trackId?: string; kind?: string; message?: string }>("playback-source-notice", event => {
      if (typeof event?.message === "string" && event.message.trim()) setNotice(event.message.trim().slice(0, 200));
    });
    register<BackupCheckpointRequest>("backup-checkpoint-request", request => {
      if (!backupHydrationReady) return;
      void respondToBackupCheckpoint(
          request,
          captureBackupFrontendPreferences,
          captureBackupPlayback,
          response => call("submit_backup_checkpoint", { response }),
          () => pausePlaybackForRestoreCheckpoint(request),
        ).catch(failure => {
          error = `Could not submit the backup state checkpoint: ${String(failure)}`;
        });
    });
    void listen<{ status?: string; done?: number } | null>("sort-availability-updated", event => {
      const progress = event?.payload;
      if (typeof progress?.done === "number") sortPreparedRows = progress.done;
      if (progress?.status === "working") return;
      handleSortAvailabilityUpdated();
    }).then(fn => {
      if (disposed) fn();
      else {
        extraListeners.push(fn);
        if (localSortAvailabilityPending || localSortPending) handleSortAvailabilityUpdated();
      }
    }).catch(() => { /* Older desktop builds do not emit sort-availability-updated. */ });
    const browserTimer = setInterval(() => {
      if (!desktop() || !supports("get_browser_status")) return;
      if (showImport) void refreshBrowser().catch((e) => (browserMessage = String(e)));
      else if (showReleaseSetup || (view === "settings" && settingsCategory === "connections"))
        void call<BrowserStatus>("get_browser_status").then(status => { if (!disposed) browserStatus = status; }).catch(() => {});
    }, 5000);
    if (desktop()) {
      const startupNavigationRequest = navigationRequest;
      deferred(() => void refreshRemotePlaylistBindings());
      register<{ liveBpmEnabled: boolean; downloadLayout: Settings["downloadLayout"] }>("acquisition-preferences-changed", preferences => {
        const next: Settings = { ...settings };
        if (typeof preferences?.liveBpmEnabled === "boolean") next.liveBpmEnabled = preferences.liveBpmEnabled;
        if (preferences?.downloadLayout === "flat" || preferences?.downloadLayout === "artistAlbum" || preferences?.downloadLayout === "playlist" || preferences?.downloadLayout === "lidarrJellyfin") {
          next.downloadLayout = preferences.downloadLayout === "artistAlbum" ? "lidarrJellyfin" : preferences.downloadLayout;
        }
        settings = next;
      });
      register<{ keys?: string[] }>("settings-changed", event => {
        const keys = Array.isArray(event?.keys) ? event.keys.filter(key => typeof key === "string") : [];
        if (keys.length === 0) return;
        void call<Settings>("get_settings").then(fresh => {
          // Only the changed keys, so unsaved edits elsewhere in Settings survive.
          const next = { ...settings } as Record<string, unknown>;
          for (const key of keys) if (key in fresh) next[key] = (fresh as unknown as Record<string, unknown>)[key];
          settings = next as unknown as Settings;
        }).catch(() => {});
      });
      register<{reason?: string}>("monochrome-check-needed", () => {
        if (settings.monochromeLosslessEnabled) setNotice("Monochrome needs a quick check.", "persistent", "monochromeCheck");
      });
      register<{verified?: boolean}>("monochrome-verification-changed", event => {
        if (noticeState.owner === "monochromeCheck") setNotice(event?.verified ? "Monochrome check done. Lossless playback is ready." : "");
      });
      register<{trackId:string;title:string;provider:string}>("playback-source-ready", result => {
        if (result.provider === "bandcamp") setNotice(`A verified Bandcamp source is ready for ${result.title}. You can play it again.`);
        else if (result.provider === "approximateAlbumExcerpt") setNotice(`An approximate album excerpt is ready for ${result.title}. You can play it again.`);
      });
      register<QueuedPlayRequest>("automation-queued-playback",request=>{void handleQueuedPlayback(request);});
      register<{operationId:string;requestId?:string}>("automation-queued-playback-cancelled",cancelQueuedPlayback);
      register<Parameters<typeof handleAutomationPlayback>[0]>("automation-playback", (request) => { void handleAutomationPlayback(request); });
      let preparingSearchRequest: string | null = null;
      void register<string>("open-spotify-link", url => {
        if (typeof url !== "string") return;
        const link = parseSpotifyLink(url);
        if (link) void openSpotifyLink(link);
      }).then(ready => {
        // A link passed on the command line (OS URL handler) waits in the
        // backend until this listener exists.
        if (!ready || disposed) return;
        // Saved radio songs are moved to their catalog recordings in the background (same step on every device).
        if (supports("migrate_radio_songs")) window.setTimeout(() => { if (!disposed) void call("migrate_radio_songs").catch(() => {}); }, 30_000);
        if (supports("take_launch_spotify_link")) void call<string | null>("take_launch_spotify_link").then(url => {
          const link = typeof url === "string" ? parseSpotifyLink(url) : null;
          if (link && !disposed) void openSpotifyLink(link);
        }).catch(() => {});
      });
      // Pasting a Spotify link anywhere outside a text field opens it.
      const openPastedSpotifyLink = (event: ClipboardEvent) => {
        if (event.defaultPrevented || disposed) return;
        const editable = (node: unknown) => node instanceof Element && Boolean(node.closest("input, textarea, select, [contenteditable]:not([contenteditable='false'])"));
        if (editable(event.target) || editable(document.activeElement)) return;
        const link = parseSpotifyLink(event.clipboardData?.getData("text/plain") ?? "");
        if (!link) return;
        event.preventDefault();
        void openSpotifyLink(link);
      };
      window.addEventListener("paste", openPastedSpotifyLink);
      extraListeners.push(() => window.removeEventListener("paste", openPastedSpotifyLink));
      const searchListenerReady = register<AutomationSearchRequest>("automation-search-ui", request => {
        preparingSearchRequest = request.requestId;
        automationSearchCancelled = null;
        automationSearch = null;
        catalogSearchRequest = 0;
        searchRelease = null;
        const expectedNavigation = navigationRequest + 1;
        void navigate("search").then(() => {
          if (disposed || preparingSearchRequest !== request.requestId || navigationRequest !== expectedNavigation || view !== "search") return;
          preparingSearchRequest = null;
          query = request.query;
          automationSearch = request;
        });
      });
      const cancelledSearchControlIds = new Set<string>();
      register<{requestId:string}>("automation-search-controls-cancelled", request => {
        cancelledSearchControlIds.add(request.requestId);
        if (cancelledSearchControlIds.size > 100) cancelledSearchControlIds.delete(cancelledSearchControlIds.values().next().value!);
      });
      register<{requestId:string;expiresAtMs:number;action:"inspect"|"set_continue"|"play"|"inspect_cards"|"open_card";revision?:string;offset?:number;limit?:number;enabled?:boolean;occurrenceToken?:string;cardToken?:string}>("automation-search-controls", async request => {
        let result: unknown;
        try {
          if (cancelledSearchControlIds.has(request.requestId) || searchUiControlExpired(request.expiresAtMs,Date.now())) result = {status:"expired"};
          else if (disposed || view !== "search" || !searchComponent) result = {status:"unavailable"};
          else if (request.action === "inspect") result = searchComponent.inspectAutomationSearchUi(request.offset,request.limit,request.expiresAtMs);
          else if (request.action === "inspect_cards") result = searchComponent.inspectAutomationSearchCards(request.offset,request.limit,request.expiresAtMs);
          else if (request.action === "open_card" && typeof request.revision === "string" && typeof request.cardToken === "string") result = searchComponent.openAutomationSearchCard(request.revision,request.cardToken,request.expiresAtMs);
          else if (request.action === "set_continue" && typeof request.revision === "string" && typeof request.enabled === "boolean") result = await searchComponent.setAutomationContinueSearch(request.revision,request.enabled,request.expiresAtMs);
          else if (request.action === "play" && typeof request.revision === "string" && typeof request.occurrenceToken === "string") result = searchComponent.playAutomationSearchResult(request.revision,request.occurrenceToken,request.expiresAtMs);
          else result = {status:"invalid_request"};
        } catch { result = {status:"failed"}; }
        void call("automation_search_controls_complete",{requestId:request.requestId,result}).catch(()=>{});
      });
      register<{requestId:string}>("automation-search-ui-cancelled", request => {
        if (preparingSearchRequest === request.requestId) preparingSearchRequest = null;
        if (automationSearch?.requestId === request.requestId) automationSearchCancelled = request.requestId;
      });
      const identifyListenerReady = register<{captureId:string;trackId:string;sessionId:string;generation:number;seekSerial:number;chapterId?:string|null}>("automation-identify-playing-audio", request => { void handleAutomationIdentify(request); });
      const identifyCancelListenerReady = register<{captureId:string}>("automation-identify-cancelled", request => cancelAutomationIdentify(request));
      const layoutListenerReady = register<{requestId:string}>("automation-inspect-playback-layout", request => {
        const layout = measurePlaybackLayout(document, {width:window.innerWidth,height:window.innerHeight});
        const displayedWaveform = playbackWaveformForDisplay;
        const waveform = displayedWaveform ?? playbackWaveform;
        const waveformDurationMatches = Boolean(waveform && Number.isFinite(playerDuration) && playerDuration > 0 &&
          Math.abs(waveform.durationSeconds - playerDuration) <= 0.25);
        const waveformGenerationMatches = Boolean(waveform && waveform.generation === waveformGeneration);
        const waveformTrackMatches = Boolean(waveform && waveform.trackId === waveformTrackId);
        const populatedWaveformBins = waveform?.bins.filter(Boolean).length ?? 0;
        const waveformRoute = "native";
        const waveformReasonCode = !waveformEnabled ? "disabled"
          : ((!waveform ? "no-waveform-snapshot"
          : !waveformGenerationMatches ? "generation-mismatch"
          : !waveformTrackMatches ? "track-mismatch"
          : !waveformDurationMatches ? "duration-mismatch"
          : displayedWaveform !== waveform ? "resource-binding-mismatch"
          : populatedWaveformBins === 0 ? "no-sampled-bins"
          : "waveform-ready"));

        const mediaAnalysisResource = currentStreamMediaResource();
        const activeMediaJob = streamMediaAnalysisJob?.resourceKey === mediaAnalysisResource?.key ? streamMediaAnalysisJob : null;
        const waveformDiagnostics = {
          enabled: waveformEnabled,
          backgroundAnalysisEnabled: streamMediaAnalysisEnabled,
          fullStreamAnalysisEligible: Boolean(desktop() && mediaAnalysisResource),
          fullStreamAnalysisState: streamMediaAnalysisStartingKey === mediaAnalysisResource?.key ? "starting"
            : activeMediaJob ? activeMediaJob.state
            : streamMediaAnalysisResultKey === mediaAnalysisResource?.key && streamMediaAnalysisResult ? "completed" : "idle",
          reasonCode: waveformReasonCode,
          snapshotPresent: Boolean(waveform),
          observedCache: {
            resourceAvailable: Boolean(playingTrackDetectionView?.resourceKey),
            resourceStatus: playingTrackDetectionView?.resourceKey ? "ready" : playingTrackDetectionDisabledReason ? "unavailable" : "waiting",
            bindingPrepared: Boolean(observedWaveformBinding),
            persistable: Boolean(observedWaveformBinding?.persistenceKey),
            trackMatches: Boolean(observedWaveformBinding && observedWaveformBinding.trackId === waveformTrackId),
            generationMatches: Boolean(observedWaveformBinding && observedWaveformBinding.generation === waveformGeneration),
            memoryEntries: observedWaveformCache.memoryEntryCount,
            persistentEntries: observedWaveformCache.persistedEntryCount,
          },
          source: waveform?.source ?? null,
          complete: waveform?.complete ?? false,
          generationMatches: waveformGenerationMatches,
          trackMatches: waveformTrackMatches,
          durationMatches: waveformDurationMatches,
          displayBindingMatches: Boolean(waveform && displayedWaveform === waveform),
          binCount: waveform?.bins.length ?? 0,
          populatedBins: populatedWaveformBins,
          coverageFraction: waveform?.bins.length ? populatedWaveformBins / waveform.bins.length : 0,
          route: waveformRoute,
          routeActive: Boolean(nativeSnapshot),
          analyserAttached: settings.liveBpmEnabled === true,
          mediaGraphUserVolume: null,
          mediaVolume: volume,
          mediaMuted: volume === 0,
        };
        const artworkUrl = playingTrack?.artworkUrl ?? "";
        void inspectArtworkImages(document, artworkUrl, Boolean(failedArtwork[artworkUrl])).then(artworkDiagnostics =>
          call("automation_layout_complete", {requestId:request.requestId,layout:{...layout,artworkDiagnostics,waveformDiagnostics,liveBpmDiagnostics:{engine:"native",generation:nativeSnapshot?.generation,seekSerial:nativeSnapshot?.seekSerial,status:liveBpmPollStatus}}})).catch(()=>{});
      });

      let activeUiNavigationRequest: string | null = null;
      let navigationContentObserver: MutationObserver | undefined;
      extraListeners.push(() => navigationContentObserver?.disconnect());
      const navigationListenerReady = register<{requestId:string;target:{kind:"view";view:"library"|"favorites"|"history"|"downloads"|"settings"|"radio";settingsCategory?:SettingsCategory;settingsControl?:string;settingsTarget?:string;libraryTab?:LibraryBrowserState["tab"];composerKey?:string;composerName?:string;workKey?:string}|{kind:"catalog_artist";catalogArtist:ArtistRef;catalogArtistSection?:typeof AUTOMATION_ARTIST_SECTIONS[number];discography?:AutomationDiscographyOptions}|{kind:"catalog_release";catalogArtist:ArtistRef;catalogRelease:ArtistRef}|{kind:"spotify_artist";spotifyArtistId:string}|{kind:"spotify_profile";spotifyProfileId:string}|{kind:"spotify_playlist";spotifyPlaylistId:string}|{kind:"local_playlist";collectionId:string}|{kind:"history";historyDirection:"back"|"forward"}}>("automation-ui-navigation", request => {
        navigationContentObserver?.disconnect();
        activeUiNavigationRequest = request.requestId;
        const routeStartMs = performance.now();
        let firstContentMs: number | undefined;
        const target = request.target;
        const destination = target.kind === "catalog_artist" ? (target.catalogArtist?.id ?? "") : target.kind === "catalog_release" ? (target.catalogRelease?.id ?? "") : target.kind === "view" ? target.view : target.kind === "spotify_artist" ? target.spotifyArtistId : target.kind === "spotify_profile" ? target.spotifyProfileId : target.kind === "spotify_playlist" ? target.spotifyPlaylistId : target.kind === "local_playlist" ? target.collectionId : target.historyDirection;
        const historyStack = target.kind === "history" ? (target.historyDirection === "back" ? backRoutes : forwardRoutes) : [];
        const historyRoute = historyStack[historyStack.length - 1];
        const targetView = target.kind === "view" ? target.view : target.kind === "local_playlist" ? "collections" : (target.kind === "spotify_artist" || target.kind === "catalog_artist") ? "artist" : target.kind === "catalog_release" ? "search" : target.kind === "history" ? historyRoute?.view : "source-browser";
        const hasSettingsControl = "settingsControl" in target;
        const before = navigationRequest;
        let expectedNavigation = before + 1;
        let loadedLocalPlaylistSnapshot:ReturnType<typeof localPlaylistSnapshot>|undefined;
        let classicalTarget:ResolvedClassicalTarget|null=null;
        const beforeRestoration = routeRestorationEpoch;
        const beforeRelease = searchReleaseRequest;
        let restoredHistoryContent = false;
        const main = document.querySelector<HTMLElement>("#main-content");
        const destinationShell = () => {
          switch (view) {
            case "artist": return spotifyArtistId || spotifyAlbumId ? ".spotify-artist" : ".artist-page";
            case "charts":
            case "collections":
            case "favorites": return ".workspace .track-area";
            case "directory-browser": return ".directory-browser";
            case "downloads": return "section.queue";
            case "history": return ".history-page";
            case "library": return mediaServerScope ? ".subsonic-library"
              : libraryBrowser.tab !== "tracks" || libraryBrowser.entity ? ".library-browser"
              : ".workspace .track-area";
            case "radio": return ".radio-page";
            case "search": return searchRelease ? ".release-view" : ".search-panel";
            case "settings": return "section.settings";
            case "source-browser": return remotePlaylistUrl ? ".remote-playlist-detail"
              : provider === "spotify" || provider === "youtube"
                ? remoteOwner ? ".remote-playlists" : ".provider-search-fallback"
                : ".presets";
            default: return null;
          }
        };
        const markFirstContent = () => {
          if (firstContentMs !== undefined || disposed || activeUiNavigationRequest !== request.requestId ||
              !main?.isConnected || main.dataset.view !== targetView || view !== targetView ||
              showFullNowPlaying || showFullscreenLyrics) return;
          const selector = destinationShell();
          const shell = selector && main.querySelector(selector);
          if (!shell || shell.closest("[hidden], [inert]")) return;
          switch (target.kind) {
            case "view":
              if (target.settingsCategory !== undefined && settingsCategory !== target.settingsCategory) return;
              if (target.libraryTab === undefined && navigationRequest === before) return;
              if (target.libraryTab !== undefined && (libraryBrowser.tab !== target.libraryTab || libraryBrowser.entity)) return;
              if ((target.composerKey !== undefined || target.composerName !== undefined || target.workKey !== undefined) &&
                  (!classicalTarget || libraryBrowser.composerKey !== classicalTarget.composer.key ||
                   (libraryBrowser.workKey ?? null) !== (classicalTarget.work?.key ?? null))) return;
              break;
            case "catalog_artist":
              if (!automationArtistPageMatches(target.catalogArtist) ||
                  artistSection !== (target.catalogArtistSection ?? "overview") || spotifyArtistId || spotifyAlbumId) return;
              break;
            case "catalog_release":
              if (searchReleaseRequest === beforeRelease ||
                  searchRelease?.release.provider !== target.catalogRelease?.provider ||
                  searchRelease?.release.id !== target.catalogRelease?.id) return;
              break;
            case "spotify_artist":
              if (activeArtistRef?.provider !== "spotify" || activeArtistRef.id !== target.spotifyArtistId || spotifyAlbumId) return;
              break;
            case "spotify_profile":
              if (remoteOwner !== normalizeSpotifyUserProfileUrl(`https://open.spotify.com/user/${encodeURIComponent(target.spotifyProfileId)}`) ||
                  remotePlaylistUrl || provider !== "spotify" || navigationRequest === before) return;
              break;
            case "spotify_playlist":
              if (provider !== "spotify" || remotePlaylistUrl !== `https://open.spotify.com/playlist/${target.spotifyPlaylistId}`) return;
              break;
            case "local_playlist":
              if (collectionId !== target.collectionId || activeBrowserImport) return;
              break;
            case "history":
              if (!historyRoute || routeRestorationEpoch !== beforeRestoration + 1 ||
                  collectionId !== historyRoute.collectionId || provider !== historyRoute.provider) return;
              if (historyRoute.importId && (!restoredHistoryContent || activeBrowserImport?.id !== historyRoute.importId)) return;
              if (historyRoute.chartId && (!restoredHistoryContent || chart?.id !== historyRoute.chartId)) return;
              if (historyRoute.view === "source-browser" &&
                  (remoteOwner !== (historyRoute.remoteOwner ?? "") || remotePlaylistUrl !== (historyRoute.remotePlaylistUrl ?? ""))) return;
              if (historyRoute.view === "artist" &&
                  (!restoredHistoryContent || spotifyArtistId !== (historyRoute.spotifyArtistId ?? "") ||
                   spotifyAlbumId !== (historyRoute.spotifyAlbumId ?? "") ||
                   activeArtistRef?.provider !== historyRoute.artistRef?.provider ||
                   activeArtistRef?.id !== historyRoute.artistRef?.id || artistSection !== historyRoute.artistSection)) return;
              if (historyRoute.view === "search" &&
                  (historyRoute.searchReleaseSnapshotKey || historyRoute.searchNavigationSnapshotKey) &&
                  (!restoredHistoryContent || searchNavigationSnapshotKey?.startsWith("expired:"))) return;
              if (historyRoute.view === "directory-browser" && historyRoute.directorySnapshot && !restoredHistoryContent) return;
              break;
          }
          firstContentMs = performance.now();
          observer?.disconnect();
        };
        const observer = main && typeof MutationObserver !== "undefined"
          ? new MutationObserver(markFirstContent)
          : undefined;
        navigationContentObserver = observer;
        if (main) observer?.observe(main, { childList: true, subtree: true, characterData: true, attributes: true });

        void (async () => {
          try {
            if (hasSettingsControl && (target.kind !== "view" || target.view !== "settings" || target.settingsCategory !== "playback" || target.settingsControl !== "playbackStartupTimeout")) throw new Error("invalid settings control");
            if (target.kind === "view") {
              if (target.settingsCategory !== undefined) {
                if (target.view !== "settings" || !["general","playback","library","downloads","connections","advanced"].includes(target.settingsCategory)) throw new Error("invalid settings category");
                settingsCategory = target.settingsCategory; settingsHome = false;
              }
              if (target.settingsTarget !== undefined) {
                const setting = settingForTarget(target.settingsTarget, desktop());
                if (target.view !== "settings" || !setting || setting.category !== target.settingsCategory) throw new Error("invalid settings target");
              }
              if (target.view === "radio" && playingRadioStation) selectedRadioStationId = playingRadioStation.id;
              const classicalRequest = target.composerKey !== undefined || target.composerName !== undefined || target.workKey !== undefined;
              if (classicalRequest) {
                if (target.view !== "library" || target.libraryTab !== "works") throw new Error("Invalid composer target");
                const { loadClassicalLibrary } = await import("./lib/classical-library");
                const snapshot = await loadClassicalLibrary(call);
                if (disposed || activeUiNavigationRequest !== request.requestId) return;
                classicalTarget = resolveClassicalTarget(snapshot.index, { composerKey: target.composerKey, composerName: target.composerName, workKey: target.workKey });
                if (!classicalTarget) throw new Error("Composer or work is not in the library");
              }
              if (target.libraryTab !== undefined) {
                if (target.view !== "library" || !(AUTOMATION_LIBRARY_TABS as readonly string[]).includes(target.libraryTab)) throw new Error("Invalid library tab");
                const next = classicalTarget ? classicalLibraryState(initialLibraryBrowserState(), classicalTarget) : { ...initialLibraryBrowserState(), tab: target.libraryTab };
                if (view === "library") {
                  expectedNavigation = before;
                  if (libraryBrowser.tab !== next.tab || libraryBrowser.entity || (libraryBrowser.composerKey ?? null) !== (next.composerKey ?? null) || (libraryBrowser.workKey ?? null) !== (next.workKey ?? null)) navigateLibraryBrowser(next);
                } else {
                  rememberRoute();
                  libraryBrowser = next;
                  await navigate("library", false);
                }
              } else {
                await navigate(target.view);
              }
            } else if (target.kind === "catalog_artist") {
              const artist = target.catalogArtist, section = target.catalogArtistSection ?? "overview";
              const validArtist = artist && Object.keys(artist).length === 2 && typeof artist.id === "string" && (
                artist.provider === "musicbrainz" ? /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i.test(artist.id) :
                artist.provider === "discogs" ? /^[1-9][0-9]{0,19}$/.test(artist.id) && BigInt(artist.id) <= 18446744073709551615n :
                artist.provider === "youtube-music" ? /^UC[\w-]{22}$/.test(artist.id) :
                artist.provider === "bandcamp" ? nativeBandcampArtist(artist.id)?.id === artist.id :
                artist.provider === "monochrome" && /^[A-Za-z0-9_-]{1,80}$/.test(artist.id));
              if (!validArtist || !(AUTOMATION_ARTIST_SECTIONS as readonly string[]).includes(section)) throw new Error("invalid catalog artist target");
              const options = target.discography;
              if (options !== undefined && (section !== "releases" || typeof options !== "object" || options === null)) throw new Error("invalid discography options");
              await discoverArtistRef(artist, section, [], "", false, null, true);
              if (options !== undefined) {
                await tick();
                const page = await Promise.race([waitForNativeArtistInstance(), new Promise<null>(resolve => setTimeout(() => resolve(null), 10000))]);
                if (disposed || activeUiNavigationRequest !== request.requestId) return;
                if (!page?.applyDiscographyOptions) throw new Error("Artist page is unavailable");
                await page.applyDiscographyOptions(options);
              }
            } else if (target.kind === "catalog_release") {
              const {catalogArtist: artist,catalogRelease: releaseRef}=target;
              const valid=(identity:ArtistRef)=>identity && Object.keys(identity).length===2 && typeof identity.id==="string" && (identity.provider==="musicbrainz" ? /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i.test(identity.id) : identity.provider==="discogs" ? /^[1-9][0-9]{0,19}$/.test(identity.id) : identity.provider==="monochrome" && /^[A-Za-z0-9_-]{1,80}$/.test(identity.id));
              const releaseId = releaseRef.id.match(/^(?:album|track):([1-9][0-9]{0,19})$/)?.[1];
              const validBandcampRelease = artist.provider === "bandcamp" && releaseRef.provider === "bandcamp"
                && nativeBandcampArtist(artist.id)?.id === artist.id
                && releaseId !== undefined && BigInt(releaseId) <= 18446744073709551615n;
              if (!validBandcampRelease && (!valid(artist) || !valid(releaseRef) || artist.provider !== releaseRef.provider)) {
                throw new Error("invalid or mismatched catalog release identity");
              }
              let cursor:string|null|undefined=null, exact:ArtistReleaseRef|undefined;
              // The compact artist index usually contains release groups, while
              // automation may target an exact edition. Try the compact path
              // first, then retain the bounded legacy edition lookup for those
              // exact IDs (and for clients whose compact endpoint is unavailable).
              for(let pageIndex=0;pageIndex<20;pageIndex++){
                if(disposed||activeUiNavigationRequest!==request.requestId) return;
                let page:ArtistReleasePage;
                try {
                  page=await getArtistReleases(artist,cursor);
                } catch {
                  break;
                }
                if(disposed||activeUiNavigationRequest!==request.requestId) return;
                exact=page.items.find(item=>item.release.provider===releaseRef.provider&&item.release.id===releaseRef.id);
                if(exact||!page.nextCursor)break;
                cursor=page.nextCursor;
              }
              if(!exact){
                cursor=null;
                for(let pageIndex=0;pageIndex<100;pageIndex++){
                  if(disposed||activeUiNavigationRequest!==request.requestId) return;
                  const page:ArtistReleasePage=await call<ArtistReleasePage>("get_artist_releases",{artist,cursor});
                  if(disposed||activeUiNavigationRequest!==request.requestId) return;
                  exact=page.items.find(item=>item.release.provider===releaseRef.provider&&item.release.id===releaseRef.id);
                  if(exact||!page.nextCursor)break;
                  cursor=page.nextCursor;
                }
              }
              if(!exact)throw new Error("Catalog release was not found in this artist’s releases");
              expectedNavigation=before+(view!=="search"?1:0);
              await openSearchAlbum(exact,artist);
              if(disposed||activeUiNavigationRequest!==request.requestId) return;
              if(searchRelease?.release.provider!==releaseRef.provider||searchRelease.release.id!==releaseRef.id||searchReleaseBusy||!searchReleaseTracks.length)throw new Error("Catalog release did not finish loading");
            } else if (target.kind === "spotify_artist") {
              if (!/^[A-Za-z0-9]{22}$/.test(target.spotifyArtistId)) throw new Error("invalid target");
              await discoverArtistRef({ provider: "spotify", id: target.spotifyArtistId }, "overview", [], "", true, null, true);
            } else if (target.kind === "spotify_profile") {
              const profileUrl = normalizeSpotifyUserProfileUrl(`https://open.spotify.com/user/${encodeURIComponent(target.spotifyProfileId)}`);
              if (!profileUrl) throw new Error("invalid target");
              await openRemoteOwnerProfile("spotify", profileUrl);
            } else if (target.kind === "spotify_playlist") {
              if (!/^[A-Za-z0-9]{22}$/.test(target.spotifyPlaylistId)) throw new Error("invalid target");
              expectedNavigation = before + (view !== "source-browser" || provider !== "spotify" ? 1 : 0);
              await openRemotePlaylist("spotify", `https://open.spotify.com/playlist/${target.spotifyPlaylistId}`);
            } else if (target.kind === "local_playlist") {
              if(typeof target.collectionId!=="string"||!target.collectionId||target.collectionId.length>300||["favorites","history"].includes(target.collectionId))throw new Error("invalid local playlist target");
              if(!collections.some(item=>item.id===target.collectionId)||latestImports.some(item=>item.collectionId===target.collectionId)||remotePlaylistBindings.some(binding=>binding.collectionId===target.collectionId||binding.sourceCollectionId===target.collectionId))throw new Error("target is not a saved local playlist");
              await openPlaylist(target.collectionId);
              if(view!=="collections"||collectionId!==target.collectionId||activeBrowserImport)throw new Error("saved local playlist did not open");
              const items=await call<Track[]>("list_tracks",{view:"collections",collectionId:target.collectionId});
              loadedLocalPlaylistSnapshot=localPlaylistSnapshot(items);
            } else {
              if (!historyRoute || !["back","forward"].includes(target.historyDirection)) throw new Error("History destination unavailable");
              if (!await travelRoute(target.historyDirection)) throw new Error("History restoration did not finish");
              restoredHistoryContent = true;
              expectedNavigation = navigationRequest;
              if (routeRestorationEpoch !== beforeRestoration + 1 || collectionId !== historyRoute.collectionId || provider !== historyRoute.provider || (view === "source-browser" && remotePlaylistUrl !== (historyRoute.remotePlaylistUrl ?? ""))) throw new Error("History restoration was superseded");
            }
            await tick();
            if (disposed || activeUiNavigationRequest !== request.requestId) return;
            if (navigationRequest !== expectedNavigation || view !== targetView) throw new Error("UI navigation was superseded");
            if (target.kind === "view" && target.settingsCategory !== undefined && settingsCategory !== target.settingsCategory) throw new Error("Settings category changed");
            if (target.kind === "view" && target.libraryTab !== undefined && (libraryBrowser.tab !== target.libraryTab || libraryBrowser.entity)) throw new Error("Library tab changed");
            if (classicalTarget && ((libraryBrowser.composerKey ?? null) !== classicalTarget.composer.key || (libraryBrowser.workKey ?? null) !== (classicalTarget.work?.key ?? null))) throw new Error("Composer page changed");
            if (target.kind === "catalog_artist" && (!automationArtistPageMatches(target.catalogArtist) || artistSection !== (target.catalogArtistSection ?? "overview") || spotifyArtistId || spotifyAlbumId)) throw new Error("Catalog artist changed");
            if (target.kind === "catalog_release" && (searchRelease?.release.provider!==target.catalogRelease.provider||searchRelease.release.id!==target.catalogRelease.id||searchReleaseBusy||!searchReleaseTracks.length)) throw new Error("Catalog release changed");
            if (target.kind === "local_playlist" && (view!=="collections"||collectionId!==target.collectionId||activeBrowserImport||!loadedLocalPlaylistSnapshot)) throw new Error("Local playlist changed");
            if (target.kind === "spotify_playlist" && (provider !== "spotify" || remotePlaylistUrl !== `https://open.spotify.com/playlist/${target.spotifyPlaylistId}`)) throw new Error("Spotify playlist changed");
            if (showFullNowPlaying || showFullscreenLyrics) {
              showFullNowPlaying = false;
              showFullscreenLyrics = false;
              await tick();
              if (disposed || activeUiNavigationRequest !== request.requestId) return;
              if (navigationRequest !== expectedNavigation || view !== targetView) throw new Error("UI navigation was superseded");
            }
            if (target.kind === "view" && target.settingsTarget !== undefined) {
              // Same behaviour as choosing the settings-search result.
              await openSettingsCategory(target.settingsCategory!, target.settingsTarget);
              await tick();
              if (disposed || activeUiNavigationRequest !== request.requestId) return;
              const element = document.getElementById(target.settingsTarget);
              let collapsed = false;
              for (let group = element?.closest("details") ?? null; group; group = group.parentElement?.closest("details") ?? null) collapsed ||= !group.open;
              const rect = element?.getBoundingClientRect();
              const visible = !!rect && rect.width > 0 && rect.height > 0 && rect.bottom > 0 && rect.top < window.innerHeight;
              if (!element?.isConnected || !element.closest(".settings") || collapsed || !visible || view !== "settings" || settingsCategory !== target.settingsCategory) throw new Error("Settings target did not become visible");
            }
            if (hasSettingsControl) {
              const control = document.getElementById("playback-startup-timeout") as HTMLButtonElement | null;
              if (!control || !control.isConnected || control.tagName !== "BUTTON") throw new Error("Playback startup timeout control is unavailable");
              for (let parent = control.parentElement; parent; parent = parent.parentElement) {
                if (parent instanceof HTMLDetailsElement) parent.open = true;
              }
              await tick();
              control.scrollIntoView({block:"center",inline:"nearest"});
              control.focus({preventScroll:true});
              await tick();
              const rect = control.getBoundingClientRect();
              const bounds = [rect.x,rect.y,rect.top,rect.right,rect.bottom,rect.left,rect.width,rect.height,window.innerWidth,window.innerHeight];
              const visible = rect.width > 0 && rect.height > 0 && rect.bottom > 0 && rect.top < window.innerHeight && rect.right > 0 && rect.left < window.innerWidth;
              if (disposed || activeUiNavigationRequest !== request.requestId || !control.isConnected || document.activeElement !== control || !bounds.every(Number.isFinite) || !visible) throw new Error("Playback startup timeout control did not become visible and focused");
            }
            // Route completion is not proof that remote content has loaded.
            const albumSnapshot=target.kind==="catalog_release"?searchReleaseComponent?.captureLoadedAlbumSnapshot():undefined;
            if(target.kind==="catalog_release"&&(!albumSnapshot?.loaded||albumSnapshot.trackCount!==searchReleaseTracks.length))throw new Error("Loaded catalog release changed before completion");
            if (observer) markFirstContent();
            const navigationTimings = firstContentMs === undefined
              ? undefined
              : { routeStartMs, firstContentMs, settledMs: performance.now() };
            activeUiNavigationRequest = null;
            void call("automation_ui_navigation_complete", {requestId:request.requestId,destination,status:"complete",...(navigationTimings?{navigationTimings}:{}),...(albumSnapshot?{releaseRevision:albumSnapshot.revision,trackCount:albumSnapshot.trackCount}:{}),...(loadedLocalPlaylistSnapshot?{collectionRevision:loadedLocalPlaylistSnapshot.revision,trackCount:loadedLocalPlaylistSnapshot.trackCount}:{}),...(classicalTarget?{classicalPage:classicalPageReceipt(classicalTarget)}:{})}).catch(()=>{});
          } catch {
            if (disposed || activeUiNavigationRequest !== request.requestId) return;
            activeUiNavigationRequest = null;
            void call("automation_ui_navigation_complete", {requestId:request.requestId,destination,status:"failed"}).catch(()=>{});
          } finally {
            observer?.disconnect();
            if (navigationContentObserver === observer) navigationContentObserver = undefined;
          }
        })();
      });
      register<{operationId:string;catalogArtist:ArtistRef;catalogRelease:ArtistRef;releaseRevision:string;sourceProviderId?:DownloadProvider}>("automation-release-download", request=>{
        const identity=`${request.catalogRelease.provider}:${request.catalogRelease.id}`;
        void (async()=>{
          let receipt:AlbumBatchReceipt;
          try {
            const snapshot=searchReleaseComponent?.captureLoadedAlbumSnapshot();
            if(view!=="search"||searchReleaseBusy||searchRelease?.release.provider!==request.catalogRelease.provider||searchRelease.release.id!==request.catalogRelease.id||!snapshot?.loaded||snapshot.revision!==request.releaseRevision||snapshot.identity!==identity)throw new Error("Loaded release changed; reopen its exact catalog release before downloading");
            const selected=searchReleaseTracks;
            if(!selected.length)throw new Error("Loaded catalog release has no tracks to download");
            const sourceProviderOverride = isDownloadProvider(request.sourceProviderId) ? request.sourceProviderId : undefined;
            receipt=await queueReleaseDownload(selected, searchRelease, progress=>call("automation_layout_complete",{requestId:`release-download:${request.operationId}`,layout:progress}).then(()=>{}),sourceProviderOverride);
            if(!receipt||typeof receipt.status!=="string")throw new Error("Album download action did not return a batch receipt");
          } catch(failure) {
            receipt={status:"failed",requestedCount:searchReleaseTracks.length,completedCount:0,queuedJobs:[],skipped:[],failed:[{index:-1,trackId:"",reason:String(failure)}]};
          }
          await call("automation_layout_complete",{requestId:`release-download:${request.operationId}`,layout:receipt}).catch(()=>{});
        })();
      });
      register<{operationId:string;collectionId:string;collectionRevision:string}>("automation-local-playlist-download",request=>{
        void (async()=>{
          let receipt:AlbumBatchReceipt;
          try {
            if(!request.operationId||!request.collectionId||view!=="collections"||collectionId!==request.collectionId||activeBrowserImport)throw new Error("Loaded local playlist changed; reopen the exact saved playlist before downloading");
            const collection=collections.find(item=>item.id===request.collectionId);
            if(!collection||latestImports.some(item=>item.collectionId===request.collectionId)||remotePlaylistBindings.some(binding=>binding.collectionId===request.collectionId||binding.sourceCollectionId===request.collectionId))throw new Error("Playlist is not a saved local playlist");
            receipt=await downloadPlaylist(request.collectionId,false,request.collectionRevision,progress=>call("automation_layout_complete",{requestId:`local-playlist-download:${request.operationId}`,layout:progress}).then(()=>{})) as AlbumBatchReceipt;
            if(!receipt||typeof receipt.status!=="string")throw new Error("Playlist download action did not return a batch receipt");
          } catch(failure) {
            receipt={status:"failed",requestedCount:0,completedCount:0,queuedJobs:[],skipped:[],failed:[{index:-1,trackId:"",reason:String(failure)}]};
          }
          await call("automation_layout_complete",{requestId:`local-playlist-download:${request.operationId}`,layout:receipt}).catch(()=>{});
        })();
      });
      register<{requestId:string}>("automation-ui-navigation-cancelled", request => {
        if (activeUiNavigationRequest !== request.requestId) return;
        navigationContentObserver?.disconnect();
        navigationContentObserver = undefined;
        activeUiNavigationRequest = null;
      });
      const queueUiListenerReady=register<{requestId:string;action:QueueUiAction;context:{generation:number;queueRevision:number;entryId:string;trackId:string;rowCount:number}}>("automation-queue-ui",request=>{
        if(disposed||!/^queue-ui:[0-9a-f-]{36}$/.test(request?.requestId??""))return;
        if(queueUiController){void call("automation_layout_complete",{requestId:request.requestId,layout:{protocolVersion:1,action:request.action.action,dispatched:false,syntheticEvents:true,trustedGesture:false,movePending:true,selectedIndices:[],focusedIndex:null,rowCount:Math.min(200,queueTracks.length),errorCode:"busy",acknowledgedMoves:[],mutationState:"unchanged"}}).catch(()=>{});return;}
        const controller=new AbortController();queueUiController=controller;queueUiRequestId=request.requestId;
        const moves=queueUiMoves(request.context.queueRevision,async(from,to,expectedQueueRevision)=>{
          if(!current())throw new Error("stale");
          const ack=await nativeBridge.command({action:"reorder",from:globalQueueIndex(from,queueOffset),to:globalQueueIndex(to,queueOffset),expectedQueueRevision});
          if(!ack)throw new Error("missing acknowledgement");return ack;
        },controller.signal);
        queueUiMove=moves.move;
        const current=()=>{const snapshot=nativeSnapshot as (NativePlaybackSnapshot&{entryId?:string})|null;const valid=!disposed&&!controller.signal.aborted&&showQueue&&true&&snapshot?.status==="paused"&&snapshot.generation===request.context.generation&&snapshot.entryId===request.context.entryId&&snapshot.trackId===request.context.trackId&&(snapshot.queueRevision??-1)>=request.context.queueRevision&&(snapshot.queueRevision??Infinity)<=moves.maximumObservedRevision&&queueTotal===queueTracks.length&&queueTracks.length===request.context.rowCount;if(!valid)controller.abort();return valid;};
        void(async()=>{
          let result:QueueUiResult;
          try{
            const initiallyCurrent=current()&&nativeSnapshot?.queueRevision===request.context.queueRevision;
            await tick();
            result=await dispatchQueueUi(document,request.action,controller.signal,()=>initiallyCurrent&&current());
            result.acknowledgedMoves=[...moves.acknowledgedMoves];
            result.mutationState=result.errorCode&&moves.mutationState!=="unchanged"?"partial_or_unknown":moves.mutationState;
          }finally{if(queueUiController===controller){queueUiController=null;queueUiRequestId=null;queueUiMove=null;}}
          if(!disposed)await call("automation_layout_complete",{requestId:request.requestId,layout:result}).catch(()=>{});
        })().catch(()=>{});
      });
      const queueUiCancelListenerReady=register<{requestId:string}>("automation-queue-ui-cancelled",request=>{if(queueUiRequestId===request.requestId)queueUiController?.abort();});
      const playerPanelListenerReady = register<{requestId:string;panel:"queue"|"info"|"now-playing"|"now-playing-details"|"lyrics"|"closed"}>("automation-player-panel", request => {
        showFullscreenLyrics = request.panel === "lyrics" && Boolean(playingTrack);
        if (request.panel === "now-playing" || request.panel === "now-playing-details") { openPlayerPanel(null); showFullNowPlaying = Boolean(playingTrack); }
        else if (request.panel === "closed") { showFullNowPlaying = false; openPlayerPanel(null); }
        else if (request.panel !== "lyrics") openPlayerPanel(request.panel);
        void tick().then(async () => {
          if (request.panel === "lyrics") await tick();
          const expanded = request.panel === "now-playing" || request.panel === "now-playing-details";
          if (expanded && showFullNowPlaying && playingTrack) {
            await loadNowPlayingView().catch(() => undefined);
            await tick();
          }
          if (disposed) return;
          const view = document.querySelector<HTMLElement>(".now-playing-view");
          const cards = view?.querySelector(".cards");
          if (request.panel === "now-playing" && view) view.scrollTop = 0;
          if (request.panel === "now-playing-details") cards?.scrollIntoView({block:"start"});
          const lyrics = document.querySelector('[role="dialog"][aria-label="Fullscreen lyrics"]');
          const mounted = request.panel === "closed" ? !view && !lyrics && !showPlayingInfo && !showQueue && !showDownloads
            : request.panel === "lyrics" ? Boolean(lyrics)
            : !expanded || Boolean(view && (request.panel !== "now-playing-details" || cards));
          return call("automation_player_panel_complete", {requestId:request.requestId,panel:request.panel,status:mounted ? "complete" : "failed"});
        }).catch(()=>{});
      });
      void Promise.all([layoutListenerReady, queueUiListenerReady, queueUiCancelListenerReady, searchListenerReady, playerPanelListenerReady, navigationListenerReady, identifyListenerReady, identifyCancelListenerReady]).then(ready => { frontendListenersReady = ready.every(Boolean); publishFrontendReady(); });
      register<{stations:RadioStation[]}>("radio-stations-changed",({stations})=>{
        radioStations=stations;
        if(!stations.some(station=>station.id===selectedRadioStationId))selectedRadioStationId=stations[0]?.id??"";
      });
      register<unknown>("automation-ui-control", () => setNotice("An agent is controlling the app"));
      register<unknown>("automation-library-changed", () => { void refreshPlaylistOrganization(); void refreshRemotePlaylistBindings(); void call<typeof browserImports>("list_browser_imports").then(value => browserImports = value).catch(() => {}); void refreshFavorites().catch(()=>{}); void runPeriodicPlaylistSyncFallback(() => call<boolean>("playlist_watcher_running"), syncMirrors); requestLocalPrefixRefresh(undefined, true); });
      deferred(() => void (supports("get_automation_status") ? call<{permissions: {control: boolean; manage: boolean; uiControl?: boolean}}>("get_automation_status").then((status) => { if (status?.permissions) automationPermissions = { ...automationPermissions, ...status.permissions }; }).catch(() => {}) : undefined));

      register<{ assetId: string; inputHash?: string; version?: number; status: string; bpm?: number | null; key?: string | null; error?: string; payload?: Record<string, unknown> | null }>("analysis-progress", (status) => {
        analysisStatuses = [...analysisStatuses.filter((item) => item.assetId !== status.assetId), status];
      });
      register<null>("library-entities-refreshed", () => window.dispatchEvent(new Event("library-entities-refreshed")));
      register<Track>("library-updated", (updated) => { window.dispatchEvent(new Event("library-changed")); detailAssetRevision++; void handleLibraryUpdated(updated); });
      register<string>("asset-facts-updated",()=>{window.dispatchEvent(new Event("ownership-changed"));invalidateLegacyArtistAssets();detailAssetRevision++;void refreshCurrentAssetFiles();recheckDownloads();});
      register<{ok: boolean; status?: {warnings: string[]; pausedMirrors: string[]; sources: {collectionId?: string | null}[]}; error?: string; watcherWarnings?: string[]}>("playlist-sync", (event) => {
        if (event.status) mirrorStatus = [...event.status.warnings, ...(event.watcherWarnings ?? [])].join(" · ");
        else if (event.error) mirrorStatus = event.error;
        if (settings.playlistMirroringEnabled === false) return;
        if (event.status) { pausedMirrors = event.status.pausedMirrors; localPlaylistIds = event.status.sources.map((source) => source.collectionId).filter((id): id is string => Boolean(id)); }
        void call<Collection[]>("list_collections").then((result) => { collections = result; }).catch(() => {});
        if (view === "collections" || view === "library" || view === "favorites") requestLocalPrefixRefresh(undefined, true);
      });
      register<AutotagJob>("autotag-status", job => void (async()=>{
        void refreshTrackInfoAfterAutotag(job);
        await loadAutotagState();await refreshCurrentAssetFiles();
        if (autotagReviewId) autotagReviewAsset = await call<LocalAsset | null>("get_asset_by_id", { assetId: autotagReviewId });
        const ids=[...queueTracks.map(track=>track.id),...(playingTrack?[playingTrack.id]:[])];
        const byId=await getTracksInBatches(ids);
        if(playingTrack)playingTrack=byId.get(playingTrack.id) ?? playingTrack;
        queueTracks=queueTracks.map(track=>byId.get(track.id) ?? track);
        requestLocalPrefixRefresh(undefined,true);
      })().catch(()=>{}));
      register<CandidatePreviewStatus>("candidate-preview-status", (status) => {
        if (preview?.sessionId !== status.sessionId) return;
        paused = status.paused;  duration = status.duration;
        preview = { ...preview, canSeek: status.canSeek, canVolume: status.canVolume };
        if (status.error) {
          previewStatus = status.error;
        }
        else if (status.closed) { preview = null; paused = true; previewStatus = "Preview window closed"; }
        else previewStatus = status.paused
          ? `Paused · ${preview.provider === "youtube" ? "YouTube" : "SoundCloud"}`
          : `Playing via ${preview.provider}`;
      });
      register<BrowserStatus>("browser-status", status => {
        const protocolReady = (value: BrowserStatus | null) =>
          value?.connected === true && (value.providerProtocolVersion ?? 0) >= 2;
        const changed = protocolReady(browserStatus) !== protocolReady(status);
        browserStatus = status;
        if (changed) refreshOpenSearchSources();
      });
      register<BrowserImportResult>("browser-imported", (result) => {
        browserMessage = "Import received."; browserRequest = "";
        browserImports = [result, ...browserImports.filter((item) => item.sourceUrl !== result.sourceUrl)];
        void run(async () => { collections = await call<Collection[]>("list_collections"); await finishBrowserImport(result); });
      });
      register<{requestId: string; state: string; message: string}>("browser-import-status", (status) => {
        if (!browserRequest || browserRequest === status.requestId) browserMessage = status.message;
      });
      deferred(() => void call<SoulseekConnectionStatus & { settings: { lyricsTranslation?: { targetLanguage?: string; enabled?: boolean; provider?: "openaiCompatible" | "googleFree" | "auto" } }; lyricsTranslationCredential?: { present?: boolean }; contextLookupAvailable?: boolean }>("get_connections")
        .then((status) => {updateSoulseekConfiguration(status);lyricsTranslationLanguage=status.settings.lyricsTranslation?.targetLanguage ?? "en";lyricsTranslationEnabled=status.settings.lyricsTranslation?.enabled===true;lyricsTranslationCredentialPresent=status.settings.lyricsTranslation?.provider === "googleFree" || status.settings.lyricsTranslation?.provider === "auto" || status.lyricsTranslationCredential?.present===true;contextLookupConfigured=status.contextLookupAvailable===true;contextLookupRevision++;sourceCapabilities={soulseek:soulseekConfigured,discogs:Boolean((status.settings as {discogsEnabled?:boolean}).discogsEnabled)};})
        .catch(() => {}));
      void call<Settings>("get_settings").then((value) => {
        persistedMusicDirectory = value.musicDirectory;

        // Keep a directory the user has typed while startup settings are still resolving.
        if (!settings.musicDirectory || settings.musicDirectory === persistedMusicDirectory) settings = {...value, matchingLevel:value.matchingLevel ?? "balanced", playbackStartupTimeoutSeconds:value.playbackStartupTimeoutSeconds ?? 20};
      }).catch((e) => (error = String(e)));
      deferred(() => void call<string[]>("get_diagnostics").then((diagnostics) => {
        if (diagnostics.length) setNotice(diagnostics.join(" · "));
      }).catch((e) => (error = String(e))));
      // Browser imports only matter for the charts view and import dialogs.
      const startupBrowserRefresh = new Promise<void>(resolve => afterStartup(() => {
        if (disposed) { resolve(); return; }
        void refreshBrowser().catch((e) => (browserMessage = String(e))).finally(resolve);
      }));
      void run(async () => {
        const savedCollections = await call<Collection[]>("list_collections");
        collections = savedCollections;
        if (!collectionId && collections.length) {
          collectionId = [...collections].sort((a, b) => b.trackCount - a.trackCount)[0].id;
        }
        if (startupNavigationRequest === navigationRequest && view === "charts") await startupBrowserRefresh;
        if (startupNavigationRequest === navigationRequest && view === "charts" && browserImports.length) {
          await openBrowserImport(browserImports[0]);
        } else if (startupNavigationRequest === navigationRequest && view === "charts") {
          await loadGenres();
          if (genreUrl) {
            const savedSnapshots = await call<Chart[]>("list_snapshots", { providerId: provider, url: genreUrl });
            if (startupNavigationRequest === navigationRequest && view === "charts") {
              snapshots = savedSnapshots;
              if (snapshots.length) await loadSnapshot(snapshots[0].id, startupNavigationRequest);
            }
          }
        }
      });
      void listen<string>(
        "provider-warning",
        (e) => (setNotice(String(e.payload))),
      )
        .then((fn) => {
          if (disposed) fn();
          else unlistenWarning = fn;
        })
        .catch((e) => (error = String(e)));
      void listen<DownloadJob>(
        "download-progress",
        (e) => {
          const index = jobs.findIndex((job) => job.id === e.payload.id);
          const previous = jobs[index];
          const { outputPath, state } = e.payload;
          const completed = state === "completed" &&
            (previous?.state !== "completed" || previous.outputPath !== outputPath);
          rememberDownloadJob(e.payload);
          if (outputPath && completed) {
            void refreshTrackInfoAfterPublication(outputPath);
            if (outputPath === previous?.outputPath && visibleDownloadPaths.includes(outputPath)) {
              requestDownloadPresence();
            }
          }
        },
      )
        .then((fn) => {
          if (disposed) fn();
          else unlisten = fn;
        })
        .catch((e) => (error = String(e)));
    }
    return () => {

      disposed = true;
      publishStartupMaintenanceReady = undefined;
      window.removeEventListener("focus", refreshOpenSearchSources);
      window.removeEventListener("focus", recheckDownloads);
      document.removeEventListener("visibilitychange", recheckDownloads);
      clearInterval(downloadsAvailabilityTimer);
      queueUiController?.abort();
      artworkDisplayActive = false; artworkDisplayCache.clear(); artworkDisplayUrls = {};
      if (desktop()) void call("set_automation_frontend_ready", {ready:false}).catch(()=>{});
      nativeBridge.dispose();
      if (retryPlaybackStartup === retryPlayback) retryPlaybackStartup = null;
      stopBatchMatching();
      unlisten?.();
      unlistenWarning?.();
      extraListeners.forEach((fn) => fn()); clearInterval(browserTimer); clearInterval(syncTimer); clearInterval(automationTimer);
      clearTimeout(autoTimer);
      nextPreviewRequest();
      };
  }
  onMount(() => {
    startupMark("shell.mounted");
    let canceled = false;
    let cleanup: (() => void) | undefined;
    let attempt = 0;
    const start = (hydration: Promise<boolean>) => {
      const currentAttempt = ++attempt;
      void startAfterBackupHydration(
        async () => (await hydration) && !canceled && currentAttempt === attempt,
        () => {
          if (canceled) return;
          lyricsTiming.hydrateFromStorage(backupStartupReadStorage);
          hydrateStoredFrontendFlags();
          loadStreamMediaAnalysisRestorePolicy();
          backupHydrationReady = true;
          retryBackupStartup = null;
          cleanup = initializeAppLifecycle();
          if (startupWarning) setNotice(startupWarning);
        },
      ).then(ready => {
        if (!ready && !canceled && currentAttempt === attempt) backupHydrationReady = false;
      });
    };
    retryBackupStartup = () => {
      backupHydrationError = null;
      backupHydrationFailureKind = null;
      start(applyPendingBackupFrontendPreferences());
    };
    start(backupFrontendHydration);
    return () => { canceled = true; attempt++; retryBackupStartup = null; cleanup?.(); };
  });


  let artistLinkingRevision = $state(0);
  const artistLinkingPreset = $derived(settings.artistLinking?.preset ?? "balanced");
  async function saveArtistLinking(patch: Partial<NonNullable<Settings["artistLinking"]>>) {
    settings.artistLinking = { preset: "balanced", ...settings.artistLinking, ...patch };
    await saveSettingsFields(["artistLinking"], "Artist linking settings saved.");
    artistLinkingRevision++;
  }

  const showProviderCounts = $derived(settings.showProviderCounts !== false);
  // Playback state changes every track; keep it out of artistPageProps so the
  // other props (and their closures) keep identity and the discography does not re-render.
  const artistPlaybackProps = $derived({ playingTrack, bufferingTrack: loadingPlaybackTrack, paused });
  const artistPageProps = $derived({
    artistLinkingRevision,
    showProviderCounts,
    onTrackAlbum: (track: Track) => void openTrackAlbum(track), showSearchResultsButton: false,
    activeTrack: activeArtistTrack, artistName: activeArtistName, initialArtistRef: activeArtistRef, linkedArtistRefs, artistProviderOnly,
    findNameOnlyArtist: (name: string, songTitle: string | null | undefined, signal: AbortSignal) => resolveNameOnlyArtist(name, songTitle, {
      providers: NAME_FALLBACK_PROVIDERS.filter(provider => provider === "musicbrainz" || availableSources.some(source => source.id === provider && source.enabled !== false)),
      suggest: (provider, query, lookupSignal) => artistNavigationReads.read<ArtistSearchResult[]>("catalog_artist_suggestions", { provider, query }, lookupSignal),
      titles: async artist => {
        const [top, releases] = await Promise.all([
          artist.provider === "musicbrainz" ? Promise.resolve(null) : call<ArtistTrackPage>("get_artist_top_tracks", { artist, cursor: null }).catch(() => null),
          call<ArtistReleasePage>("get_artist_discography", { artist, cursor: null }).catch(() => null),
        ]);
        return [...(top?.items ?? []).map(track => track.title), ...(releases?.items ?? []).map(release => release.title)];
      },
    }, signal),
    // The upgrade replaces the name-only page: no extra history entry.
    onUpgradeArtist: (result: { artist: ArtistRef; linked: ArtistRef[]; name: string }) => {
      const history = backRoutes;
      void discoverArtistRef(result.artist, "overview", result.linked, result.name, false, null, true).finally(() => { backRoutes = history; });
    },
    corroborateArtist: desktop() ? (seed: ArtistCorroborationSeed, provider: ArtistProvider, signal: AbortSignal) =>
      artistNavigationReads.read<ArtistCorroboration>("catalog_artist_corroborate", { seed, provider }, signal) : undefined,
    loadArtistOverrides: desktop() ? (artist: ArtistRef) =>
      call<import("./lib/artist-corroboration").ArtistOverrides>("get_artist_overrides", { artist }) : undefined,
    setArtistOverride: desktop() ? (artist: ArtistRef, target: ArtistRef, decision: import("./lib/artist-corroboration").ArtistOverrideDecision) =>
      call<import("./lib/artist-corroboration").ArtistOverrides>("set_artist_override", { artist, target, decision }) : undefined,
    bandcampTrackOrigin: artistBandcampOrigin && artistBandcampOrigin.trackId === activeArtistTrack?.id ? artistBandcampOrigin : null,
    onRetrySpotifyArtist: activeArtistTrack?.id === spotifyArtistRetryTrackId ? () => {
      if (activeArtistTrack) void discoverArtist(activeArtistTrack);
    } : undefined,
    groupUnspecifiedReleaseTypes: settings.groupUnspecifiedReleaseTypes !== false,
    artistBiographySourceOrder: settings.artistBiographySourceOrder, artistImageSourceOrder: settings.artistImageSourceOrder,
    initialSection: artistSection, scrollRestore: artistScrollRestore, restoringNavigationSnapshot: restoringNativeArtistSnapshot,
    onScroll: (position: number) => artistScroll = position,
    onSectionChange: (section: string) => { if (artistSection !== section) { rememberRoute(); if (!restoringRoute) restoreArtistScroll(0); } artistSection = section as typeof artistSection; },
    onArtistSelected: (artist: ArtistRef | null, name?: string, recordRoute = true) => { if (activeArtistRef?.id === artist?.id && activeArtistRef?.provider === artist?.provider) { if (name && !activeArtistName) activeArtistName = name; return; } if (recordRoute) rememberRoute(); if (!restoringRoute) restoreArtistScroll(0); activeArtistRef = artist; linkedArtistRefs = []; activeArtistName = name ?? ""; },
    localTracks: [], libraryServers, onLoadLocalAssetsPage: getArtistLocalAssetsPage, onPlayLocalView: playArtistLibraryView,
    searchArtists, getArtistProfile: getArtistPageProfile, prepareArtistProfileTopTracks, getArtistReleases, getReleaseEditions, getReleaseTracks, getArtistTracks, getArtistTopTracks,
    onCancelBandcampReads: () => bandcampArtistReads.cancelAll(),
    albumPlaybackSourceOrder: [
      settings.preferredStreamingSource,
      ...(settings.streamingFallbackEnabled ? settings.streamingFallbackSources ?? [] : []),
    ].filter((source): source is string => Boolean(source)),
    bandcampPlaybackEnabled: availableSources.find(source => source.id === "bandcamp")?.playbackEnabled !== false,
    enrichReleaseIdentity: (releases: readonly ArtistReleaseRef[], signal?: AbortSignal) => {
      const args = { releases: releases.map(({ release, sourceUrl }) => ({ ...release, sourceUrl })) };
      return signal
        ? artistReleaseReads.read<Record<string, string[]>>("catalog_search_release_links", args, signal)
        : call<Record<string, string[]>>("catalog_search_release_links", args);
    },
    getArtistCollaborations, resolveRecordingMetadata, onApplyMetadata: applyArtistMetadata,
    onPlayTrack: playArtistTrack, onAddAlbumToPlaylist: addAlbumToPlaylist, onSaveAlbumToLibrary: saveReleaseToLibrary,
    onBrowseArtistProvider: browseArtistProvider,
    artistSearchProviders: availableSources.filter(source => source.kinds?.includes("artist")),
    onOpenArtistProvider: (artist: ArtistRef, name: string) => void discoverArtistRef(artist, artistSection === "releases" || artistSection === "tracks" ? artistSection : "overview", [], name, true),
    onShowMergedArtist: () => {
      if (!artistProviderOnly) return;
      rememberRoute();
      artistProviderOnly = false;
    },
    onDownloadAlbum: (items: Track[], release: ArtistReleaseRef) => queueReleaseDownload(items, release),
    onSearchAlbumYouTube: (release: ArtistReleaseRef) => void openRegularYouTubeSearch(youtubeSearchText(release.title, release.credits.map(credit => credit.name).join(" "))),
    onSearchAlbumSoulseek: (release: ArtistReleaseRef) => openSoulseekAlbumSearch(release), soulseekSearchAvailable: soulseekAlbumSearchAvailable,
    onQueueTracks: queueArtistTracks,
    onTrackContext: (track: Track, event: MouseEvent) => { actionAnchor = { x: event.clientX, y: event.clientY }; actionTrack = track; },
    onDownloadTrack: (track: Track) => openDownloadChooser(track), onFavoriteTrack: (track: Track) => void favorite(track),
    onAddTrackToPlaylist: addArtistTrack, onAddSelectedToPlaylist: addTracksToPlaylist, onArtistNavigate: discoverRelatedArtist,
    onOpenAlbumPage: (release: ArtistReleaseRef) => void openSpotifyAlbum(release.release.id, release.title),
    onOpenDiscogsRelease: (ref: { kind: "release" | "master"; id: string }, title: string) => void openSearchAlbum({ release: { provider: "discogs", id: ref.id }, title: title || "Release", sourceUrl: `https://www.discogs.com/${ref.kind}/${ref.id}`, tracks: [], credits: [] }, null),
    onSearchCatalogByName: searchArtistCatalogByName,
  });

  const searchPanelProps = $derived({
    showProviderCounts,
    searchSuggestionsEnabled: settings.searchSuggestionsEnabled !== false,
    startupReadStorage: backupStartupReadStorage,
    searchArtists: (value: string) => searchArtists(value, 1, 6).then(page => page.results),
    federatedArtistSuggestions: desktop() ? federatedArtistSuggestions : undefined,
    loadArtistProfile: loadArtistProfileArtwork,
    onTrackAlbum: (track: Track, fromLibrary?: boolean) => void openTrackAlbum(track),
    navigationSnapshotKey: searchNavigationSnapshotKey,
    automationSearch, automationSearchCancelled,
    onAutomationSearchComplete: completeAutomationSearch,
    playingTrack, bufferingTrack: loadingPlaybackTrack,
    playingTrackId: playingTrack?.id ?? "", bufferingTrackId: loadingPlaybackTrack?.id ?? "",
    paused, onRemoteResult: (row: SearchRow) => void openRemoteSearchResult(row),
    onAddRemotePlaylist: addRemoteSearchPlaylist,
    onOpenBandcampPlaylist: (url: string) => void openBandcampPlaylist(url),
    onOpenSpotifyLink: (link: SpotifyLink) => void openSpotifyLink(link),
    onPlaylistTracks: addTracksToPlaylist, onQueueTracks: queueArtistTracks,
    onFavorite: (track: Track) => void favorite(track), availableSources, query,
    searchPreset: catalogSearchRequest ? { sourceId: catalogSearchSource, kind: catalogSearchKind, requestId: catalogSearchRequest } : undefined,
    onQueryChange: (value: string) => query = value, sourceCapabilities,
    onArtist: (artist: ArtistRef, name?: string, linked?: readonly ArtistRef[], artworkUrl?: string | null) => void discoverArtistRef(artist, "overview", linked, name, false, artworkUrl),
    onArtistTrack: (track: Track) => void discoverArtist(track),
    onSearchAlbumYouTube: (title: string, artist?: string | null) => void openRegularYouTubeSearch(youtubeSearchText(title, artist)),
    onDownloadAlbum: downloadSearchAlbum,
    onSearchAlbumSoulseek: soulseekAlbumSearchAvailable
      ? (release: ArtistReleaseRef) => void openSoulseekAlbumSearch(release).catch(failure => setNotice(String(failure)))
      : undefined,
    onAlbum: (release: ArtistReleaseRef) => void openSearchAlbum(release),
    onPlay: (track: Track, list?: Track[], index?: number) => void startPreview(track, false, false, list ?? [track], index ?? 0),
    onDownload: (track: Track) => void openDownloadChooser(track),
    onDownloadTracks: async (items: Track[]) => {
      const receipt = await queueSelected(items, undefined, "slskd");
      if (receipt.status === "busy") setNotice("Another download batch is already being queued.");
    },
    onNext: (track: Track) => queueArtistTracks([track], "next"),
    onQueue: (track: Track) => queueArtistTracks([track], "append"),
    onContext: (track: Track, event: MouseEvent, actions?: SearchTrackActions) => {
      searchTrackMenu = actions ? { trackId: track.id, actions } : null;
      actionTrack = track;
      actionAnchor = { x: event.clientX, y: event.clientY };
    },
    onPlayChapter: playChapter, onQueueChapter: queueChapter,
    onInspectedChapters: rememberInspectedSearchChapters,
    onDownloadChapter: (parent: Track, candidate: Candidate, chapter: Chapter) => void downloadChapter(parent, candidate, chapter),
    onInfoChapter: (parent: Track, candidate: Candidate, chapter: Chapter) => { const virtual = virtualChapterTrack(parent, candidate, chapter); if (virtual) searchMoreInfo(virtual, candidate, chapter.title); },
  });
  const radioViewProps = $derived({
    onAddSelectedToPlaylist: addTracksToPlaylist, onTrackAlbum: (track: Track) => void openTrackAlbum(track),
    currentStationMetadata: (playingTrack?.provenance as { radioMetadata?: RadioTrackMetadata } | undefined)?.radioMetadata ?? null,
    onIdentifyPlayingStation: () => identifyPlayingRadio(), identifyingPlayingStation: radioRecognizing,
    playingTrack, bufferingTrack: loadingPlaybackTrack,
    onInfoTrack: (track: Track) => openPlayerPanel("info", track),
    onOpenHistory: (stationId: string) => { historyQuery = ""; historyProvider = "radio"; historyStationId = stationId; historyFrom = ""; historyTo = ""; historyOrder = "newest"; historySortField = "sourceOrder"; historySortDirection = "desc"; void navigate("history"); },
    favoriteTrackIds, onPlayTrack: (track: Track, list: Track[], index: number) => void startPreview(track, false, false, list, index),
    onDownloadTrack: (track: Track) => void openDownloadChooser(track), onFavoriteTrack: (track: Track) => void favorite(track),
    onQueueTracks: queueArtistTracks, onAddTrackToPlaylist: addArtistTrack,
    savedStations: radioStations, stationNames: Object.fromEntries(radioStations.map(station => [station.id, station.name])),
    selectedStationId: selectedRadioStationId,
    onStationsChanged: (stations: RadioStation[]) => { const added = stations.find(station => !radioStations.some(existing => existing.id === station.id)); radioStations = stations; if (added) selectedRadioStationId = added.id; else if (!stations.some(station => station.id === selectedRadioStationId)) selectedRadioStationId = stations[0]?.id ?? ""; },
    onPlayStation: playRadioStation, playOnStationClick: settings.playRadioOnClick === true,
    onArtist: (track: Track) => void discoverArtist(track),
    onTrackContext: (track: Track, event: MouseEvent) => { actionTrack = track; actionAnchor = { x: event.clientX, y: event.clientY }; },
    playingStationId: !paused ? playingRadioStation?.id ?? "" : "",
  });
  const remotePlaylistDetailProps = $derived({
    playingTrack, bufferingTrack: loadingPlaybackTrack, provider, playlistUrl: remotePlaylistUrl, call, showBack: false,
    onBrowseOwner: openRemoteOwnerProfile, onAddSelectedToPlaylist: addTracksToPlaylist,
    onImported: remotePlaylistsImported,
    playingTrackId: playingTrack?.id ?? "", bufferingTrackId: loadingPlaybackTrack?.id ?? "", paused,
    onPlay: async (track: Track, list: Track[], index: number) => { await startPreview(track, false, false, list, index); },
    onQueue: (track: Track) => queueArtistTracks([track], "append"), onNext: (track: Track) => queueArtistTracks([track], "next"), onQueueTracks: queueArtistTracks,
    onDownload: openDownloadChooser, onFavorite: favorite, onPlaylist: addArtistTrack, onArtist: discoverArtist,
    onAlbum: (track: Track) => void openTrackAlbum(track), onInfo: (track: Track) => void openPlayerPanel("info", track),
    onContext: (track: Track, event: MouseEvent) => { actionTrack = track; actionAnchor = { x: event.clientX, y: event.clientY }; },
  });
  const remotePlaylistsProps = $derived({
    call, initialProvider: provider, initialOwner: remoteOwner, profileOnly: true,
    onOpenPlaylist: (source: "spotify" | "youtube", url: string) => void openRemotePlaylist(source, url),
    onBrowseOwner: openRemoteOwnerProfile, onImported: remotePlaylistsImported,
    playingTrack, bufferingTrack: loadingPlaybackTrack,
    playingTrackId: playingTrack?.id ?? "", bufferingTrackId: loadingPlaybackTrack?.id ?? "", paused,
    onPlay: async (track: Track, list: Track[], index: number) => { await startPreview(track, false, false, list, index); },
    onQueue: (track: Track) => queueArtistTracks([track], "append"),
    onNext: (track: Track) => queueArtistTracks([track], "next"), onQueueTracks: queueArtistTracks,
    onDownload: openDownloadChooser, onFavorite: favorite, onPlaylist: addArtistTrack,
    onAddSelectedToPlaylist: addTracksToPlaylist, onArtist: discoverArtist,
    onAlbum: (track: Track) => void openTrackAlbum(track), onInfo: (track: Track) => void openPlayerPanel("info", track),
    onContext: (track: Track, event: MouseEvent) => { actionTrack = track; actionAnchor = { x: event.clientX, y: event.clientY }; },
  });
  // ---- Phone layout (single breakpoint, see phone-layout.css) -----------------
  $effect(() => { const failure = webDevice.error; if (failure) { error = failure; untrack(() => { webDevice.error = ""; }); } });
  /** The station's own page (Library → Radio). Used wherever the station name is what is shown. */
  /** Any in-app navigation from Now Playing / full-screen leaves it (and exits document fullscreen via the immersive effect), so the destination is visible. */
  function leaveNowPlaying() {
    if (!showFullNowPlaying && !immersedNowPlaying) return;
    if (phone) closePhonePlayer(); else showFullNowPlaying = false;
  }
  function openPlayingRadioStation() {
    const station = playingRadioStation;
    if (!station) return;
    if (phone) closePhonePlayer(); else showFullNowPlaying = false;
    openRadioStation(station);
  }
  function openPlayingArtist() {
    if (!playingTrack) return;
    // A live station without an identified song: the "artist" shown is the station, not a musician.
    if (liveRadioPlayback && playingRadioStation && !currentRadioSong?.artist) { openPlayingRadioStation(); return; }
    const track = showSetTitleChoice && playbackDisplay.title === "full" ? playingTrack : expandedPlayingTrack ?? playingTrack;
    const displayArtist = showSetTitleChoice ? playerDisplayText.artist : track.artist;
    const unbound = displayArtist !== track.artist || activeRecordingMatch?.assessment.relationship === "alternative";
    if (phone) closePhonePlayer(); else showFullNowPlaying = false;
    void discoverArtist(unbound ? { ...track, artist: displayArtist, provider: "unknown", providerId: "" } : track, { resolveFromRecording: true });
  }
  function openPlayingArtistNamed(name: string) {
    const track = expandedPlayingTrack ?? playingTrack;
    if (!track) return;
    showFullNowPlaying = false;
    void discoverArtist(performerNameTrack(track, name), { resolveFromRecording: true });
  }
  const playingAlbumTarget = $derived.by(() => {
    const track = playbackActionTrack ?? playingTrack;
    return track && activeRecordingMatch?.assessment.relationship !== "alternative" && trackAlbumTarget(track) ? track : null;
  });
  const phonePlayingAlbumCaption = $derived.by(() => {
    const album = playingAlbumTarget?.album;
    if (!album) return "";
    // Internet radio (and sloppy tags) repeat the artist or the title as the album: show it once.
    if (normalizeArtistLookup(album) === normalizeArtistLookup(playerArtistLine.full) || normalizeArtistLookup(album) === normalizeArtistLookup(playerDisplayText.title)) return "";
    const decorated = album.trim().match(/^[►▶][\uFE0E\uFE0F]?\s+([^|]+?)\s+\|\s+([^|]+?)(?:\s+\|\s+([^|]+))?$/u);
    if (!decorated || normalizeArtistLookup(decorated[2]) !== normalizeArtistLookup(playerArtistLine.full)) return album;
    const [, title, , label] = decorated;
    return label?.trim() ? `${title} | ${label.trim()}` : title;
  });
  function openPlayingAlbum() {
    const track = playingAlbumTarget;
    if (!track) return;
    if (phone) closePhonePlayer(); else showFullNowPlaying = false;
    void openTrackAlbum(track, { allowExternal: false });
  }
  const phoneNowPlaying = $derived(phone && showFullNowPlaying);
  let trackTools = $state<HTMLDivElement>();
  let phoneMoreOpen = $state(false), phoneToolsOpen = $state(false);
  import PhoneOutput from "./PhoneOutput.svelte";
  import PhoneSheet from "./PhoneSheet.svelte";
  import MenuIcon from "./MenuIcon.svelte";
  let playlistSelectRequest = $state(0);
  import { edgeSwipeBack, motionKind, playPageMotion } from "./lib/phone-motion";
  import { WEB_CLIENT } from "./lib/server-version";
  import { defaults, readSection, startupSection, readTabs, savePreference, sectionIds, sectionKey, sections, tabKey, type PhoneTab, type Section } from "./lib/phone-navigation";
  type PhoneTabId = "library" | "search" | "settings";
  let phonePlaylistFilter = $state("");
  let phoneSheetMode = $state<"more" | "playlists">("playlists");
  let lastPhoneTab = $state<PhoneTabId>("library");
  let phoneTabs = $state<PhoneTab[]>(defaults);
  let phoneSection = $state<Section>("playlists");
  // Playlists and stations share the library route with Tracks. Keep the displayed
  // list in history, independently of the last choice in the dropdown.
  let phoneListing = $state<Section>("tracks");
  /** Phone Library tab: the section list is the tab's first page; sections open above it. The section underneath stays mounted, so its scroll is kept. */
  let phoneHome = $state(true);
  let pinPage = $state<PhoneTab | null>(null);
  let historyMenuAnchor = $state<{ left: number; right: number; top: number; bottom: number } | null>(null);
  let sharing = $state<"off" | "sharing" | "party">("off");
  const webDownloads = $derived(Boolean(serverClient()) && !capabilities().tauri);
  const runningDownloads = $derived(webDownloads
    ? serverDownloads.items.filter(item => isActivePhase(item.phase)).length
    : jobs.filter(job => !["completed", "failed", "cancelled", "waiting_for_source", "interrupted"].includes(job.state)).length);
  const failedDownloads = $derived(webDownloads
    ? serverDownloads.items.filter(item => item.phase === "failed" || item.phase === "partial")
    : jobs.filter(job => job.state === "failed"));
  let seenFailures = $state(loadSeenFailures());
  const failedIds = $derived(failedDownloads.map((job) => String(job.id)));
  const failedNoticeIds = $derived(unseenFailures(failedIds, seenFailures));
  function markFailuresSeen(ids: readonly string[]) {
    if (!ids.length) return;
    seenFailures = new Set([...seenFailures, ...ids]);
    saveSeenFailures(seenFailures);
  }
  async function openFailedDownloads() {
    markFailuresSeen(failedNoticeIds);
    await phoneOpen("library", () => openHomeSection("downloaded"));
  }
  $effect(() => {
    const ids = failedNoticeIds;
    if (!ids.length) return;
    const timer = setTimeout(() => markFailuresSeen(ids), FAILED_NOTICE_MS);
    return () => clearTimeout(timer);
  });
  const phoneViewTab = $derived<PhoneTabId | null>(view === "search" ? "search" : view === "settings" ? "settings"
    : ["library","directory-browser","radio","history","favorites","collections","downloads"].includes(view) ? "library" : null);
  const phoneRoot = $derived.by((): Section | null => {
    if (view === "history") return "history";
    if (view === "directory-browser") return "folders";
    if (view === "collections" && collectionId === DOWNLOADS_PLAYLIST_ID) return "downloaded";
    if (view === "library" && !libraryBrowser.entity) {
      if (libraryBrowser.tab === "tracks" && ["playlists","radio"].includes(phoneListing)) return phoneListing;
      if (sectionIds.includes(libraryBrowser.tab as Section)) return libraryBrowser.tab as Section;
    }
    return null;
  });
  const phoneHomeShown = $derived(phone && phoneHome && phoneRoot !== null && !(guestLibraryPending || guestLibraryAccess));
  // These views repeat the compact shell's identity in their detail banner.
  // Keep generic route labels and provider context when they differ.
  const detailBannerName = $derived(
    phoneHomeShown || showQueue ? null
      : view === "library" && (libraryBrowser.entity?.kind === "artist" || libraryBrowser.entity?.kind === "album") ? libraryBrowser.entity.name
      : view === "artist" && activeArtistRef && !spotifyArtistId && !spotifyAlbumId ? activeArtistName
      : view === "radio" && selectedRadioStationId ? radioStations.find(station => station.id === selectedRadioStationId)?.name ?? null
      : null
  );
  $effect(() => { if (phone && phoneHome && phoneRoot === null && !restoringRoute) untrack(() => { phoneHome = false; }); });
  /** Open a section from the Library list; Back returns to the list. */
  async function openHomeSection(id: Section) {
    if (id === "downloaded" && (webDownloads || phone)) { openPlayerPanel("downloads"); void refreshJobs(); return; }
    const home = captureRoute();
    const before = backRoutes;
    await openSection(id, true);
    backRoutes = [...before.slice(-99), home]; forwardRoutes = [];
  }
  /** The page the header's ⋯ sheet belongs to (null where there is none). */
  const phonePage = $derived.by((): PhoneTab | null => {
    if (showQueue) return { id: "queue", label: "Queue" };
    if (phoneRoot) return { id: phoneRoot, label: sections[phoneRoot] };
    if (view === "radio" && selectedRadioStationId) return { id: "station:" + selectedRadioStationId, label: activeWorkspaceLabel };
    if (view === "library" && libraryBrowser.entity?.id) return { id: (libraryBrowser.entity.kind === "album" ? "album:" : "artist:library:") + libraryBrowser.entity.id, label: libraryBrowser.entity.name };
    if (view === "artist" && activeArtistRef && !spotifyAlbumId && !spotifyArtistId) return { id: `artist:${activeArtistRef.provider}:${activeArtistRef.id}`, label: activeArtistName || "Artist" };
    if (view === "favorites" || view === "collections" || (view === "charts" && activeBrowserImport)) return { id: "playlist:" + (view === "favorites" ? "favorites" : view === "charts" ? activeBrowserImport!.collectionId : collectionId), label: pageHeading };
    return null;
  });
  const phoneTab = $derived(phoneMoreOpen ? "library"
    : phoneTabs.find(tab => tab.id === phonePage?.id)?.id ?? phoneViewTab ?? lastPhoneTab);
  $effect(() => { if (phoneViewTab) lastPhoneTab = phoneViewTab; });
  function setPhoneTabs(next: PhoneTab[]) {
    phoneTabs = next;
    savePreference(tabKey, JSON.stringify(next));
  }
  onMount(() => { const open = () => openPageOptions(); window.addEventListener(PAGE_OPTIONS_EVENT, open); return () => window.removeEventListener(PAGE_OPTIONS_EVENT, open); });
  function openPageOptions() { if (phone && phonePage && !phoneHomeShown) pinPage = phonePage; }
  const phoneTrackListNavigation = $derived(phone && !phoneHomeShown && view === "library" &&
    !mediaServerScope && libraryBrowser.tab === "tracks" && !libraryBrowser.entity);
  const phoneListOwnsNavigation = $derived(phone && !phoneHomeShown && !autotagReviewId && (
    phoneRoot === "playlists" || phoneRoot === "radio" ||
    (view === "library" && (!mediaServerScope || mediaServerStatus(mediaServerScope)?.visible)) || playlistHeroVisible ||
    view === "artist" || view === "history" || (view === "source-browser" && Boolean(remotePlaylistUrl))
  ));
  const hideDesktopListTitle = $derived(!phone && (
    view === "library" || view === "artist" || view === "radio" || view === "history" ||
    (view === "source-browser" && Boolean(remotePlaylistUrl))
  ));
  /** Deletes the WHOLE listening history (not just the filtered view), after an explicit confirmation with the real total and an Export-first option. */
  async function clearListeningHistory() {
    pinPage = null;
    let total = 0, totalKnown = false;
    try {
      const all = await call<{ total: number }>("search_playback_history", { options: { limit: 1, offset: 0 } });
      total = all.total; totalKnown = true;
    } catch { /* the unfiltered total is unknown: the dialog says so instead of showing a filtered count */ }
    const filtered = Boolean(historyQuery || historyProvider || historyStationId || historyFrom || historyTo || historyDownloadAvailability !== "all");
    // Without the unfiltered total, never show the filtered number as if it were everything.
    const count = totalKnown ? (total === 1 ? "1 play" : `${total.toLocaleString()} plays`) : "";
    const confirmed = await confirmDialog(
      `This permanently deletes ALL of your listening history${count ? ` (${count})` : ""}${filtered ? ", including plays hidden by the current search and filters" : ""}. It cannot be undone. Export the history first if you may want it back.`,
      { title: "Delete all listening history?", confirmLabel: count ? `Delete ${count}` : "Delete all history", danger: true, extra: { label: "Export first…", run: () => { showPortableHistory = true; } } },
    );
    if (!confirmed) return;
    await run(async () => {
      await call("clear_playback_history");
      await loadHistory();
      setNotice("Listening history deleted.");
    });
  }
  async function openSection(id: Section, remember = true) {
    if (id === "downloaded" && (webDownloads || phone)) {
      openPlayerPanel("downloads");
      return;
    }
    if (remember) {
      phoneSection = id;
      savePreference(sectionKey, id);
    }
    if (id === "folders") {
      directoryBrowserVisited = true;
      await navigate("directory-browser");
    } else if (id === "downloaded") {
      await openPlaylist(DOWNLOADS_PLAYLIST_ID);
    } else if (id === "history") await navigate("history");
    else {
      if (view !== "library" || librarySource !== "all") await chooseLibrarySource("all");
      const tab = id === "playlists" || id === "radio" ? "tracks" : id;
      if (libraryBrowser.tab !== tab || libraryBrowser.entity) switchLibraryTab(tab);
      phoneListing = id;
    }
    if (phone) phoneHome = false;
  }
  const launchedOnPhone = isPhone();
  let initializedPhone = false;
  $effect(() => {
    if (initializedPhone || !phone || startupPending || startupLibraryPagePending) return;
    initializedPhone = true;
    phoneTabs = readTabs();
    untrack(() => {
      if (!capabilities().guest && !webDownloads) void refreshJobs(true);
      phoneSection = startupSection();
      if (launchedOnPhone && !backRoutes.length && view === "library" && !libraryBrowser.entity && libraryBrowser.tab === "tracks") {
        void openSection(phoneSection, false).then(() => { backRoutes = []; phoneHome = true; });
      }
    });
  });
  async function phoneSettings(category?: SettingsCategory, target?: string) {
    // No category = the Settings home list; a category (deep link) opens that page.
    await phoneOpen("settings", async () => { await navigate("settings"); if (category) await openSettingsCategory(category, target); else settingsHome = true; });
  }
  /** The one place sharing and parties are controlled: Settings → Devices and Sharing. */
  function openShareSettings() {
    if (showFullNowPlaying) closePhonePlayer();
    const caps = capabilities();
    if (!(caps.tauri || inAndroidApp() || (caps.web && !caps.guest))) return;
    if (phone) void phoneSettings("connections", "devices-sharing-title");
    else void navigate("settings").then(() => openSettingsCategory("connections", "devices-sharing-title"));
  }
  const sidebarAccountPlaylists = $derived(webDevice.active?.guest
    ? { spotify: webDevice.me?.permissions?.spotify === "playlists", youtube: webDevice.me?.permissions?.youtube === "playlists" }
    : sidebarLayout.showAccountPlaylists);
  async function openPin(id: string) {
    if (sectionIds.includes(id as Section)) await openSection(id as Section, false);
  }
  /** Search keeps its page and history. An explicit Library tap always opens its section home. */
  const phoneTabStacks = new Map<PhoneTabId, { route: Route; back: Route[]; forward: Route[] }>();
  /** A route that is a page opened inside its tab (an album or artist page), not the tab's first page. */
  const isTabSubPageRoute = (route: Route) => Boolean(route.searchReleaseSnapshotKey) || route.view === "artist";
  function savePhoneTabStack(tab: PhoneTabId) {
    if (!usableTabStack({ route: captureRoute(), back: backRoutes, forward: forwardRoutes }, isTabSubPageRoute)) { phoneTabStacks.delete(tab); return; }
    phoneTabStacks.set(tab, { route: captureRoute(), back: [...backRoutes], forward: [...forwardRoutes] });
  }
  import { trackTabScroll } from "./lib/tab-scroll";
  let tabScroll: ReturnType<typeof trackTabScroll> | undefined;
  $effect(() => {
    if (!mainElement) return;
    // Track in either layout so narrowing an already-scrolled desktop retains its owners.
    const tracker = trackTabScroll(mainElement);
    tabScroll = tracker;
    return () => { tracker.destroy(); if (tabScroll === tracker) tabScroll = undefined; };
  });
  function scrollPhoneTabToTop(): boolean {
    return tabScroll?.scrollToTop() ?? false;
  }
  /** Leaving a tab for another one from a sheet: park this tab's history and start the new tab with its own. */
  async function phoneOpen(tab: PhoneTabId, open: () => unknown) {
    const leaving = untrack(() => phoneViewTab ?? lastPhoneTab);
    const switching = phone && leaving !== tab;
    if (switching) { savePhoneTabStack(leaving); backRoutes = []; forwardRoutes = []; }
    await open();
    if (switching && !restoringRoute) { backRoutes = []; forwardRoutes = []; }
  }
  function openPhoneLibraryHome() {
    phoneMoreOpen = false;
    phoneToolsOpen = false;
    pinPage = null;
    if (showFullNowPlaying) closePhonePlayer();
    if (showQueue || showPlayingInfo) openPlayerPanel(null);
    if (phoneHomeShown && !restoringRoute) { scrollPhoneTabToTop(); return; }

    const leaving = untrack(() => phoneViewTab ?? lastPhoneTab);
    // Do not overwrite a saved Search route with a half-restored snapshot.
    if (leaving !== "library" && !restoringRoute) savePhoneTabStack(leaving);
    // A tab tap is new navigation, even if the old route is still loading.
    // Invalidate its continuations before showing home; no extra tap is needed.
    routeRestorationEpoch++;
    restoringRoute = false;
    restoringNativeArtistSnapshot = false;
    navigationRequest++;
    historyRequest++;
    localPageRequest++;
    cancelAlbumLookup();
    phoneTabStacks.delete("library");
    backRoutes = []; forwardRoutes = [];
    if (phoneRoot === null) {
      librarySource = "all";
      libraryBrowser = initialLibraryBrowserState();
      phoneListing = "playlists";
      // navigate sets the route before its first await. Show the home list now,
      // independently of any data fetch for the section underneath it.
      phoneHome = true;
      void navigate("library", false);
    } else {
      // Existing section roots can stay mounted with their scroll position.
      phoneHome = true;
    }
    if (mainElement) mainElement.scrollTop = 0;
  }
  async function selectPhoneTab(tab: string) {
    if (tab === "library") { openPhoneLibraryHome(); return; }
    if (restoringRoute) return;
    if (tab === "settings") {
      phoneMoreOpen = false;
      if (showFullNowPlaying) showFullNowPlaying = false;
      if (showQueue || showPlayingInfo) openPlayerPanel(null);
      if (untrack(() => view) === "settings" && scrollPhoneTabToTop()) return;
      await phoneSettings();
      return;
    }
    const wasOpen = phoneMoreOpen;
    phoneMoreOpen = false;
    if (showFullNowPlaying) showFullNowPlaying = false;
    if (showQueue || showPlayingInfo) openPlayerPanel(null);
    const leaving = untrack(() => phoneViewTab ?? lastPhoneTab);
    if (tab === "queue") { openPlayerPanel("queue"); return; }
    if (tab !== "library" && tab !== "search") {
      await phoneOpen("library", () => openPin(tab));
      return;
    }
    if (tab === leaving) {
      if (wasOpen && phoneTab === tab) return;
      // Tapping the active tab from a page opened inside it (an album, an artist) goes to the tab's first page in one tap.
      // The tab's stack bottoms out at that page, so this is a multi-step Back: the route history and the page address stay in step.
      // Only when that stack really bottoms out at this tab's first page: a page opened from elsewhere (Now Playing, a link)
      // keeps the previous tab's pages behind it, and the highlighted tab must open its own first page, not that tab's.
      if (backRoutes.length && backRoutes[0]?.view === "search" && !backRoutes[0].searchReleaseSnapshotKey) { await stepRoute("back", backRoutes.length); return; }
      // A page opened inside the tab with nothing behind it (an old saved stack, a pasted link): the tab's first page is the target.
      if (view !== "search" || searchRelease) { await navigate("search", false); backRoutes = []; forwardRoutes = []; return; }
      // Already on the first page: scroll to the top; at the top, focus the search field.
      if (phoneTab === tab && scrollPhoneTabToTop()) return;
      document.querySelector<HTMLInputElement>('.search-panel [aria-label="Search music"]')?.focus();
      return;
    } else {
      savePhoneTabStack(leaving);
      // A saved stack whose only page is a sub-page has no first page behind it: open the tab's first page instead.
      const saved = usableTabStack(phoneTabStacks.get(tab), isTabSubPageRoute);
      if (!saved) phoneTabStacks.delete(tab);
      if (saved) {
        backRoutes = saved.back; forwardRoutes = saved.forward;
        try { await restoreRoute(saved.route, false); } catch (failure) { setNotice(safePreviewError(failure)); }
        return;
      }
      backRoutes = []; forwardRoutes = [];
    }
    if (view !== tab) await navigate(tab, false);
    // A tab's first page has nothing behind it: back never leaves for another tab.
    if (!restoringRoute) { backRoutes = []; forwardRoutes = []; }
  }
  const SWIPE_HINT_KEY = "burrata.phone.swipeHintSeen";
  let swipeHintSeen = $state((() => { try { return localStorage.getItem(SWIPE_HINT_KEY) === "1"; } catch { return true; } })());
  function dismissSwipeHint() { swipeHintSeen = true; try { localStorage.setItem(SWIPE_HINT_KEY, "1"); } catch { /* storage can be unavailable */ } }
  let inlineLyrics = $state(false);
  const phonePanel = $derived(showQueue ? "queue" : showPlayingInfo ? "info" : inlineLyrics ? "lyrics" : null);
  // Stream look-ahead only runs while something on screen consumes it. The host holds a short lease per client.
  const waveformDemandWanted = $derived(Boolean(playingTrack) && !liveRadioPlayback && (
    (waveformEnabled && (playbarLayout !== "narrow" || phoneNowPlaying)) ||
    (npGridBar && showFullNowPlaying && !phonePanel) ||
    (showFullNowPlaying && (npBeatPulse !== "off" || npBeatRing !== "off"))));
  const waveformDemand = createWaveformDemand({ clientId: globalThis.crypto?.randomUUID?.() ?? "page-" + Date.now().toString(36) + Math.random().toString(36).slice(2), send: (active, clientId) => call("set_waveform_demand", { active, clientId }) });
  $effect(() => { waveformDemand.set(waveformDemandWanted); });
  onDestroy(() => waveformDemand.dispose());
  const npGridMode = $derived(npGridBar && showFullNowPlaying && Boolean(playingTrack) && !phonePanel);
  /** Phone: controls that are faded out take no input, and the tap that brings them back does nothing else. */
  const npControlsInert = $derived(phoneNowPlaying && (npControlsHidden || (npGridMode && !npRevealed)));
  $effect(() => {
    if (!phoneNowPlaying || phonePanel) return;
    return installWakeTap({
      hidden: () => npGridMode ? !npRevealed : npControlsHidden,
      wake: () => { if (npGridMode) npReveal?.poke(); else npIdleHide?.poke(); },
      // With the beat grid on, the grid and the close chevron stay usable while the playback bar is hidden.
      // Only the player's own surfaces swallow the waking tap: notices, sheets and menus above it keep working. With the
      // beat grid on, the grid and the close chevron stay usable while the playback bar is hidden.
      ignore: element => !element.matches("body, .app-shell")
        && !element.closest(npGridMode ? ".now-playing-view, footer.player, .phone-player-tabs" : ".now-playing-view, footer.player, .phone-player-tabs, .phone-np-handle, .np-slim-keep"),
    });
  });
  /** Phone portrait with the controls hidden: the cover and title block sit in the middle of the screen. */
  let npIdleLayout = $state.raw<IdleLayout | null>(null);
  let npSlimBlock = $state.raw<HTMLElement>();
  $effect(() => {
    const block = npSlimBlock;
    if (!phoneNowPlaying || !npControlsHidden || npGridMode) { npIdleLayout = null; return; }
    const shell = document.querySelector<HTMLElement>(".app-shell");
    if (!shell) return;
    const measure = () => { npIdleLayout = innerWidth > innerHeight ? null : measureIdleGroup(shell, innerHeight); };
    measure();
    const observer = typeof ResizeObserver === "function" ? new ResizeObserver(measure) : null;
    for (const element of [block, shell.querySelector(".now-playing-view .hero-art")]) if (element) observer?.observe(element);
    window.addEventListener("resize", measure);
    return () => { observer?.disconnect(); window.removeEventListener("resize", measure); };
  });
  function selectPhonePanel(tab: "queue" | "info" | "lyrics" | null) {
    openPlayerPanel(tab === "lyrics" ? null : tab);
    inlineLyrics = tab === "lyrics";
  }
  function openPhonePlayer() {
    if (!playingTrack || showFullNowPlaying) return;
    selectPhonePanel(null);
    showFullNowPlaying = true;
  }
  function closePhonePlayer() {
    selectPhonePanel(null);
    showFullNowPlaying = false;
  }
  $effect(() => { if (!phoneNowPlaying || showQueue || showPlayingInfo) inlineLyrics = false; });
  // During a party the queue panel shows who added each track and lets the host block a guest.
  let partyQueueItems = $state<Record<string, { addedBy: string | null; addedById?: string | null }>>({});
  $effect(() => {
    if (!showQueue || startupPending || capabilities().guest) { if (Object.keys(untrack(() => partyQueueItems)).length) partyQueueItems = {}; return; }
    let stopped = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const clearItems = () => { if (Object.keys(partyQueueItems).length) partyQueueItems = {}; };
    const poll = async () => {
      let active = false;
      try {
        const party = await partyTool<PartyHostState>("get_party");
        if (stopped) return;
        active = Boolean(party.active);
        if (active) partyQueueItems = Object.fromEntries((party.queue ?? []).map(item => [item.entryId, { addedBy: item.addedBy, addedById: item.addedById }]));
        else clearItems();
      } catch { if (!stopped) clearItems(); }
      // Solo playback has no party: ask less often.
      if (!stopped) timer = setTimeout(() => void poll(), active ? 3000 : 15000);
    };
    void poll();
    return () => { stopped = true; clearTimeout(timer); };
  });
  async function blockPartyGuest(guestId: string, name: string) {
    try { await partyTool("party_block_guest", { guestId, removeQueued: true }); setNotice(`Blocked ${name}`); }
    catch (failure) { setNotice(safePreviewError(failure)); }
  }
  // Pull to refresh on the long lists (Library, playlists, History).
  let pullRefreshing = $state(false);
  async function refreshCurrentList() {
    if (pullRefreshing || busy > 0) return;
    pullRefreshing = true;
    try {
      if (view === "history") await loadHistory();
      else if (view === "library" || view === "collections" || view === "favorites") { await refreshCollections(); await loadLocalPage(); }
      setNotice("Refreshed");
    } catch (failure) { setNotice(safePreviewError(failure)); }
    finally { pullRefreshing = false; }
  }
  $effect(() => {
    if (!phone || startupPending) return;
    const main = document.querySelector<HTMLElement>("main#main-content");
    if (!main) return;
    const action = pullToRefresh(main, { onRefresh: refreshCurrentList, enabled: () => !phoneMoreOpen && !showFullNowPlaying && (view === "library" || view === "history" || view === "collections" || view === "favorites") });
    return () => action.destroy();
  });
  $effect(() => {
    if (!phone || !mainElement || view === "history") return;
    if (mainElement.scrollTop !== 0) mainElement.scrollTop = 0;
  });
  const remotePlaylistOpen = $derived(view === "source-browser" && Boolean(remotePlaylistUrl));
  /** A sub-page with no history behind it (pasted link, restored session): Back goes to its tab's first page, never nowhere. */
  const orphanSubPage = $derived(phone && backRoutes.length === 0 && (Boolean(searchRelease) || view === "artist"));
  const canPageBack = $derived(backRoutes.length > 0 || remotePlaylistOpen || orphanSubPage ||
    (phone && (view === "settings" || (phoneViewTab === "library" && phoneRoot !== null && !phoneHome))));
  async function pageBack(): Promise<void> {
    if (backRoutes.length) { await stepRoute("back"); return; }
    if (orphanSubPage) { await selectPhoneTab(lastPhoneTab === "search" ? "search" : "library"); return; }
    if (phone && view === "settings" && !settingsHome) { settingsHome = true; return; }
    if (remotePlaylistOpen) { remotePlaylistUrl = ""; return; }
    if (phone && view === "settings") await selectPhoneTab(lastBeforeSettings);
    else if (phone && phoneViewTab === "library") await selectPhoneTab("library");
  }
  let lastBeforeSettings = $state<"library" | "search">("library");
  $effect(() => { if (phoneViewTab === "library" || phoneViewTab === "search") lastBeforeSettings = phoneViewTab; });
  /** One history entry per open sheet, so the back gesture closes the top sheet first. */
  function backLayer(open: () => boolean, close: () => void) {
    // Only opening and closing may (re)register: re-pushing while the old entry is still unwinding (switching
    // between Queue, Lyrics and Track info) scrambled the history and Back then closed the whole player.
    const isOpen = $derived(open());
    $effect(() => {
      if (!isOpen) return;
      return untrack(() => pushLayer(close));
    });
  }
  /** Party "Up next" click (host): jump playback to that queue entry; party entry ids are the playback queue's entry ids. */
  function partyJump(entryId: string) {
    const ids = nativeSnapshot?.queueEntryIds;
    const index = Array.isArray(ids) ? ids.indexOf(entryId) : -1;
    if (index >= 0) playQueueIndex(index);
  }
  // Leaving for another page (bottom nav, Settings, back, links) leaves the party screen too, so none of its fixed layers (title, controls,
  // QR card, Up next) can stay on top of the app. The party keeps running; only the screen closes. One owner of the layer: it is unmounted.
  let kioskViewSeen = view;
  $effect(() => { const v = view; if (v !== kioskViewSeen) { kioskViewSeen = v; if (untrack(() => kioskOpen)) closeKiosk(); } });
  // The collapse chevron (and any other way of minimising Now Playing) also leaves the party screen; the party keeps running.
  let kioskPrevFull = false;
  $effect(() => { const full = showFullNowPlaying; if (kioskPrevFull && !full && kioskOpen && untrack(() => Boolean(playingTrack))) closeKiosk(); kioskPrevFull = full; });
  function closeKiosk() { kioskOpen = false; if (isKioskHash(location.hash)) location.hash = ""; }
  backLayer(() => kioskOpen, () => { kioskOpen = false; });
  backLayer(() => phoneMoreOpen, () => { phoneMoreOpen = false; });
  backLayer(() => navHistory !== null, () => { navHistory = null; });
  backLayer(() => phoneToolsOpen, () => { phoneToolsOpen = false; });
  // The download activity panel (phone): Back closes it instead of leaving the app.
  backLayer(() => showDownloads, () => openPlayerPanel(null));
  // One layer for Now Playing: Back closes the panel and the player together (closePhonePlayer resets the panel).
  backLayer(() => showFullNowPlaying, closePhonePlayer);
  // Full-screen artwork sits above Now Playing: Back (or a tap on the artwork) returns to Now Playing.
  backLayer(() => showFullNowPlaying && immersedNowPlaying, () => void toggleImmersiveNowPlaying());
  // A second layer above it for an open Queue / Lyrics / Track info panel: Back returns to the cover view first.
  backLayer(() => showFullNowPlaying && phonePanel !== null, () => selectPhonePanel(null));
  $effect(() => {
    if (!phone) return;
    installBackStack({ canGoBack: () => canPageBack && !restoringRoute, goBack: () => void pageBack() });
  });
  // Pages behind the current one are real history entries; only phone-only steps (no in-app route behind) need the sentinel.
  $effect(() => { if (phone && canPageBack && (!pageHistoryInstalled || backRoutes.length === 0)) armPageBack(); });

  // --- One history model for all layouts: every page change is one session-history entry carrying its address. ---
  const initialAddress = takeBootAddress();
  let pageHistoryInstalled = $state(false);
  // Web "Full screen" page action: browser only (the desktop and Android apps have their own), never when installed as a web app.
  // Web client: say so when the server cannot be reached, retry with backoff, clear on reconnect.
  let serverUnreachable = $state(false);
  $effect(() => {
    if (typeof window === "undefined" || capabilities().web !== true) return;
    const monitor = createReachabilityMonitor({ probe: () => fetchStatus(), onChange: ok => { serverUnreachable = !ok; } });
    const fromStream = (event: Event) => monitor.report((event as CustomEvent<{ reachable: boolean }>).detail?.reachable === true);
    const offline = () => monitor.report(false), online = () => monitor.report(true);
    window.addEventListener(REACHABILITY_EVENT, fromStream);
    window.addEventListener("offline", offline); window.addEventListener("online", online);
    return () => { monitor.stop(); window.removeEventListener(REACHABILITY_EVENT, fromStream); window.removeEventListener("offline", offline); window.removeEventListener("online", online); };
  });
  let documentFullscreen = $state(false);
  $effect(() => {
    if (typeof document === "undefined") return;
    const sync = () => { documentFullscreen = Boolean(document.fullscreenElement); };
    document.addEventListener("fullscreenchange", sync);
    return () => document.removeEventListener("fullscreenchange", sync);
  });
  const webFullscreen = $derived.by(() => {
    if (typeof document === "undefined") return fullscreenOffer({ browser: false, standalone: false, apiAvailable: false, ios: false });
    const caps = capabilities();
    return fullscreenOffer(readFullscreenEnvironment(caps.web === true && !caps.tauri && !inAndroidApp(), isStandalone(), isIosDevice(navigator.userAgent, navigator.maxTouchPoints)));
  });
  function runWebFullscreen() {
    pinPage = null;
    if (webFullscreen.kind === "hint") setNotice(webFullscreen.text);
    else if (webFullscreen.kind === "api") void toggleDocumentFullscreen().catch(failure => setNotice(safePreviewError(failure)));
  }
  const currentHash = $derived(encodeRouteHash({
    view: phone && phoneHome && view === "library" ? "home" : view,
    collectionId, artistRef: activeArtistRef, spotifyArtistId, spotifyAlbumId,
    libraryTab: libraryBrowser.tab, entity: libraryBrowser.entity ? { kind: libraryBrowser.entity.kind, id: libraryBrowser.entity.id } : null,
    settingsCategory, settingsHome: phone ? settingsHome : false, radioStationId: selectedRadioStationId, query,
  }));
  /** Show the page an address names, as the start of a fresh history (reload, an old entry, a pasted link). Unknown addresses open home. */
  async function openAddress(hash: string) {
    backRoutes = []; forwardRoutes = [];
    const target: HashTarget = parseRouteHash(hash);
    // A restored or pasted sub-page on a phone keeps the Library list behind it, so Back never has nowhere to go.
    const rootBehind = phone && view === "library" && ["artist", "spotifyAlbum", "libraryEntity", "playlist"].includes(target.kind)
      ? { ...captureRoute(), phoneHome: true, phoneListing: "playlists" as const, libraryBrowser: initialLibraryBrowserState() } : null;
    try {
      leaveNowPlaying();
      switch (target.kind) {
        case "library": await openSection(target.tab as Section, false); break;
        case "libraryEntity": {
          const entity = await call<LibraryEntity | null>("get_library_entity", { id: target.id, includeDerived: true }).catch(() => null);
          if (!entity || entity.kind !== target.entity) { await openSection("tracks", false); break; }
          navigateLibraryBrowser({ ...initialLibraryBrowserState(), tab: entity.kind === "artist" ? "artists" : "albums", entity });
          if (view !== "library") await navigate("library", false);
          break;
        }
        case "artist": await discoverArtistRef({ provider: target.provider, id: target.id } as ArtistRef, "overview", [], "", target.provider === "spotify"); break;
        case "spotifyAlbum": await openSpotifyAlbum(target.id, ""); break;
        case "playlist":
          if (target.id === DOWNLOADS_PLAYLIST_ID || collections.some(item => item.id === target.id)) await openPlaylist(target.id);
          else await openSection("tracks", false);
          break;
        case "favorites": case "history": case "downloads": await navigate(target.kind, false); break;
        case "folders": await openSection("folders", false); break;
        case "radio": if (target.stationId) selectedRadioStationId = target.stationId; await navigate("radio", false); break;
        case "search": query = target.query; await navigate("search", false); break;
        case "settings":
          await navigate("settings", false);
          if (target.category) await openSettingsCategory(target.category as SettingsCategory); else settingsHome = true;
          break;
        default:
          if (phone) { await selectPhoneTab("library"); phoneHome = true; } else if (view !== "library" || libraryBrowser.entity) await openSection("tracks", false);
      }
    } catch (failure) { setNotice(safePreviewError(failure)); }
    backRoutes = rootBehind && (view !== "library" || libraryBrowser.entity) ? [rootBehind] : []; forwardRoutes = [];
  }
  $effect(() => {
    if (pageHistoryInstalled || startupPending || startupLibraryPagePending) return;
    untrack(() => {
      installPageHistory({
        depth: () => backRoutes.length,
        travel: async delta => { leaveNowPlaying(); if (delta < 0) await travelRouteBy("back", -delta); else await travelRouteBy("forward", delta); },
        openAddress: hash => void openAddress(hash),
        ownsHash,
        snapshot: () => ({ depth: backRoutes.length, hash: currentHash }),
      });
      pageHistoryInstalled = true;
      if (initialAddress.startsWith("#/")) void openAddress(initialAddress);
    });
  });
  $effect(() => () => uninstallPageHistory());
  $effect(() => {
    const depth = backRoutes.length, hash = currentHash;
    if (pageHistoryInstalled) untrack(() => syncPage(depth, hash));
  });
  /** Mouse side buttons: 3 = back, 4 = forward. Closes a sheet first, like the back gesture. */
  function sideButton(event: MouseEvent) {
    handleSideButton(event, { closeLayer: handleHostBack, back: () => void stepRoute("back"), forward: () => void stepRoute("forward"), layerOpen: hasOpenLayer });
  }
  // Phone page motion: pages push in from the right, Back pops, tab switches cross-fade. Only the page container animates.
  let motionPrevious: { key: string; tab: string | null; depth: number } | null = null;
  let swipedBack = false;
  $effect(() => {
    if (!phone || startupPending) { motionPrevious = null; return; }
    const key = [view, libraryBrowser.tab, libraryBrowser.entity?.id, phoneHome, collectionId, selectedRadioStationId, activeArtistRef?.id, spotifyArtistId, spotifyAlbumId, searchRelease?.title, showQueue].join("|");
    const tab: string | null = phoneViewTab ?? lastPhoneTab, depth = backRoutes.length;
    untrack(() => {
      const previous = motionPrevious;
      motionPrevious = { key, tab, depth };
      if (!previous || previous.key === key) return;
      const main = document.querySelector<HTMLElement>("main#main-content");
      // After an edge swipe the old page already slid out under the finger: only fade the previous page in.
      const kind = swipedBack ? "fade" : motionKind(previous, { tab, depth });
      swipedBack = false;
      playPageMotion(main, kind);
    });
  });
  // Swipe from the left edge to go Back; the page follows the finger and returns if released early.
  $effect(() => {
    if (!phone || startupPending) return;
    return edgeSwipeBack(() => document.querySelector<HTMLElement>("main#main-content"), {
      enabled: () => backRoutes.length > 0 && !restoringRoute && !phoneMoreOpen && !showFullNowPlaying && !phoneToolsOpen && !pinPage && !document.querySelector("dialog[open]"),
      onCommit: () => { if (!claimPageStep()) return; swipedBack = true; setTimeout(() => { swipedBack = false; }, 800); void stepRoute("back"); },
    });
  });
  $effect(() => { if (!phone) { phoneMoreOpen = false; phoneToolsOpen = false; pinPage = null; } });
  // Opening a page from the More sheet or the tools sheet leaves the sheet behind.
  $effect(() => { void view; untrack(() => { phoneMoreOpen = false; phoneToolsOpen = false; }); });
</script>

<svelte:window onmousedown={sideButton} onmouseup={sideButton} onauxclick={sideButton} onpointermove={revealImmersivePlayer} onkeydown={keyboard} onpointerdown={dismissHistoryFiltersOutside} ondragover={preventFileDropNavigation} ondrop={preventFileDropNavigation} bind:innerWidth={screenWidth} />
{#if serverUnreachable}
  <div class="server-offline-notice" role="status" style="position:fixed;top:0;left:0;right:0;z-index:2000;padding:6px 12px;text-align:center;font-size:0.85rem;background:var(--surface-raised, #2b2b2b);color:var(--text, #fff);border-bottom:1px solid var(--border, #555)">{location.host} not reachable — retrying…</div>
{/if}
{#if startupPending}
  <div class="backup-hydration-gate" role={startupError ? "alert" : "status"}>
    {#if backupHydrationError}
      {#if backupHydrationFailureKind === "preferences"}
        <p>Imported interface preferences could not be saved. They remain queued; check available app storage and retry.</p>
      {:else}<p>Could not finish restoring saved playback. Retry to continue.</p>{/if}
      {#if /quota/i.test(backupHydrationError ?? "")}<small>Free some app storage space, then retry.</small>{/if}
      <button type="button" onclick={() => retryBackupStartup?.()}>Retry</button>
    {:else if playbackStartupError}
      <p>Could not finish restoring saved playback. Your saved session is retained.</p>
      <button type="button" onclick={() => retryPlaybackStartup?.()}>Retry playback restore</button>
    {:else}<p>{backupHydrationReady ? "Restoring saved playback…" : "Starting Burrata…"}</p>{/if}
  </div>
{/if}
{#snippet notifications(fullscreen: boolean)}
  {@const floatingNotice = notice && !queueUndoInPanel}
  {#if error || playbackQueueSaveError || floatingNotice || deletedPlaylist || showPlaybackError || missingLibraryRoot || relocateUndoBanner}
    <section class="notification-stack" class:fullscreen aria-label="Notifications">
      {#if error || playbackQueueSaveError}
        <div class="banner error" role="alert">
          <span>{cleanErrorText([error, playbackQueueSaveError].filter(Boolean).join(" "))}</span>
          <button class="notification-close" aria-label="Dismiss error" onclick={() => { error = ""; playbackQueueSaveError = ""; }}>×</button>
        </div>
      {/if}
      {#if showPlaybackError}
        {#key playerErrorKey}
          {@const awaitingPremiere = (currentPlaybackSourceFailure?.reason ?? playerErrorMessage) === FIXED_RESOLVER_FAILURES.youtubePremierePending}
          <div class="banner error player-error" role="alert">
            <span>{missingDownloadPlaybackFailure ? "Your downloaded file is no longer on disk, and no matching online source was found." : awaitingPremiere ? FIXED_RESOLVER_FAILURES.youtubePremierePending : playbackTerminalMessage || (playingTrack ? `Could not play ${playingTrack.title}.` : "Playback unavailable.")}</span>
            <div class="player-error-actions">
              {#if failureNeedsYtDlpUpdate(nativeSnapshot?.diagnostics?.lastSourceFailure)}<button class="player-error-update" type="button" disabled={ytUpdateBusy} onclick={() => void updateYoutubeSupportAndRetry(() => { if (playingTrack) void nativeCommand({action:"resume"}); })}>{ytUpdateLabel}</button>{/if}
              {#if currentFailureAnotherSource && !currentFailureYouTubeQuery}<button type="button" class="choose-another-source" onclick={() => void openRegularYouTubeSearch(currentFailureAnotherSource)}>Choose another source</button>{/if}
              {#if playerErrorPlayAnyway}{@const choice = playerErrorPlayAnyway}<button class="player-error-play-anyway" type="button" disabled={playAnywayBusy} title={playAnywayDescription(choice.offer)} onclick={() => void playAnyway(choice.trackId, choice.offer, false)}>Play anyway</button>{/if}
              {#if missingDownloadPlaybackFailure && playingTrack}
                {@const chooseSourceQuery = currentFailureYouTubeQuery || youtubeSearchText(playingTrack.title, playingTrack.artist, playingTrack.version)}
                <button type="button" onclick={() => { if (playingTrack) void openDownloadChooser(playingTrack); }}>Re-download</button>
                {#if supports("pick_import_audio_sources")}<button type="button" onclick={() => { if (playingTrack?.assetId) void locateTrackInfoFile(playingTrack, playingTrack.assetId); else if (playingTrack) openPlayerPanel("info", playingTrack); }}>Locate file</button>{/if}
                {#if chooseSourceQuery}<button type="button" onclick={() => void openRegularYouTubeSearch(chooseSourceQuery)}>Choose a source</button>{/if}
              {:else if currentFailureYouTubeQuery}<button type="button" onclick={() => void openRegularYouTubeSearch(currentFailureYouTubeQuery)}>Choose a source</button>{/if}
              {#if !awaitingPremiere}<button class="player-error-retry" type="button" aria-label="Retry playback" onclick={() => { if (playingTrack) void nativeCommand({action:"resume"}); }}>Retry</button>{/if}
              {#if !awaitingPremiere && retryOtherYoutubeSource && playingTrack}<button type="button" onclick={tryOtherYoutubeSource}>{capabilities().browserAudio ? "Retry stream" : "Try another source"}</button>{/if}
              <button class="notification-close" type="button" aria-label="Dismiss playback error" title="Dismiss playback error" onclick={dismissPlayerError}>×</button>
            </div>
            <details class="player-error-details">
              <summary aria-label="Playback error details">Details</summary>
              <p>{playerErrorMessage}</p>
              <button type="button" aria-label="Open playing track information" onclick={() => { infoTrack = null; openPlayerPanel("info"); }}>Track info</button>
            </details>
          </div>
        {/key}
      {/if}
      <AlbumDownloadOwnership ownership={albumDownloadOwnership} />
      {#if floatingNotice}
        <div class="banner notice" role="status" onmouseenter={() => noticeHeld = true} onmouseleave={() => noticeHeld = false} onfocusin={() => noticeHeld = true} onfocusout={() => noticeHeld = false}>
          <span>{notice}</span>
          {#if noticeState.owner === "playbackSkip" && skipNoticeNeedsYtDlp}<button type="button" disabled={ytUpdateBusy} onclick={() => void updateYoutubeSupportAndRetry(retrySkippedTrack)}>{ytUpdateLabel}</button>{/if}
          {#if noticeState.owner === "playbackSkip" && skippedFailureYouTubeQuery}<button type="button" onclick={() => void openRegularYouTubeSearch(skippedFailureYouTubeQuery)}>Choose a source</button>{/if}
          {#if noticeState.owner === "albumTimeout" && albumLookupRetry}<button type="button" onclick={() => { const retry = albumLookupRetry; setNotice(""); retry?.(); }}>Retry</button>{/if}
          {#if noticeState.owner === "albumMissing" && albumMissingSearch}<button type="button" onclick={() => void searchInsteadOfAlbum()}>Search instead</button>{/if}
          {#if noticeState.owner === "bookmarkAdded" && lastAddedBookmark}<button type="button" onclick={() => void undoAddedBookmark()}>Undo</button><button type="button" onclick={addNoteToAddedBookmark}>Add note</button>{/if}
          {#if noticeState.owner === "monochromeCheck"}<button type="button" onclick={() => void call("open_monochrome_verification").catch(error => setNotice(String(error)))}>Open</button>{/if}
          {#if noticeState.owner === "queueUndo" && queueUndoToken}<button type="button" onclick={() => void undoQueueReplacement()}>Undo</button>{/if}
          {#if noticeState.owner === "playbackSkip" && skippedFailureAnotherSource && !skippedFailureYouTubeQuery}<button type="button" class="choose-another-source" onclick={() => void openRegularYouTubeSearch(skippedFailureAnotherSource)}>Choose another source</button>{/if}
          {#if noticeState.owner === "playbackSkip" && skipNoticePlayAnyway}{@const choice = skipNoticePlayAnyway}<button type="button" disabled={playAnywayBusy} title={playAnywayDescription(choice.offer)} onclick={() => void playAnyway(choice.trackId, choice.offer, true)}>Play anyway</button>{/if}
          <button class="notification-close" aria-label="Dismiss notice" onclick={() => { noticeHeld = false; setNotice(""); }}>×</button>
        </div>
      {/if}
      {#if deletedPlaylist}
        <div class="banner notice" role="status">
          <span>Deleted playlist: {deletedPlaylist.name}. Audio files are kept.</span>
          <button onclick={() => void undoDeletePlaylist()}>Undo deletion</button>
          <button class="notification-close" aria-label="Dismiss deleted playlist notice" onclick={() => (deletedPlaylist = null)}>×</button>
        </div>
      {/if}
      {#if missingLibraryRoot}
        <MissingRootBanner
          root={missingLibraryRoot.root}
          busy={busy > 0}
          onLocate={locateMovedLibraryFolder}
          onShowMissing={() => void showMissingLibraryFiles()}
          onDismiss={() => dismissMissingLibraryRoot(false)}
          onDontRemind={() => dismissMissingLibraryRoot(true)}
        />
      {/if}
      {#if relocateUndoBanner}
        <div class="banner notice relocate-undo-banner" role="status">
          <span>
            Relinked {relocateUndoBanner.updatedCount} file{relocateUndoBanner.updatedCount === 1 ? "" : "s"} ({relocateUndoBanner.skippedAmbiguousCount} ambiguous skipped, {relocateUndoBanner.skippedUnverifiableCount} unverifiable skipped, {relocateUndoBanner.notFoundCount} not found).
          </span>
          <button type="button" disabled={busy > 0} onclick={() => void undoRelocateMovedFolder()}>Undo relink</button>
          <button type="button" class="notification-close" aria-label="Dismiss relink notice" onclick={() => (relocateUndoBanner = null)}>Dismiss</button>
        </div>
      {/if}
    </section>
  {/if}
{/snippet}
<!-- Keep the compact rail and 280px pane minimums in sync with the 624px docking rule in desktop-layout.css. -->
<div class:light={settings.theme === "light" || settings.theme === "system" && systemLight} class:has-player-panel={showPlayingInfo || showQueue} class:phone class:phone-np={phoneNowPlaying} class:np-idle={npControlsHidden} style:--np-idle-shift={npIdleLayout ? `${npIdleLayout.shift}px` : null} class:np-open={showFullNowPlaying} class:np-menu={(showDisplayMenu || showTimingMenu) && showFullNowPlaying && !phone} class:np-gridbar={npGridMode} class:np-across={npGridMode && npGridPlacement === "across"} class:np-side={npGridMode && sideBySideActive(npSideLyrics, phone, screenWidth)} class:np-gbar={npGridMode && npGridPlacement === "bar"} class:np-gvtop={npGridMode && npGridPlacement === "full" && npGridVertical === "top"} class:np-gflow={npGridMode && (npGridPlacement === "bar" || (npGridPlacement === "full" && npGridVertical === "bottom"))} class:np-reveal={npRevealed} class:phone-art-full={phone && immersedNowPlaying} class:phone-landscape={phone && isPhoneLandscape()} class:seek-top={phone && landscapeSeek === "top"} class:seek-full={phone && landscapeSeekFull} class:np-expanded={phoneNowPlaying && Boolean(phonePanel)} class:phone-more={phone && phoneMoreOpen} class="app-shell" inert={startupPending} aria-busy={startupPending} style={`--player-height: ${playerHeight}px; --library-sidebar-width:${sidebarLayoutWidth}px; --info-panel-width:clamp(280px, calc(${screenWidth - 280}px - var(--library-sidebar-width)), ${infoPanelWidth}px)`}>
  {#if !showFullNowPlaying}<a class="skip-navigation" href="#main-content" onclick={() => { mainElement?.setAttribute("data-skipped", ""); }}>Skip to main content</a>{/if}
  <LibrarySidebar bind:drawerRequested={phoneMoreOpen} sheetMode={phoneSheetMode} restrictedLibrary={guestLibraryPending || Boolean(guestLibraryAccess)} hideSearch={Boolean(webDevice.active?.guest) && !webDevice.allowed.search} onSettingsCategory={(category) => void phoneSettings(category)} inert={showFullNowPlaying} call={guestLibraryPending || guestLibraryAccess || (startupPending && !startupError) ? undefined : call} signedInSources={signedInSidebarSources} showAccountPlaylists={sidebarAccountPlaylists} onRemotePlaylist={(source,url) => void openRemotePlaylist(source,url)} compact={sidebarCompact} drawerMode={sidebarNarrow} onToggleCollapsed={toggleSidebarCollapsed} favoritesPlaylistId={playlistPreferences.favoritesPlaylistId} playlistNames={sidebarLayout.names??{}} onRadioContext={(station,event)=>radioActions={station,anchor:{x:event.clientX,y:event.clientY}}} {radioStations} activeRadioStationId={selectedRadioStationId} {playingRadioStationId} radioPaused={paused} onRadioStation={selectRadioStation} onAddRadio={()=>{showAddRadio=true;}} width={sidebarWidth} onWidthChange={(width)=>saveLayoutWidth("sidebar",width)} {view} collections={namedCollections} organization={playlistOrganization} browserImports={sidebarImports} {localPlaylistIds} activeSource="all" activeCollectionId={view === "collections" || view === "charts" ? collectionId : ""}
    onDirectoryBrowser={() => { directoryBrowserVisited = true; if (view !== "directory-browser") void navigate("directory-browser"); }}
    selectedFolder={view === "directory-browser" ? directoryLocation : null} rootsRevision={directoryRootsRevision} onSelectFolder={browseFolder} onRootsChanged={() => directoryRootsRevision++}
    onNavigate={(next) => { if (next === "library") { if (view === "library" && (libraryBrowser.tab !== "tracks" || libraryBrowser.entity)) navigateLibraryBrowser(initialLibraryBrowserState()); if (view !== "library" || librarySource !== "all") void chooseLibrarySource("all"); } else if (view !== next || (next === "search" && searchRelease)) void navigate(next as View); }}
    onPlaylist={(id) => { if (id === DOWNLOADS_PLAYLIST_ID && (webDownloads || phone)) { openPlayerPanel("downloads"); void refreshJobs(); } else void phoneOpen("library", () => openPlaylist(id)); }} onPlaylistContext={(id, event) => { const collection = namedCollections.find(item => item.id === id)??(["favorites","history"].includes(id)?{id,name:sidebarLayout.names?.[id]??(id==="favorites"?"Liked Songs":"History"),trackCount:0}:null); if (collection) playlistActions = { collection, anchor: { x: event.clientX, y: event.clientY } }; }} onSource={(source) => source === "spotify" || source === "youtube" ? void searchProviderPlaylists(source) : void browseProviderCharts(source)}
    sections={sidebarLayout.sections} assignments={sidebarLayout.assignments} onCreateSection={createSection} onRenameSection={renameSection} onDeleteSection={deleteSection} onMovePlaylist={movePlaylistToSection} onCreatePlaylist={(sectionId)=>void createNewPlaylist(sectionId)}
    onImport={() => void createNewPlaylist()} onSettings={() => phone ? void phoneSettings() : void phoneOpen("settings", () => navigate("settings"))} settingsBadge={ytSupportBadge} onDownloads={() => { openPlayerPanel("downloads"); void refreshJobs(); }}
    activeJobs={runningDownloads} />
  <main id="main-content" bind:this={mainElement} onblur={() => mainElement?.removeAttribute("data-skipped")} data-view={view} tabindex="-1" inert={showFullNowPlaying}>
    {#snippet mobileListBack()}
      <button type="button" class="icon-button mobile-list-navigation mobile-list-back" aria-label="Go back" use:navHistoryTrigger={openNavHistory("back")} disabled={restoringRoute || !canPageBack} onclick={() => void pageBack()}>←</button>
      {#if chromePrefs.forward}<button type="button" class="icon-button mobile-list-navigation mobile-list-forward" aria-label="Go forward" use:navHistoryTrigger={openNavHistory("forward")} disabled={restoringRoute || !forwardRoutes.length} onclick={() => void stepRoute("forward")}>→</button>{/if}
    {/snippet}
    {#snippet mobileListOptions()}
      {#if phonePage}<button type="button" class="icon-button mobile-list-navigation mobile-list-options" aria-label="Page options" aria-haspopup="dialog" onclick={openPageOptions}><MenuIcon name="more" /></button>{/if}
    {/snippet}
    {#snippet mobileListActions()}
      {@render mobileListBack()}
      {@render mobileListOptions()}
    {/snippet}
    {#snippet mobileLibraryListActions()}
      <h1 class="mobile-list-title">{phonePage?.label ?? pageHeading}</h1>
      {@render mobileListActions()}
    {/snippet}
    {#snippet mobileListPrelude()}
      <div class="mobile-list-prelude">{@render mobileListActions()}</div>
    {/snippet}
    {#snippet mobileBackPrelude()}
      <div class="mobile-list-prelude">{@render mobileListBack()}</div>
    {/snippet}
    {#if workspaceTabs.length > 1 && (!phone || chromePrefs.tabs)}
      <WorkspaceTabs tabs={displayedWorkspaceTabs} activeId={activeWorkspaceTab} busy={restoringRoute}
        onSelect={id => void switchWorkspaceTab(id)} onClose={id => void closeWorkspaceTab(id)} onNew={() => void createWorkspaceTab()} />
    {/if}
    {#key activeWorkspaceTab}
    {#snippet listSearch()}
      {#snippet librarySourceControls()}
        {#if view === "library"}<LibrarySourcePicker inline value={librarySource} servers={libraryServers} onchange={value => librarySource = value} />{/if}
      {/snippet}
      <ListHeader dock bind:value={filter} ariaLabel="Filter tracks" listName={view === "library" ? "Tracks" : view === "favorites" ? "Liked Songs" : (pageHeading || "this list")} spec={mainSpec} bind:filter={() => mainView, setMainView} sourceControls={librarySourceControls} resultCount={tracks.length} totalCount={view === "library" && assetTotal > 0 ? Math.max(assetTotal, tracks.length) : undefined} noun="track" activeCount={Number(view === "library" && librarySource !== "all")} onOptionsOpen={refreshLibrarySourceChoices} trailing={phoneTrackListNavigation ? mobileListOptions : phone && playlistHeroVisible ? mobileListActions : undefined} onClear={() => {
        localFilter = "all"; durationMinimum = ""; durationMaximum = ""; classicalOnly = false; notedOnly = false;
        if (view === "library") { librarySource = "all"; libraryAddedFrom = ""; }
      }} />
    {/snippet}
    {#snippet collectionTopPlay()}
      {#if collectionPlay.current && !phoneHomeShown && !phone}{@const top = collectionPlay.current}<button type="button" class="header-collection-play" aria-label={`Play ${top.label}`} title={`Play ${top.label}`} disabled={top.disabled} onclick={top.play}><svg viewBox="0 0 24 24" width="18" height="18" aria-hidden="true"><path d="M8 5.5v13l11-6.5z" fill="currentColor" /></svg></button>{/if}
    {/snippet}
    {#if !phoneListOwnsNavigation}
    <header class:compact-playlist-heading={playlistHeroVisible && !phone} class:phone-home-header={phoneHomeShown} use:touchGestures={{ accepts: () => phone && Boolean(phonePage) && !phoneHomeShown, }}>
      <div class="navigation-controls"><button aria-label="Go back" title="Back (right-click for history)" use:navHistoryTrigger={openNavHistory("back")} disabled={restoringRoute || !canPageBack} onclick={() => void pageBack()}>←</button><button aria-label="Go forward" title="Forward (right-click for history)" use:navHistoryTrigger={openNavHistory("forward")} disabled={restoringRoute || !forwardRoutes.length} onclick={() => void stepRoute("forward")}>→</button>
        {#if workspaceTabs.length === 1}<button type="button" class="open-workspace-tab" aria-label="New tab" title="New tab" disabled={restoringRoute} onclick={() => void createWorkspaceTab()}>＋</button>{/if}
      </div>
      {#if phone && phoneRoot && (!playlistHeroVisible || phoneHomeShown)}
        <div class="phone-library-heading">
          <h1>{phoneHomeShown ? "Library" : sections[phoneRoot]}</h1>
          {#if phoneHomeShown}<button type="button" class="phone-home-settings" aria-label="Library settings" onclick={() => void phoneSettings()}><SettingsIcon size={22} /></button>{/if}
        </div>
      {:else if playlistHeroVisible}
        <h1 class="sr-only">{pageHeading}</h1>
      {:else}
      {#if hideDesktopListTitle}<h1 class="sr-only">{pageHeading}</h1>{:else}<PageHeading name={phone && phonePage && !showQueue ? phonePage.label : pageHeading} bannerName={detailBannerName} />{/if}
      <div class="header-actions">
                {#if phoneHomeShown}<button aria-label="Library settings" onclick={() => void phoneSettings()}><SettingsIcon size={22} /></button>{/if}
        {@render collectionTopPlay()}
        {#if busy}<span class="busy">Working…</span>{/if}{#if !phone && view !== "directory-browser" && view !== "artist" && view !== "settings" && !searchRelease && !phoneHomeShown}<button
          class="header-new-playlist" aria-label="New playlist" title="New playlist"
          onclick={() => void createNewPlaylist()}><span class="header-new-playlist-label">＋ New playlist</span><span class="header-new-playlist-compact" aria-hidden="true">♫＋</span></button
        >{/if}
        {#if view === "library" && !phone}
          <details use:dismissDetails class="library-tools header-library-tools"><summary class="dropdown-trigger" aria-label="Page options" title="Page options">Page options</summary><div class="dropdown-menu">{#if webFullscreen.kind !== "none"}<button class="dropdown-option" onclick={runWebFullscreen}>{documentFullscreen ? "Exit full screen" : "Full screen"}</button>{/if}<button class="dropdown-option" onclick={openPlaylistImport}>Import charts or playlists</button>
            {#if settings.playlistMirroringEnabled === false}
              <button onclick={() => { settingsCategory = "library"; settingsHome = false; void navigate("settings"); }}>M3U mirroring is off · Settings</button>
            {:else}
              <button onclick={() => void syncMirrors()}>Sync M3U files</button>
            {/if}
            <button onclick={() => void run(async () => { deletedCollections = await call<Collection[]>("list_deleted_collections"); })}>Deleted playlists</button>
            {#if assetTotal > 0}<button disabled={analysisBusy || (!checked.length && !selected && !playingTrack)} title="Analyze selected local recordings, review the results, then choose which fields to apply" onclick={() => void analyzeLibraryAssets()}>{analysisBusy ? "Analyzing…" : "Analyze selected BPM / key"}</button>{/if}
            {#if (checked.length > 0 || selected || playingTrack)}
              <button aria-label="Analyze selected streaming sources" title="Resolve verified streaming sources for selected saved recordings, analyze full tracks, then review BPM and key" disabled={analysisBusy} onclick={() => void analyzeSelectedStreamTracks()}>
                {analysisBusy && selectedAnalysisKind === "stream" ? "Analyzing streams…" : "Analyze selected streams"}
              </button>
              <button aria-label="Analyze selected loudness" title="Analyze only selected downloaded tracks; analysis does not rewrite audio or recording metadata" disabled={loudnessAnalysisBusy} onclick={() => void analyzeLoudnessTracks(currentLoudnessSelection())}>
                {loudnessAnalysisBusy ? "Analyzing loudness…" : "Analyze selected loudness"}
              </button>
            {/if}
          </div></details>
        {/if}
      </div>
      {/if}
      {#if phone && phonePage && !showQueue && !phoneHomeShown && view !== "directory-browser" && view !== "artist"}
        <button type="button" aria-label="Page options" aria-haspopup="dialog" onclick={openPageOptions}><MenuIcon name="more" /></button>
      {/if}
      {#if !phone}<div class="header-search-slot" data-testid="header-search-slot">
        <!-- A page's bar can read its own page state for one flush after that page goes away: contain that, and start fresh for the next owner. -->
        {#key headerDock.owner}<svelte:boundary onerror={() => {}}>{@render headerDock.content?.()}{#snippet failed()}{/snippet}</svelte:boundary>{/key}
      </div>{/if}
    </header>
    {/if}
    {#if webDevice.downloadHint}<p class="banner" role="status" data-testid="download-hint">{webDevice.downloadHint} <button type="button" onclick={() => { webDevice.downloadHint = ""; }}>Dismiss</button></p>{/if}
    {#if webDevice.active?.guest && webDevice.ended}<p class="banner error" role="alert" data-testid="guest-ended">{webDevice.ended}</p>{/if}
    {#if webDevice.active?.guest}
      {@const guestTransport = webDevice.active.http}
      {#key guestTransport}
        <GuestStartParty me={webDevice.me} start={() => guestTransport.callTool<{ active: boolean }>("party_start", {})} />
      {/key}
    {/if}
    {#if phoneHomeShown}
      <PhoneLibraryHome lastOpened={phoneSection} onOpen={id => void openHomeSection(id)} {runningDownloads} failedDownloads={failedDownloads.length} />
    {/if}
    {#if !showFullNowPlaying}{@render notifications(false)}{/if}
    {#if backupHydrationReady && soulseekConfigured}<SoulseekWishlist startupStorage={backupStartupPersistence} visible={showSavedSoulseekSearches} onClose={()=>showSavedSoulseekSearches=false} onReview={async(value)=>{showSavedSoulseekSearches=false;await navigate("search");query=value;catalogSearchSource="soulseek";catalogSearchKind="tracks";catalogSearchRequest++;}} />{/if}
    {#if !desktop()}<div class="banner">
        Desktop connection unavailable. Run the Tauri app to browse real charts
        and access local files.
      </div>{/if}
    {#if directoryBrowserVisited}<div hidden={view !== "directory-browser"} aria-hidden={view !== "directory-browser"}>
      <LazyView loader={loadDirectoryBrowser} label="directory browser" onInstance={(instance) => directoryBrowser = instance as typeof directoryBrowser} componentProps={{ onTrackAlbum: (track: Track) => void openTrackAlbum(track), call, location: directoryLocation, rootRegistryRevision: directoryRootsRevision, onLocationChange: (location: DirectoryBrowserLocation | null, context: { reason?: string; previousSnapshot: DirectoryBrowserSnapshot } | null) => { if (context?.reason === "user") rememberRoute({directorySnapshot:context.previousSnapshot,directoryLocation:context.previousSnapshot.location}); directoryLocation = location; }, onRootsChanged: () => directoryRootsRevision++, onPlayFile: (_file: unknown, track: Track) => void startPreview(track, false, false, [track], 0), onPlayAll: (tracks: Track[], shuffle: boolean, view?: PlayFromView) => { const list = shuffle ? [...tracks].sort(() => Math.random() - 0.5) : tracks; if (!list.length) return; if (view && !capabilities().browserAudio) playViewOverride = { ...view, shuffle, startTrackId: list[0].id }; void startPreview(list[0], false, false, list, 0); }, onQueueAll: (tracks: Track[]) => queueArtistTracks(tracks, "append"), playingTrack, bufferingTrack: loadingPlaybackTrack, paused, onDownload: openDownloadChooser, onFavorite: favorite, onQueue: (track: Track) => queueArtistTracks([track], "append"), onNext: (track: Track) => queueArtistTracks([track], "next"), onPlaylist: addArtistTrack, onArtist: discoverArtist, onInfo: (track: Track) => openPlayerPanel("info", track), onContext: (track: Track, event: MouseEvent) => { actionTrack = track; actionAnchor = { x: event.clientX, y: event.clientY }; }, onAddSelectedToPlaylist: addTracksToPlaylist }} />
    </div>{/if}
    {#if deletedCollections}<dialog use:modalDialog={() => { deletedCollections = null; }} aria-label="Deleted playlists" class="playlist-trash"><h2>Deleted playlists</h2><p>Restore a playlist with its tracks. Audio files are kept when playlists are deleted.</p>{#each deletedCollections as item (item.id)}<div class="trash-row"><span>{item.name}<small>{item.trackCount} tracks</small></span><button aria-label={`Restore ${item.name}`} onclick={() => void undoDeletePlaylist(item)}>Restore</button></div>{:else}<p>No deleted playlists.</p>{/each}<button onclick={() => (deletedCollections = null)}>Close</button></dialog>{/if}
    {#if showImport}
      <dialog class="download-dialog import-dialog" use:activateDownloadDialog={closeImportDialog} aria-label="Import" tabindex="-1" onclick={(event) => {
        if (event.target !== event.currentTarget) return;
        const bounds = event.currentTarget.getBoundingClientRect();
        if (event.clientX < bounds.left || event.clientX > bounds.right || event.clientY < bounds.top || event.clientY > bounds.bottom) closeImportDialog();
      }}>
        <button type="button" class="import-dialog-close" aria-label="Close import" title="Close import" onclick={closeImportDialog}>×</button>
      {#if importChoice === null}
        <section class="import-panel"><LazyView loader={loadImportHub} label="import choices" componentProps={{ onChoose: (choice: ImportChoice) => { importChoice = choice; if (choice === "playlist-file") importKind = "m3u"; else if (choice === "paste-playlist") importKind = "tracklist"; } }} /></section>
      {:else if importChoice === "restore-backup"}
        <section class="import-panel"><button type="button" onclick={returnToImportChoices}>← Import choices</button>{#if desktop()}{#key droppedBackupPreview?.previewId ?? "backup-picker"}<LazyView loader={loadBackupRestore} label="backup restore" componentProps={{ inspectBackup: inspectBackupForUi, createBackup: createBackupForUi, restoreBackup: restoreBackupForUi, chooseMediaRoot: chooseBackupMediaRoot, estimateBackup: estimateBackupForUi, cancelJob: cancelBackupJob, loadActiveBackupJob, subscribeBackupProgress, loadSchedule: loadBackupSchedule, saveSchedule: saveBackupSchedule, chooseScheduleDestination: chooseBackupScheduleDestination, exportSettings: exportBackupSettings, inspectSettings: inspectBackupSettings, applySettings: applyBackupSettings, previewRestore: previewBackupRestore, allowReplace: true, initialPreview: droppedBackupPreview }} />{/key}{:else}<p>Backups require the Burrata desktop app.</p>{/if}</section>
      {:else if importChoice !== "import-url"}
        <section class="import-panel"><button type="button" onclick={returnToImportChoices}>← Import choices</button><LazyView loader={loadImportSources} label="import sources" componentProps={{ choice: importChoice, call, collections, currentCollectionId: importTargetCollectionId, desktop: desktop(), onApply: applySourceImport, onPortableImported: async (created: Collection) => { collections = await call<Collection[]>("list_collections"); await openPlaylist(created.id); importChoice = null; }, onBackupSelected: () => { if (droppedBackupPreview) return; importChoice = "restore-backup"; setNotice("Select the backup in Restore Backup to review its contents."); }, onBackupPreview: openDroppedBackupPreview, onClose: returnToImportChoices }} /></section>
      {:else}
      <section class="import-panel">
        <button type="button" onclick={() => importChoice = null}>← Import choices</button>
        <h3>{importTargetCollectionId ? "Import tracks into this playlist" : "Import from a URL"}</h3>
        <p class="browser-help">Public tracklists are imported directly when available. Otherwise Burrata sends the source to your connected companion browser; use the companion to import the latest version. Your browser handles sign-in or verification.</p>
        <div class="toolbar">
          <input aria-label="Chart, playlist or album URL" bind:value={browserUrl} placeholder="Chart, Spotify playlist, Bandcamp album or playlist, Shazam or Last.fm URL" />
          <button class="primary" disabled={!browserUrl.trim() || Boolean(browserRequest)} onclick={() => void requestBrowserImport()}>Import URL</button>
          <button onclick={() => void run(refreshBrowser)}>Refresh connection</button>
        </div>
        <p role="status">{browserCompanionStatus(browserStatus)}{browserStatus?.pendingCount ? ` · ${browserStatus.pendingCount} pending` : ""}{browserMessage ? ` · ${browserMessage}` : ""}</p>
        {#if collectionImportPreview}<section class="browser-capture" aria-label="Import preview">
          <h4>{collectionImportPreview.title}</h4>
          <p>{collectionImportPreview.capturedCount} entries · {collectionImportPreview.uniqueRecordings} unique recordings · {collectionImportPreview.complete ? "complete" : "partial capture"}</p>
          <p>Changes from the previous capture: {collectionImportPreview.changes.added} added · {collectionImportPreview.changes.removed} removed · {collectionImportPreview.changes.moved} moved{collectionImportPreview.changes.retainedFromEarlierCapture ? ` · ${collectionImportPreview.changes.retainedFromEarlierCapture} earlier recordings retained` : ""}</p>
          {#each collectionImportPreview.warnings as warning}<p>{warning}</p>{/each}
          {#if !importTargetCollectionId}<fieldset class="url-import-destination"><legend>Destination and duplicate handling</legend>
            <label>Existing playlist<select bind:value={urlImportDestinationId}><option value="">Keep as an imported source</option>{#each collections.filter(item => !["favorites", "history", "downloads"].includes(item.id)) as collection}<option value={collection.id}>{collection.name}</option>{/each}</select></label>
            <label>Or create a playlist<input bind:value={urlImportNewPlaylistName} placeholder={collectionImportPreview.title} /></label>
            <label>Folder path<input bind:value={urlImportFolderPath} placeholder="Optional, e.g. Live sets/2026" /></label>
            <label>Section name<input bind:value={urlImportSectionName} placeholder="Optional section for these tracks" /></label>
            <label>Duplicates<select bind:value={urlImportDuplicatePolicy}><option value="keep">Keep each occurrence</option><option value="skip">Skip destination duplicates</option></select></label>
            <p>Reviewing for {urlImportDestinationId ? collections.find(item => item.id === urlImportDestinationId)?.name ?? "selected playlist" : urlImportNewPlaylistName.trim() || "an imported source"} · {urlImportDuplicatePolicy === "keep" ? "keep occurrences" : "skip duplicates"}{urlImportFolderPath.trim() ? ` · folder ${urlImportFolderPath}` : ""}{urlImportSectionName.trim() ? ` · section ${urlImportSectionName}` : ""}</p>
          </fieldset>{:else}<p>Destination: {collections.find(item => item.id === importTargetCollectionId)?.name ?? "current playlist"} · repeated tracks are appended.</p>{/if}
          {#if collectionImportPreview.playlistTracks}
            <details open><summary>Playlist tracks</summary>
              <ol class="bandcamp-playlist-preview" aria-label="Bandcamp playlist tracks">
                {#each collectionImportPreview.playlistTracks as item (item.position)}
                  <li value={item.position}>{item.artist} — {item.title}{item.version ? ` (${item.version})` : ""}</li>
                {/each}
              </ol>
            </details>
          {:else}
            <details><summary>Track preview</summary>{#each collectionImportPreview.sample as item}<p>{item.artist} — {item.title}{item.version ? ` (${item.version})` : ""}</p>{/each}</details>
          {/if}
          <button class="primary" onclick={()=>void applyCollectionImportPreview()}>Apply import</button><button class="secondary" onclick={()=>collectionImportPreview=null}>Cancel</button>
        </section>{/if}
        {#if browserRequest}<button onclick={() => { browserRequest = ""; browserMessage = "The browser request may still finish. You can submit another URL."; }}>Allow another request</button>{/if}
        {#if browserImports.length}<details open><summary>Saved browser imports</summary><div class="browser-imports">
          {#each browserImports as imported}<button onclick={() => void run(() => openBrowserImport(imported))}>
            {imported.provider} · {imported.title} · {imported.importedCount}{imported.expectedTotal != null ? ` / ${imported.expectedTotal}` : ""} recordings · {imported.complete ? "complete" : "partial"}
          </button>{/each}
        </div></details>{/if}
        {#if activeBrowserImport && !importTargetCollectionId}<div class="browser-capture">
          <strong>{activeBrowserImport.title}</strong> · {activeBrowserImport.kind} · {activeBrowserImport.capturedCount} entries captured, {activeBrowserImport.importedCount} unique recordings{activeBrowserImport.expectedTotal != null ? ` of ${activeBrowserImport.expectedTotal} expected entries` : " · total unknown"} · {activeBrowserImport.complete ? "complete" : "partial capture"}
          {#if activeBrowserImport.changes}<p>Changes from the previous capture: {activeBrowserImport.changes.added} added · {activeBrowserImport.changes.removed} removed · {activeBrowserImport.changes.moved} moved</p>{/if}
          {#if activeBrowserImport.failedSources?.length}<button onclick={()=>void retryFailedImport()}>Retry {activeBrowserImport.failedSources.length} failed album pages</button>{/if}
          {#each activeBrowserImport.warnings as warning}<p>{warning}</p>{/each}
        </div>{/if}

        <button type="button" onclick={closeImportDialog}>Close</button>
      </section>
      {/if}
      </dialog>
    {/if}
    {#if view === "library" && !phone}
      <Tabs class="library-view-tabs" label="Library views" value={libraryBrowser.tab} items={LIBRARY_VIEW_SECTIONS.map(({ id, label }) => ({ id, label }))} onchange={tab => switchLibraryTab(tab as LibraryBrowserState["tab"])} />
    {/if}
    {#if autotagReviewId && currentTagJob && currentTagAsset}<section class="autotag-page"><button onclick={()=>{autotagReviewId=null;autotagReviewAsset=null;}}>← Back</button><AutotagReview job={currentTagJob} asset={currentTagAsset} onReview={(assetId,providerId)=>call<AutotagJob>("review_autotag_candidate",{assetId,providerId})} onApply={async(assetId,fieldKeys)=>{await call("apply_autotag_review",{assetId,fieldKeys});autotagReviewAsset=await call<LocalAsset|null>("get_asset_by_id",{assetId});await loadAutotagState();}} onApplyRecognition={async(assetId,fieldKeys)=>{await call("apply_recognition_review",{assetId,fieldKeys});autotagReviewAsset=await call<LocalAsset|null>("get_asset_by_id",{assetId});await loadAutotagState();}} onRepairSource={desktop()?recoverDownloadSourceTags:undefined} onRetry={async(assetId)=>{await call("retry_autotag",{assetId});await loadAutotagState();}} /></section>
    {:else if view === "library" && (guestLibraryPending || guestLibraryAccess)}
      {#if guestLibraryAccess}
        {@const guestHttp = webDevice.active?.http}
        <GuestLibrary access={guestLibraryAccess} {call} {playingTrack} bufferingTrack={loadingPlaybackTrack} {paused} {playbackFailed}
          /* A guest queues on its own device: the host playback switch does not apply. */
          onNext={track => queueArtistTracks([track], "next")}
          onQueue={track => queueArtistTracks([track], "append")}
          canCreate={webDevice.me?.permissions?.savePlaylistsOnServer === true} canExport={webDevice.me?.permissions?.exportPlaylists === true}
          editPlaylists={webDevice.me?.permissions?.editPlaylists}
          playlistTool={guestHttp ? (tool, args) => guestHttp.callTool(tool, args) : undefined}
          onPlaylistCreated={() => webDevice.refreshGuestPermissions()}
          browserPlaylists={webDevice.allowed.browserPlaylists}
          onPlay={async (track, rows, index) => { await startPreview(track, false, false, rows, index); }} />
      {:else}
        <p role="status">Checking shared library access…</p>
      {/if}
    {:else if phone && phoneRoot === "playlists"}
      {@const needle = phonePlaylistFilter.trim().toLowerCase()}
      {@const shows = (name: string) => !needle || name.toLowerCase().includes(needle)}
      {@const ownCollections = organizedPhonePlaylists.ordered.filter(item => item.id !== DOWNLOADS_PLAYLIST_ID && item.id !== playlistPreferences.favoritesPlaylistId && shows(item.name))}
      {@const favoritesName = namedCollections.find(item => item.id === playlistPreferences.favoritesPlaylistId)?.name ?? sidebarLayout.names?.favorites ?? "Liked Songs"}
      {@const sourceGroups = partitionPlaylistSourceGroups(phonePlaylistGroups.groups, signedInSidebarSources, sidebarAccountPlaylists)}
      {#snippet playlistRow(id: string, title: string, count: number | null, glyph = "")}
        {@const collection = namedCollections.find(item => item.id === id)}
        <ListRow class="phone-playlist-row" title={`${glyph}${title}`} meta={count !== null ? String(count) : ""} onclick={() => void openPlaylist(id)} menuLabel={`More actions for ${title}`}
          onmenu={point => { playlistActions = { collection: collection ?? { id, name: title, trackCount: 0 }, anchor: { x: point.x, y: point.y } }; }}>
          {#snippet art()}<span class="phone-playlist-art"><PlaylistArtwork coverUrl={(collection as { artworkUrl?: string | null } | undefined)?.artworkUrl} urls={phonePlaylistArtwork[id] ?? []} fallback={id === "favorites" ? "♥" : id === "history" ? "◷" : "♫"} /></span>{/snippet}
        </ListRow>
      {/snippet}
      {#snippet playlistFolders(parentId: string | null)}
        {#each organizedPhonePlaylists.folders.filter(folder => (folder.parentId ?? null) === parentId) as folder (folder.id)}
          <details class="phone-source-group" open data-fold={`folder:${folder.id}`} use:foldState={`folder:${folder.id}`}>
            <summary use:foldHold={openPlaylistFoldMenu}>{folder.name}</summary>
            {#each (organizedPhonePlaylists.folderEntries.get(folder.id) ?? []).filter(item => shows(item.name) || shows(folder.name)) as item (item.id)}
              {@render playlistRow(item.id, item.name, item.trackCount)}
            {/each}
            {@render playlistFolders(folder.id)}
          </details>
        {/each}
      {/snippet}
      <section class="phone-page-list phone-playlists-page" aria-label="Playlists" bind:this={playlistsPageEl}>
        <header class="phone-playlists-header sticky-bar">
          <h1 class="sr-only">Playlists</h1>
          <button type="button" class="icon-button" aria-label="Go back" use:navHistoryTrigger={openNavHistory("back")} disabled={restoringRoute || !canPageBack} onclick={() => void pageBack()}>←</button>
          {#if chromePrefs.forward}<button type="button" class="icon-button" aria-label="Go forward" use:navHistoryTrigger={openNavHistory("forward")} disabled={restoringRoute || !forwardRoutes.length} onclick={() => void stepRoute("forward")}>→</button>{/if}
          <ListHeader bind:value={phonePlaylistFilter} ariaLabel="Filter playlists" listName="playlists" />
          <button type="button" class="icon-button new-playlist-row" aria-label="New playlist" title="New playlist" onclick={() => void createNewPlaylist()}>＋</button>
          <button type="button" class="icon-button" aria-label="Playlists actions" title="Playlists actions" aria-haspopup="menu" onclick={event => openPlaylistFoldMenu(event.currentTarget.getBoundingClientRect())}>⋯</button>
        </header>
        {#if playlistFoldMenu}
          <ActionMenu label="Playlists actions" role="menu" anchorRect={playlistFoldMenu} onClose={() => playlistFoldMenu = null}>
            <button type="button" role="menuitem" onclick={() => { setAllFolds(playlistsPageEl, false); playlistFoldMenu = null; }}>Collapse all</button>
            <button type="button" role="menuitem" onclick={() => { setAllFolds(playlistsPageEl, true); playlistFoldMenu = null; }}>Expand all</button>
          </ActionMenu>
        {/if}
        {#if shows(sidebarLayout.names?.history ?? "History")}{@render playlistRow("history", sidebarLayout.names?.history ?? "History", null)}{/if}
        {#if shows(favoritesName)}{@render playlistRow("favorites", favoritesName, null, "♥ ")}{/if}
        {#each phonePlaylistGroups.personal.filter(item => shows(item.name)) as item (item.id)}{@render playlistRow(item.id, item.name, item.trackCount)}{/each}
        <PlaylistSections showUnsorted={false} filterActive={Boolean(needle)} sections={sidebarLayout.sections} assignments={sidebarLayout.assignments} artworkById={phonePlaylistArtwork}
          collections={ownCollections.filter(item => item.id !== "history" && item.id !== "favorites")}
          activeCollectionId={collectionId} onPlaylist={(id) => void openPlaylist(id)} onPlaylistContext={(id, event) => { const collection = namedCollections.find(c => c.id === id); if (collection) playlistActions = { collection, anchor: { x: event.clientX, y: event.clientY } }; }}
          onCreateSection={createSection} onRenameSection={renameSection} onDeleteSection={deleteSection} onMovePlaylist={movePlaylistToSection} onCreatePlaylist={() => void createNewPlaylist()} />
        {@render playlistFolders(null)}
        {#snippet phoneSourceGroup(group: (typeof phonePlaylistGroups.groups)[number])}
          <details class="phone-source-group" data-source={group.id} open={group.count > 0} data-fold={`source:${group.id}`} use:foldState={`source:${group.id}`}>
            <summary use:foldHold={openPlaylistFoldMenu}>{group.label}{#if group.count}<small>{group.count}</small>{/if}</summary>
            {#each group.rows as { id, imported, collection } (id)}
              {@const title = imported?.title ?? collection?.name ?? ""}
              {#if shows(title)}{@render playlistRow(id, title, collection?.trackCount ?? 0)}{/if}
            {/each}
            {#if group.id === "spotify" || group.id === "youtube"}
              {@const source = group.id}
              <AccountPlaylistSidebar provider={source} enabled={Boolean(sidebarAccountPlaylists?.[source])} {call} importedUrls={browserImports.map(item => item.sourceUrl)} onOpen={url => void openRemotePlaylist(source, url)} />
              <button type="button" onclick={() => void browseProviderCharts(source)}>Search {group.label} playlists ↗</button>
            {:else if ["beatport", "traxsource", "shazam", "lastfm", "bandcamp"].includes(group.id)}
              <button type="button" onclick={() => void browseProviderCharts(group.id)}>Browse {group.label} {group.id === "bandcamp" ? "music" : "charts"} ↗</button>
            {/if}
          </details>
        {/snippet}
        {#each sourceGroups.visible as group (group.id)}{@render phoneSourceGroup(group)}{/each}
        {#if sourceGroups.more.length}
          <details class="phone-source-group phone-more-sources" open={Boolean(needle)} data-fold="more-sources" use:foldState={"more-sources"}>
            <summary use:foldHold={openPlaylistFoldMenu}>More sources<small>{sourceGroups.more.length}</small></summary>
            {#each sourceGroups.more as group (group.id)}{@render phoneSourceGroup(group)}{/each}
          </details>
        {/if}
      </section>
    {:else if phone && phoneRoot === "radio"}
      <section class="phone-page-list" aria-label={sections.radio}>
        <header class="phone-list-filter-with-actions sticky-bar">
          <h1 class="mobile-list-title">{sections.radio}</h1>
          {@render mobileListBack()}
          <ListHeader bind:value={phoneRadioFilter} ariaLabel="Filter stations" listName="stations" />
          <button type="button" class="icon-button mobile-list-navigation" aria-label="Add radio station" title="Add radio station" onclick={() => showAddRadio = true}>＋</button>
        </header>
        {#each radioStations.filter(station => matchesListFilter(phoneRadioFilter, station.name, radioSecondary(station), station.country)) as station (station.id)}
          <ListRow title={station.name} subtitle={radioSecondary(station)} active={playingRadioStationId === station.id} onclick={() => selectRadioStation(station)} oncontextmenu={(event) => { event.preventDefault(); radioActions = { station, anchor: { x: event.clientX, y: event.clientY } }; }}>
            {#snippet art()}<StationLogo stationId={station.id} favicon={station.faviconUrl} name={station.name} />{/snippet}
            {#snippet trailing()}<button type="button" class="phone-row-menu" aria-label={`More actions for ${station.name}`} aria-haspopup="menu" onclick={(event) => { const rect = event.currentTarget.getBoundingClientRect(); radioActions = { station, anchor: { x: rect.right, y: rect.bottom } }; }}><MenuIcon name="more" /></button>{/snippet}
          </ListRow>
        {/each}
      </section>
    {:else if view === "artist"}
      <section class="artist-page-host">
        {#if spotifyAlbumId}<SpotifyArtist mobileListActions={phone ? mobileListActions : undefined} onDownloadAlbum={queueAlbumWithOwnership} onSearchAlbumSoulseek={soulseekAlbumSearchAvailable ? (title, artist) => void openSoulseekAlbumSearchByTitle(title, artist).catch(failure => setNotice(String(failure))) : undefined} onSearchAlbumYouTube={(title, artists) => void openRegularYouTubeSearch(youtubeSearchText(title, artists.join(" ")))} showProviderCounts={!!spotifyArtistId && showProviderCounts} onSaveCompleteAlbum={async (entry, items, expected) => { await saveCompleteLibraryAlbum(call, entry, items, expected); requestLocalPrefixRefresh(undefined, true); }} onSaveToLibrary={saveTracksToLibrary} onTrackAlbum={(track) => void openTrackAlbum(track)} bind:this={spotifyArtistComponent} navigationSnapshotKey={spotifyNavigationSnapshotKey} artistId={spotifyArtistId || spotifyAlbumId} initialAlbumId={spotifyAlbumId || null} call={spotifyArtistCall} playingTrack={playingTrack} bufferingTrack={loadingPlaybackTrack} {paused} onPlay={playArtistTrack} onPlaylist={addArtistTrack} onAddSelectedToPlaylist={addTracksToPlaylist} onQueueSelected={items=>queueArtistTracks(items,"append")} onAddAlbumToPlaylist={addAlbumToPlaylist} onBrowseArtistProvider={browseArtistProvider} onFavorite={(track)=>void favorite(track)} onDownload={(track)=>void openDownloadChooser(track)} onNext={(track)=>queueArtistTracks([track],"next")} onQueue={(track)=>queueArtistTracks([track],"append")} onArtist={(track)=>void discoverArtist(track)} onContext={(track,event)=>{actionTrack=track;actionAnchor={x:event.clientX,y:event.clientY};}} onAlbumOpening={()=>rememberRoute()} initialScroll={artistScroll} onScroll={(value)=>artistScroll=value}/>{:else}
        <LazyView pendingActions={phone ? mobileListPrelude : undefined} loader={loadArtistPage} label="artist" renderErrorLabel="Couldn't display this artist" componentProps={{ ...artistPageProps, mobilePrelude: phone ? mobileListPrelude : undefined, mobileBack: phone ? mobileBackPrelude : undefined }} volatileProps={artistPlaybackProps} onInstance={captureNativeArtistInstance} />{/if}
      </section>
    {:else if view === "settings" && webDevice.active?.guest}
      <GuestSettings theme={settings.theme ?? "system"} onTheme={value => { settings.theme = value; try { localStorage.setItem("burrata.guest.theme", value); } catch { /* storage unavailable */ } }} />
    {:else if view === "settings"}
      <section class="settings" class:tab-page={phone && phoneTabPage} aria-label="Settings">
        <div class="settings-layout" class:phone-home={phone && settingsHome}>
        <div class="settings-side"><SettingsNavigation active={settingsCategory} desktop={desktop()} {phone} home={settingsHome} summaries={settingsSummaries} {soulseekConfigured} troubleshootingBadge={ytSupportBadge} onchange={(category, target) => void openSettingsCategory(category, target)} /></div>
        {#if !(phone && settingsHome)}<div class="settings-content">
        {#if phone && settingsCategory === "advanced"}<h2>About Burrata · {WEB_CLIENT.appVersion}</h2>{/if}
        {#if settingsCategory === "general"}
        {#if phone}
          <PhoneTabSettings tabs={phoneTabs} onChange={setPhoneTabs} open={phoneTabPage} onOpen={()=>phoneTabPage=true} onClose={()=>phoneTabPage=false} />
          <RowGestureSettings />
          {#if !phoneTabPage}<NarrowNavSettings />{/if}
        {/if}
        <SettingsDisclosure headingId="appearance-settings-title" title="Appearance">
          <SettingRow label="Theme"><SettingChoice id="appearance-theme" label="Theme" value={settings.theme ?? "system"} options={[{value:"dark",label:"Dark"},{value:"light",label:"Light"},{value:"system",label:"System"}]} onchange={(value)=>{settings.theme=value as Settings["theme"];void saveSettingsFields(["theme"],"Appearance saved.");}} /></SettingRow>
          {#if !phone}<SettingRow label="Compact playback bar" hint="Shrinks the bottom player."><input type="checkbox" class="setting-switch" role="switch" id="compact-playback-setting" aria-label="Compact playback bar" checked={settings.compactPlaybackBar !== false} onchange={(event) => { settings.compactPlaybackBar = event.currentTarget.checked; void saveSettingsFields(["compactPlaybackBar"], "Playback bar preference saved."); }} /></SettingRow>{/if}
          <SettingRow label="Show play and view counts" hint="On artist pages and search results." info="Shows Spotify play counts and YouTube views where they are available."><input type="checkbox" class="setting-switch" role="switch" id="provider-counts-setting" aria-label="Show play and view counts" checked={showProviderCounts} onchange={(event) => { settings.showProviderCounts = event.currentTarget.checked; void saveSettingsFields(["showProviderCounts"], "Track count preference saved."); }} /></SettingRow>
          <SettingRow label="Search suggestions" hint="Suggest artists as you type in online search."><input type="checkbox" class="setting-switch" role="switch" id="search-suggestions-setting" aria-label="Search suggestions" checked={settings.searchSuggestionsEnabled !== false} onchange={(event) => { settings.searchSuggestionsEnabled = event.currentTarget.checked; void saveSettingsFields(["searchSuggestionsEnabled"], "Search suggestion preference saved."); }} /></SettingRow>
        </SettingsDisclosure>
        {:else if settingsCategory === "playback"}
        {@const mediaResource = currentStreamMediaResource()}
        {@const mediaJob = streamMediaAnalysisJob?.resourceKey === mediaResource?.key ? streamMediaAnalysisJob : null}
        <SettingsDisclosure headingId="streaming-settings-title" title="Play from">
          <p class="settings-group-hint">Local files always play first; other sources are tried in order.</p>
          <FallbackSettings id="preferred-streaming-source" label="Playback"
            primary={settings.preferredStreamingSource ?? "youtube"}
            fallbackEnabled={settings.streamingFallbackEnabled !== false}
            fallback={settings.streamingFallbackSources ?? ["youtube", "soundcloud", "bandcamp"]}
            sources={[{id:"youtube",name:"YouTube"},{id:"soundcloud",name:"SoundCloud"},{id:"bandcamp",name:"Bandcamp",canLead:false,note:"Fallback only"},{id:"monochrome",name:"Monochrome",note:"Needs a strong recording match"}]}
            onchange={(primary, enabled, sources) => void saveSourceOrder("streaming", primary, enabled, sources)} />
          <SettingRow label="Monochrome (lossless)" hint={supports("open_monochrome_verification") ? "Plays Monochrome in lossless quality when available. If Monochrome asks for a quick check, Burrata shows a notice; meanwhile the song plays from your next source." : "Plays Monochrome in lossless quality when available. If Monochrome asks for a quick check, it can only be done in the Burrata desktop app; meanwhile the song plays from your next source."}><input type="checkbox" class="setting-switch" id="monochrome-lossless-setting" aria-label="Monochrome lossless" checked={settings.monochromeLosslessEnabled === true} onchange={(event) => { settings.monochromeLosslessEnabled = event.currentTarget.checked; void saveSettingsFields(["monochromeLosslessEnabled"], "Monochrome lossless preference saved."); }} /></SettingRow>
        </SettingsDisclosure>
        <SettingsDisclosure headingId="audio-quality-settings-title" title="Audio quality">
          <p class="settings-group-hint">What to play when a source offers several qualities. The playing track’s info says when it had to be lower.</p>
          <SettingRow label="Streaming quality" hint="Hi-res uses 24-bit lossless where a source has it." infoLabel="About streaming quality" info="Hi-res: best available, including 24-bit lossless. Lossless (CD quality): lossless capped at 16-bit. High: high-bitrate lossy streams. Data saver: the smallest acceptable streams (about 96 kbps)."><SettingChoice id="streaming-quality-setting" label="Streaming quality" value={settings.streamingQuality ?? "best"} options={[{value:"best",label:"Hi-res",hint:"Best available, up to 24-bit"},{value:"losslessMax",label:"Lossless (CD quality)",hint:"16-bit, no lossy streams"},{value:"high",label:"High",hint:"High-bitrate lossy"},{value:"dataSaver",label:"Data saver",hint:"Smallest streams, about 96 kbps"}]} onchange={(value) => { settings.streamingQuality = value as Settings["streamingQuality"]; const fields: (keyof Settings)[] = ["streamingQuality"]; if (value === "best" && (settings.hiResCap ?? "none") !== "none") { settings.hiResCap = "none"; fields.push("hiResCap"); } void saveSettingsFields(fields as never, "Audio quality saved."); }} /></SettingRow>
          {#if inAndroidApp()}
            <SettingRow label="On mobile data" hint="Used instead of the choice above when not on Wi-Fi."><SettingChoice id="streaming-quality-mobile-setting" label="Streaming quality on mobile data" value={settings.streamingQualityMobile ?? "same"} options={[{value:"same",label:"Same as above"},{value:"best",label:"Hi-res",hint:"Best available, up to 24-bit"},{value:"losslessMax",label:"Lossless (CD quality)",hint:"16-bit, no lossy streams"},{value:"high",label:"High",hint:"High-bitrate lossy"},{value:"dataSaver",label:"Data saver",hint:"Smallest streams, about 96 kbps"}]} onchange={(value) => { settings.streamingQualityMobile = value === "same" ? null : value as Settings["streamingQualityMobile"]; void saveSettingsFields(["streamingQualityMobile"], "Audio quality saved."); }} /></SettingRow>
          {/if}
          <SettingRow label="If the quality is not available" hint="Applies to lossless choices." infoLabel="About quality fallback" info="Play lower quality plays the best the sources have and says so in the track info. Skip lower quality does not play a source that cannot deliver lossless; playback fails with an explanation if none can."><SettingChoice id="streaming-quality-fallback-setting" label="If the quality is not available" value={settings.streamingQualityFallback ?? "allowLower"} options={[{value:"allowLower",label:"Play lower quality"},{value:"skip",label:"Skip lower quality"}]} onchange={(value) => { settings.streamingQualityFallback = value as Settings["streamingQualityFallback"]; void saveSettingsFields(["streamingQualityFallback"], "Audio quality saved."); }} /></SettingRow>
          <SettingsDisclosure headingId="download-order-settings-title" title="Downloads" level={3}>
            <p class="settings-group-hint">Tried in this order unless you pick a source yourself.</p>
          <FallbackSettings id="preferred-download-source" label="Downloads"
            primary={visiblePreferredDownloadSource}
            fallbackEnabled={settings.downloadFallbackEnabled === true}
            fallback={settings.downloadFallbackSources ?? [...defaultDownloadFallbackSources]}
            sources={downloadSourceOptions}
            onchange={(primary, enabled, sources) => void saveSourceOrder("download", primary, enabled, sources)} />
          <SettingRow label="Fallback quality" hint="When a lossless download falls back to another source." info="Lossless only keeps fallbacks lossless. Chapter downloads keep their selected source.">
            <SettingChoice id="allow-lossy-setting" label="Fallback quality" value={settings.downloadFallbackAllowLossy ? "lossy" : "lossless"} options={[{value:"lossless",label:"Lossless only"},{value:"lossy",label:"Allow lossy fallback"}]} onchange={(value) => { settings.downloadFallbackAllowLossy = value === "lossy"; void saveSettingsFields(["downloadFallbackAllowLossy"], "Download fallback preference saved."); }} />
          </SettingRow>
          </SettingsDisclosure>
        </SettingsDisclosure>
        <SettingsDisclosure headingId="matching-settings-title" title="Matching">
          <SettingRow label="Recording matching" hint={settings.matchingLevel === "flexible" ? "Also uses the alternatives you allow under Advanced." : "Plays only the requested recording; metadata may differ."} infoLabel="About recording matching" info="This app-wide rule applies to both playback and downloads. Strict plays only the requested recording, allowing metadata and credit variations. Flexible can also use the alternatives you allow under Advanced, such as another release, live version or remix, labeled when used.">
            <SettingChoice id="recording-matching" label="Recording match level" value={settings.matchingLevel === "flexible" ? "flexible" : "balanced"} options={[{value:"balanced",label:"Strict"},{value:"flexible",label:"Flexible"}]} onchange={(value) => { settings.matchingLevel = value as "balanced" | "flexible"; void saveSettingsFields(["matchingLevel"], "Recording matching saved."); }} />
          </SettingRow>
        </SettingsDisclosure>
        <SettingsDisclosure headingId="landscape-seek-title" title="Now Playing display">
          <SettingRow label="Artwork background" hint="Ambient blurs the cover behind the whole screen; Black uses a plain background.">
            <select id="np-background-setting" aria-label="Artwork background" value={npBackground} onchange={(event) => { npBackground = event.currentTarget.value as typeof npBackground; }}>
              <option value="ambient">Ambient (default)</option><option value="black">Black</option>
            </select>
          </SettingRow>
          {#if npBackground === "ambient"}
          <SettingRow label="Background movement" hint="How the blurred cover moves. Reduce motion always keeps it still.">
            <select id="np-movement-setting" aria-label="Background movement" value={npMovement} onchange={(event) => { npMovement = event.currentTarget.value as BackgroundMovement; }}>
              <option value="still">Still</option><option value="drift">Slow drift (default)</option><option value="lively">Lively</option>
            </select>
          </SettingRow>
          {/if}
          <SettingRow label="Tint player with cover colors" hint="The queue, track info and playback bar take glass and accent colors from the cover. Colors that would be hard to read fall back to the theme.">
            <select id="np-cover-tint-setting" aria-label="Tint player with cover colors" value={npCoverTint} onchange={(event) => { npCoverTint = parseCoverTintMode(event.currentTarget.value); }}>
              <option value="fullscreen">Full screen only (default)</option><option value="everywhere">Everywhere</option><option value="off">Off</option>
            </select>
          </SettingRow>
          <SettingRow label="Analyze streams ahead of playback" hint="Builds the waveform and beat grid for streamed songs before you reach them. Uses about 40–100 MB of memory (less on Android) while a waveform or beat view is open. Look-ahead releases its audio buffers about 20 seconds after the last view closes." infoLabel="About analyzing streams ahead" info="Only runs while the waveform seek bar, the beat grid or beat effects are visible. Turn it off to analyze streams only from what has already played. Applies to every device using this library."><input type="checkbox" id="np-analyze-ahead-setting" class="setting-switch" role="switch" aria-label="Analyze streams ahead of playback" checked={settings.analyzeStreamsAhead !== false} onchange={(event) => { settings.analyzeStreamsAhead = event.currentTarget.checked; void saveSettingsFields(["analyzeStreamsAhead"], "Stream look-ahead preference saved."); }} /></SettingRow>
          <SettingRow label="Artwork style" hint="Spinning record shows the cover as a vinyl label that turns while music plays (still when Reduce motion is on).">
            <select aria-label="Artwork style" value={npArtworkStyle} onchange={(event) => { npArtworkStyle = event.currentTarget.value as typeof npArtworkStyle; }}>
              <option value="square">Square (default)</option><option value="record">Spinning record</option>
            </select>
          </SettingRow>
          {#if npArtworkStyle === "record"}
          <SettingRow label="Record label" hint="Cover as label shows a small round crop of the cover in the middle of a darkened disc instead of full-size art.">
            <select aria-label="Record label" value={npRecordLabel} onchange={(event) => { npRecordLabel = event.currentTarget.value === "cover" ? "cover" : "none"; }}>
              <option value="none">None, full art (default)</option><option value="cover">Cover as label</option>
            </select>
          </SettingRow>
          {/if}
          <SettingRow label="Keep a slim seek bar when controls hide" hint="When the playback bar fades out in the artwork view, a thin seek line with your place and bookmarks stays at the bottom. Hover or tap brings the full bar back.">
            <input type="checkbox" id="np-slim-keep-setting" aria-label="Keep a slim seek bar when controls hide" checked={npSlimKeep} onchange={(event) => { npSlimKeep = event.currentTarget.checked; }} />
          </SettingRow>
          <SettingRow label="Hide controls in artwork view" hint="Playback controls fade out after a few seconds without input and return on any movement, tap or key. They stay while paused.">
            <input type="checkbox" id="np-hide-controls-setting" aria-label="Hide controls in artwork view" checked={npHideControls} onchange={(event) => { npHideControls = event.currentTarget.checked; }} />
          </SettingRow>
          {#if !phone}
          <SettingRow label="Artwork and lyrics side by side" hint="Wide windows only: artwork on the left, synced lyrics on the right. Narrow windows keep the normal view.">
            <input type="checkbox" id="np-side-lyrics-setting" aria-label="Artwork and lyrics side by side" checked={npSideLyrics} onchange={(event) => { npSideLyrics = event.currentTarget.checked; }} />
          </SettingRow>
          {/if}
          {#if npArtworkStyle === "record"}
          <SettingRow label="Spin speed" hint="Follow tempo uses the track's BPM (or the live BPM when it is on); without one the record turns at 33⅓ rpm.">
            <select aria-label="Spin speed" value={npSpinSpeed} onchange={(event) => { npSpinSpeed = event.currentTarget.value as SpinSpeed; }}>
              <option value="still">Still (no rotation)</option><option value="record">Record speed (33⅓ rpm)</option><option value="bar">Follow tempo: one turn per bar</option><option value="beat">Follow tempo: one turn per beat</option>
            </select>
          </SettingRow>
          {/if}
          <SettingRow label="Beat pulse" hint="The cover breathes softly with the beat (a few percent, never a flash). Needs an analysed BPM or live BPM. Reduce motion turns it off.">
            <select aria-label="Beat pulse" value={npBeatPulse} onchange={(event) => { npBeatPulse = event.currentTarget.value as BeatStrength; }}>
              <option value="off">Off (default)</option><option value="subtle">Subtle</option><option value="strong">Strong</option>
            </select>
          </SettingRow>
          <SettingRow label="Beat ring" hint="A thin ring around the cover lights one segment per beat and counts bars, with a gentle swell every 8 or 16 bars.">
            <select aria-label="Beat ring" value={npBeatRing} onchange={(event) => { npBeatRing = event.currentTarget.value as BeatStrength; }}>
              <option value="off">Off (default)</option><option value="subtle">Subtle</option><option value="strong">Strong</option>
            </select>
          </SettingRow>
          <SettingRow label="Beat grid instead of the playback bar" hint="In the artwork view the beat grid takes the place of the seek bar: the waveform slides past a fixed now-line with beat and bar lines. Drag it to scrub. The normal bar returns when the pointer touches the bottom edge (phone: tap the time).">
            <input type="checkbox" aria-label="Beat grid instead of the playback bar" checked={npGridBar} onchange={(event) => { npGridBar = event.currentTarget.checked; }} />
          </SettingRow>
          {#if npGridBar}
          <SettingRow label="Beat grid placement" hint="Replaces the playback bar puts the grid in a frosted bar where the seek bar was. Across the artwork draws the waveform and beat lines straight over the centred artwork, with no box. Full width spans the whole view with no box.">
            <select aria-label="Beat grid placement" value={npGridPlacement} onchange={(event) => { npGridPlacement = parseGridPlacement(event.currentTarget.value); }}>
              <option value="bar">Replaces playback bar (default)</option><option value="across">Across the artwork</option><option value="full">Full width</option>
            </select>
          </SettingRow>
          {#if npGridPlacement === "full"}
          <SettingRow label="Full width position" hint="Where the full-width grid sits in the view. The slim seek line stays below the cover.">
            <select aria-label="Full width position" value={npGridVertical} onchange={(event) => { npGridVertical = parseGridVertical(event.currentTarget.value); }}>
              <option value="top">Top</option><option value="centre">Centre</option><option value="bottom">Bottom (default)</option>
            </select>
          </SettingRow>
          {/if}
          <SettingRow label="Beat grid zoom" hint="How much of the track the grid shows. Mouse wheel, pinch or the plus and minus keys change it; a double tap switches to the whole track and back.">
            <select aria-label="Beat grid zoom" value={String(npGridZoom)} onchange={(event) => { npGridZoom = parseGridZoom(event.currentTarget.value); }}>
              <option value="8">8 seconds</option><option value="12">12 seconds (default)</option><option value="16">16 seconds</option><option value="whole">Whole track</option>
            </select>
          </SettingRow>
          <SettingRow label="Show slim seek line" hint="A thin line under the grid that shows how far into the track you are; click it to jump. Hidden for the whole-track zoom and for live radio.">
            <input type="checkbox" aria-label="Show slim seek line" checked={npSlimSeek} onchange={(event) => { npSlimSeek = event.currentTarget.checked; }} />
          </SettingRow>
          <SettingRow label="Snap to beat when releasing" hint="After you drag the grid, playback starts on the nearest beat.">
            <input type="checkbox" aria-label="Snap to beat when releasing" checked={npSnapBeat} onchange={(event) => { npSnapBeat = event.currentTarget.checked; }} />
          </SettingRow>
          {/if}
          <SettingRow label="Output delay" hint={`Lyrics, beat views, the waveform playhead and the party screen follow the sound, not the audio buffer, so AirPlay and Bluetooth speakers need a delay. It is kept per speaker and applied automatically. The fine adjustment (${npBeatLatency > 0 ? "+" : ""}${npBeatLatency} ms) is added on top; a lyric file's own timing is separate.`}>
            <div id="output-delay" tabindex="-1"><OutputDelayControl {...outputDelayControlProps} />
            <input type="range" aria-label="Output delay fine adjustment" min={-BEAT_LATENCY_LIMIT_MS} max={BEAT_LATENCY_LIMIT_MS} step="10" value={npBeatLatency} oninput={(event) => { npBeatLatency = parseBeatLatency(event.currentTarget.value); }} /></div>
          </SettingRow>
          {#if phone}
          <SettingRow label="Seek bar in landscape" hint="Full width puts the seek bar (or waveform) along the bottom or top of the whole screen.">
            <SettingChoice id="landscape-seek-layout" label="Seek bar in landscape" value={landscapeSeek} options={[{value:"compact",label:"Compact"},{value:"bottom",label:"Full width at the bottom"},{value:"top",label:"Full width at the top"}]} onchange={(value) => { landscapeSeek = value as LandscapeSeek; }} />
          </SettingRow>
          {/if}
        </SettingsDisclosure>
        <SettingsDisclosure headingId="transition-settings-title" title="Transitions">
          <CrossfadeSettings
            enabled={settings.crossfadeEnabled === true}
            softNext={settings.softNextEnabled === true}
            softTrackSelection={settings.softTrackSelectionEnabled === true}
            seconds={settings.crossfadeSeconds ?? 5}
            onchange={(enabled, seconds) => {
              settings.crossfadeEnabled = enabled;
              settings.crossfadeSeconds = seconds;
              void saveSettingsFields(["crossfadeEnabled", "crossfadeSeconds"], "Crossfade preference saved.");
            }}
            onsoftnextchange={(enabled) => {
              settings.softNextEnabled = enabled;
              void saveSettingsFields(["softNextEnabled"], "Soft Next preference saved.");
            }}
            onsofttrackselectionchange={(enabled) => {
              settings.softTrackSelectionEnabled = enabled;
              void saveSettingsFields(["softTrackSelectionEnabled"], "Track selection fade preference saved.");
            }}
          />
        </SettingsDisclosure>
        <SettingsDisclosure headingId="listening-settings-title" title="Listening">
          <SettingRow label="Output buffer" hint={settings.outputBuffer === "large" ? "Always asks the audio device for a large buffer (about 350 ms). Steadier over AirPlay or network sinks; Beat and lyric views stay in sync." : settings.outputBuffer === "low" ? "Always uses the device's small, low-latency buffer." : "Small for speakers and headphones; large when the output is an AirPlay, network or virtual sink."} infoLabel="About output buffer" info="A larger buffer gives audio more slack when the computer is busy or the sink is sent over a network, at the cost of a slightly later start and pause. Applies the next time the output opens (after playback has been idle for a couple of seconds).">
            <SettingChoice id="output-buffer" label="Output buffer" value={settings.outputBuffer ?? "automatic"} options={[{value:"automatic",label:"Automatic"},{value:"low",label:"Low"},{value:"large",label:"Large"}]} onchange={(value) => { settings.outputBuffer = value as "automatic" | "low" | "large"; void saveSettingsFields(["outputBuffer"], "Output buffer saved."); }} />
          </SettingRow>
          <LoudnessSettings settings={loudnessSettings} onSettingsSaved={refreshNormalizationSettings} playbackStatus={(nativeSnapshot as (NativePlaybackSnapshot & {loudnessNormalization?: LoudnessPlaybackStatus}) | null)?.loudnessNormalization ?? null} analysisJob={loudnessAnalysisJob} pendingAnalysisCount={pendingLoudnessAssetIds.length} analysisMessage={loudnessAnalysisMessage} onCancelAnalysis={cancelLoudnessAnalysis} onRetryAnalysis={retryQueuedLoudnessAnalysis} />
          <SettingRow label="Play on arrow-key selection" hint="Starts the selected song after a short pause."><input id="auto-preview-setting" class="setting-switch" role="switch" type="checkbox" bind:checked={settings.autoPreview} onchange={()=>void saveSettingsFields(["autoPreview"],"Playback preference saved.")} /></SettingRow>
        </SettingsDisclosure>
        <SettingsDisclosure headingId="radio-settings-title" title="Radio">
          <ReleaseSetup category="playback" onSettingsChanged={()=>void call<Settings>("get_settings").then(value=>settings={...value,matchingLevel:value.matchingLevel??"balanced",playbackStartupTimeoutSeconds:value.playbackStartupTimeoutSeconds??20})}/>
          <SettingRow label="Play radio stations on click" hint="Start playback when opening a station."><input type="checkbox" class="setting-switch" role="switch" id="radio-on-click-setting" aria-label="Play radio stations on click" bind:checked={settings.playRadioOnClick} onchange={()=>void saveSettingsFields(["playRadioOnClick"],"Radio playback preference saved.")} /></SettingRow>
          <SettingRow label="Include radio songs in playback history" hint="Saves identified songs with their station and time."><input type="checkbox" class="setting-switch" role="switch" id="radio-history-setting" bind:checked={includeRadioHistory} onchange={()=>void run(()=>call("set_radio_history_setting",{enabled:includeRadioHistory}))}/></SettingRow>
        </SettingsDisclosure>
        <SettingsAdvanced id="playback-advanced" summary="Timing, sources, matching and analysis">
          <SettingRow label="Playback startup timeout" hint="How long a source may take to start."><SettingChoice id="playback-startup-timeout" label="Playback startup timeout" value={settings.playbackStartupTimeoutSeconds ?? 20} options={[{value:20,label:"20 seconds"},{value:30,label:"30 seconds"},{value:45,label:"45 seconds"}]} onchange={(value)=>{settings.playbackStartupTimeoutSeconds=Number(value) as Settings["playbackStartupTimeoutSeconds"];void saveSettingsFields(["playbackStartupTimeoutSeconds"],"Startup timeout saved.");}} /></SettingRow>
          <SettingRow label="Prefer matched sources over playlist links" info="Off tries the linked audio first, then verified alternatives if it fails. Explicit source choices stay locked."><input type="checkbox" class="setting-switch" role="switch" id="playlist-source-preference-setting" bind:checked={settings.overridePlaylistTrackUrls} onchange={()=>void saveSettingsFields(["overridePlaylistTrackUrls"],"Playlist source preference saved.")} /></SettingRow>
          <SettingRow label="Link albums to YouTube Music for faster, exact playback" hint="Matches an album once, then plays each track from its album audio."><input type="checkbox" class="setting-switch" role="switch" id="album-youtube-music-linking-setting" aria-label="Link albums to YouTube Music for faster, exact playback" checked={settings.albumYoutubeMusicLinking !== false} onchange={(event) => { settings.albumYoutubeMusicLinking = event.currentTarget.checked; void saveSettingsFields(["albumYoutubeMusicLinking"], "Album linking saved."); }} /></SettingRow>
          <SettingRow label="Prefer my library copy" hint="Plays your own file or Jellyfin/Navidrome copy instead of a stream or video of the same recording. Live, remix and other versions never match."><input type="checkbox" class="setting-switch" role="switch" id="prefer-library-copy-setting" aria-label="Prefer my library copy" checked={settings.preferLibraryCopy !== false} onchange={(event) => { settings.preferLibraryCopy = event.currentTarget.checked; void saveSettingsFields(["preferLibraryCopy"], "Library copy preference saved."); }} /></SettingRow>
          {#if settings.preferLibraryCopy !== false}<SettingRow label="Library copy quality" hint="Which copies may replace the stream."><SettingChoice id="library-copy-quality" label="Library copy quality" value={settings.libraryCopyQuality ?? "any"} options={[{value:"any",label:"Any"},{value:"preferLossless",label:"Prefer lossless"},{value:"losslessOnly",label:"Lossless only"}]} onchange={(value)=>{settings.libraryCopyQuality=value as Settings["libraryCopyQuality"];void saveSettingsFields(["libraryCopyQuality"],"Library copy quality saved.");}} /></SettingRow>{/if}
          <SettingRow label="Prepare saved radio songs" hint="Caches playable sources in the background."><input type="checkbox" class="setting-switch" role="switch" id="radio-source-preparation-setting" aria-label="Prepare saved radio songs" checked={settings.backgroundSourcePreparation !== false} onchange={(event) => { settings.backgroundSourcePreparation = event.currentTarget.checked; void saveSettingsFields(["backgroundSourcePreparation"], "Background preparation saved."); }} /></SettingRow>
          <LoudnessSettings part="idle" settings={loudnessSettings} onSettingsSaved={refreshNormalizationSettings} />
          {#if settings.matchingLevel === "flexible"}
            <SettingsDisclosure headingId="flexible-matching-settings" title="Flexible matching" level={3}>
              <FlexibleMatchingSettings value={settings.flexibleMatching} noticePending={settings.flexibleMatchingNoticePending === true} onchange={(value)=>{settings.flexibleMatching=value;void saveSettingsFields(["flexibleMatching"],"Flexible matching saved.");}} onNoticeDismiss={()=>{settings.flexibleMatchingNoticePending=false;void saveSettingsFields(["flexibleMatchingNoticePending"],"Matching notice dismissed.");}} />
            </SettingsDisclosure>
          {/if}
          <SettingsDisclosure headingId="open-song-source-settings" title="Opening a song’s source" level={3}>
            <SettingRow label="Pause playback" hint="When opening the playing track’s source."><input type="checkbox" class="setting-switch" role="switch" bind:checked={settings.pauseOnSourceOpen} onchange={()=>void saveSettingsFields(["pauseOnSourceOpen"],"Playback preference saved.")} /></SettingRow>
            <SettingRow label="Open at the current position" hint="YouTube and SoundCloud only."><input type="checkbox" class="setting-switch" role="switch" bind:checked={settings.sourceOpenAtPosition} onchange={()=>void saveSettingsFields(["sourceOpenAtPosition"],"Playback preference saved.")} /></SettingRow>
          </SettingsDisclosure>
          <SettingsDisclosure headingId="audio-analysis-settings" title="Audio analysis" level={3}>
            <SettingRow label="Show live BPM and key" hint="Estimate tempo and key while listening." infoLabel="About live BPM and key" info="Uses recent audio while listening. Estimates may change as the song plays and do not update saved metadata. Enabling analysis uses additional processing power."><input type="checkbox" class="setting-switch" role="switch" aria-label="Enable live BPM and key" checked={settings.liveBpmEnabled === true} onchange={(event) => { settings.liveBpmEnabled = event.currentTarget.checked; void saveSettingsFields(["liveBpmEnabled"], "Live playback estimate preference saved."); }} /></SettingRow>
            <StreamMediaAnalysisSettings
              enabled={streamMediaAnalysisEnabled}
              status={streamMediaAnalysisStatus}
              onEnabledChange={(enabled)=>streamMediaAnalysisEnabled=enabled}
              mediaEligible={Boolean(desktop() && mediaResource)}
              mediaState={streamMediaAnalysisStartingKey === mediaResource?.key ? "starting" : mediaJob ? mediaJob.state === "queued" || mediaJob.state === "running" || mediaJob.state === "cancelling" ? "running" : "idle" : "idle"}
              mediaStatus={streamMediaAnalysisStartingKey === mediaResource?.key || mediaJob ? streamMediaAnalysisStatus : ""}
              onMediaStart={() => { const resource = currentStreamMediaResource(); if (resource) { attemptedStreamMediaAnalysis.add(resource.key); void startStreamMediaAnalysis(resource); } }}
              onMediaCancel={() => void cancelStreamMediaAnalysis()}

              cachedResult={cachedStreamAnalysis && cachedStreamAnalysisOwnerKey === cachedStreamAnalysisCurrentOwnerKey ? `Whole-track analysis${cachedStreamAnalysis.bpm ? ` · ${cachedStreamAnalysis.bpm.bpm.toFixed(1)} BPM${cachedStreamAnalysis.bpm.relatedTempoAlternativeBpm ? ` (tempo alternative ${cachedStreamAnalysis.bpm.relatedTempoAlternativeBpm.toFixed(1)})` : ""}` : ""}${cachedStreamAnalysis.key ? ` · ${cachedStreamAnalysis.key.key}` : ""}` : ""}

              localEligible={Boolean(waveformEnabled && waveformLocalAssetId)}
              localBusy={Boolean(localWaveformAnalysisJobId)}
              localStatus={localWaveformAnalysisStatus}
              onLocalStart={() => void analyzeCurrentLocalWaveform()}
              onLocalCancel={() => void cancelLocalWaveformAnalysis()}
            />
          </SettingsDisclosure>
        </SettingsAdvanced>
        {:else if settingsCategory === "library"}
        <SettingsDisclosure headingId="music-folders-settings-title" title="Music folders">
          <MusicFolders {call} onChange={() => { directoryRootsRevision++; }} />
        </SettingsDisclosure>
        <SettingsDisclosure headingId="favorites-settings-title" title="Favorites">
          <PlaylistSettings part="favorites" preferences={playlistPreferences} collections={visibleCollections.filter(item=>!latestImports.some(imported=>imported.collectionId===item.id))} {call} onchange={(value)=>{playlistPreferences=value;void refreshFavorites();}} oncollections={()=>refreshCollections()}/>
        </SettingsDisclosure>
        <SettingsDisclosure headingId="playlist-files-settings-title" title="Playlist files">
          <SettingRow label="Keep playlist files (M3U) in sync" hint="Written to Music/Playlists." infoLabel="About playlist files" info="Automatically read and update playlists, Liked Songs, and listening history as M3U8 files in your Music/Playlists folder. Off leaves existing files in place. Manual playlist import and export remain available."><input type="checkbox" class="setting-switch" role="switch" id="playlist-mirroring-setting" disabled={Boolean(busy)} checked={settings.playlistMirroringEnabled !== false} onchange={(event) => { settings.playlistMirroringEnabled = event.currentTarget.checked; void saveSettingsFields(["playlistMirroringEnabled"], "Playlist mirroring preference saved."); }} /></SettingRow>
          <PlaylistFolderSetting {call} folderId={settings.playlistFolderId ?? ""} onChange={(id) => { settings.playlistFolderId = id; void saveSettingsFields(["playlistFolderId"], id ? "Playlist folder saved." : "Playlist files are no longer copied."); }} />
          <SettingRow label="Keep older copies of playlist files" hint="So a change to a synced playlist can be undone." infoLabel="About playlist copies" info="Burrata keeps compressed copies of each synced playlist file. Off keeps only the newest copy. The newest copy is always kept; older copies beyond the number below are removed."><input type="checkbox" class="setting-switch" role="switch" id="playlist-snapshot-history-setting" disabled={Boolean(busy)} checked={settings.playlistSnapshotHistory !== false} onchange={(event) => { settings.playlistSnapshotHistory = event.currentTarget.checked; void saveSettingsFields(["playlistSnapshotHistory"], "Playlist copy history saved."); }} /></SettingRow>
          {#if settings.playlistSnapshotHistory !== false}
            <SettingRow label="Copies to keep per playlist" hint="Default 20." indent><input type="number" min="1" max="100" id="playlist-snapshot-keep-setting" disabled={Boolean(busy)} value={settings.playlistSnapshotKeep ?? 20} onchange={(event) => { const next = Math.min(100, Math.max(1, Math.round(Number(event.currentTarget.value) || 20))); settings.playlistSnapshotKeep = next; void saveSettingsFields(["playlistSnapshotKeep"], "Playlist copy history saved."); }} /></SettingRow>
          {/if}
          <SettingRow label="Playlists to sync" hint="Per-playlist options for saved files." indent wrap={false}><button onclick={() => playlistMirrorSettingsTarget = { collectionId: null }}>Choose playlists to sync…</button></SettingRow>
          {#if mirrorStatus.includes("DJ XML")}<p role="status">{mirrorStatus}</p>{/if}
          <PlaylistSettings part="exports" preferences={playlistPreferences} collections={visibleCollections} {call} includeYtdlpSearchDefault={includeYtdlpSearchDefault} onYtdlpSearchDefaultChange={(enabled)=>includeYtdlpSearchDefault=enabled} onchange={(value)=>{playlistPreferences=value;void refreshFavorites();}} />
          <RestoredPlaylistSyncSettings {call} desktop={desktop()} />
          <LazyView loader={loadRestoreWorkReview} label="restore review" componentProps={{ onReviewed: updateStreamMediaAnalysisRestorePolicy }} />
        </SettingsDisclosure>
        <SettingsAdvanced id="library-advanced" summary="Library view, shortcuts and playlist file details">
          <SettingRow label="Artist linking">
            <SettingChoice label="Artist linking" value={artistLinkingPreset} options={[{value:"strict",label:"Strict"},{value:"balanced",label:"Balanced"},{value:"relaxed",label:"Relaxed"}]} onchange={(value) => { settings.artistLinking = { preset: value as NonNullable<Settings["artistLinking"]>["preset"] }; void saveArtistLinking({}); }} />
          </SettingRow>
          <details>
            <summary>Advanced artist linking</summary>
            {#each [
              { key: "minSharedReleases", label: "Minimum shared releases", min: 0, max: 3, fallback: artistLinkingPreset === "strict" ? 2 : 1 },
              { key: "minSharedTracks", label: "Minimum shared tracks", min: 0, max: 5, fallback: artistLinkingPreset === "strict" ? 3 : 2 },
              { key: "distinctiveMinWords", label: "Distinctive title words", min: 1, max: 6, fallback: 2 },
              { key: "distinctiveMinLetters", label: "Distinctive title letters", min: 1, max: 20, fallback: 6 },
            ] as field (field.key)}
              {@const key = field.key as "minSharedReleases" | "minSharedTracks" | "distinctiveMinWords" | "distinctiveMinLetters"}
              <SettingRow label={field.label}>
                <input type="number" aria-label={field.label} min={field.min} max={field.max}
                  value={settings.artistLinking?.[key] ?? field.fallback}
                  onchange={(event) => {
                    const value = event.currentTarget.valueAsNumber;
                    void saveArtistLinking({ [key]: Number.isFinite(value) ? Math.max(field.min, Math.min(field.max, Math.trunc(value))) : null });
                  }} />
              </SettingRow>
            {/each}
            <SettingRow label="Allow unique-name links">
              <input type="checkbox" class="setting-switch" role="switch" aria-label="Allow unique-name links"
                checked={settings.artistLinking?.allowUniqueName ?? artistLinkingPreset !== "strict"}
                onchange={(event) => void saveArtistLinking({ allowUniqueName: event.currentTarget.checked })} />
            </SettingRow>
            <SettingRow label="Auto-unlink on contradiction">
              <input type="checkbox" class="setting-switch" role="switch" aria-label="Auto-unlink on contradiction"
                checked={settings.artistLinking?.autoUnlinkOnContradiction ?? true}
                onchange={(event) => void saveArtistLinking({ autoUnlinkOnContradiction: event.currentTarget.checked })} />
            </SettingRow>
          </details>
          <SettingRow label="Group editions when a source doesn't specify the release type" hint="Compare editions with missing release types in artist discographies." info="Burrata still verifies the complete track lists and artist credits before grouping. This setting only affects discography grouping.">
            <input id="group-unspecified-release-types-setting" class="setting-switch" role="switch" type="checkbox"
              aria-label="Group editions when a source doesn't specify the release type"
              checked={settings.groupUnspecifiedReleaseTypes !== false}
              onchange={event => {
                settings.groupUnspecifiedReleaseTypes = event.currentTarget.checked;
                void saveSettingsFields(["groupUnspecifiedReleaseTypes"], "Edition grouping preference saved.");
              }} />
          </SettingRow>
          <SettingRow label="Artist biography sources" hint="The first source with a biography is shown; you can still switch per artist on the artist page.">
            <ArtistSourceOrder label="Artist biography source order" order={settings.artistBiographySourceOrder} defaults={DEFAULT_BIOGRAPHY_ORDER}
              onchange={order => { settings.artistBiographySourceOrder = order; void saveSettingsFields(["artistBiographySourceOrder"], "Artist biography source order saved."); }} />
          </SettingRow>
          <SettingRow label="Artist photo sources" hint="The first source with a photo is shown; you can still switch per artist on the artist page.">
            <ArtistSourceOrder label="Artist photo source order" order={settings.artistImageSourceOrder} defaults={DEFAULT_IMAGE_ORDER}
              onchange={order => { settings.artistImageSourceOrder = order; void saveSettingsFields(["artistImageSourceOrder"], "Artist photo source order saved."); }} />
          </SettingRow>
          <SettingRow label="Show catalog provider filter" hint="Adds a provider filter to Library." info="Filter Library artists and albums by providers such as MusicBrainz or Spotify."><input id="library-catalog-filter-setting" class="setting-switch" role="switch" type="checkbox" checked={settings.showLibraryCatalogFilter === true}
            onchange={event => {
              settings.showLibraryCatalogFilter = event.currentTarget.checked;
              void saveSettingsFields(["showLibraryCatalogFilter"], "Catalog provider filter preference saved.");
            }} /></SettingRow>
          <SettingRow label="Mark radio songs that couldn't be played" hint="Shows “Needs a source” on a saved radio song after Burrata failed to play it." info="Off by default. The mark clears when the song plays."><input id="mark-unplayable-radio-setting" class="setting-switch" role="switch" type="checkbox" checked={settings.markUnplayableRadioSongs === true}
            onchange={event => {
              settings.markUnplayableRadioSongs = event.currentTarget.checked;
              void saveSettingsFields(["markUnplayableRadioSongs"], "Radio song marking preference saved.");
            }} /></SettingRow>
          <PlaylistSettings part="shortcuts" preferences={playlistPreferences} collections={visibleCollections.filter(item=>!latestImports.some(imported=>imported.collectionId===item.id))} {call} onchange={(value)=>{playlistPreferences=value;void refreshFavorites();}} oncollections={()=>refreshCollections()}/>
          <SettingsDisclosure headingId="dj-xml-settings" title="DJ XML" level={3}>
            <SettingRow label="Music folder on the DJ computer" hint="Optional file URL if the path differs." info="Selected playlists share one iTunes library XML file in Music/Playlists. Enter a file URL if you keep music at a different path on the DJ computer.">
              <input value={settings.djXmlTargetMusicRoot ?? ""} placeholder="file:///D:/Music"
                disabled={Boolean(busy)}
                onchange={(event) => {
                  settings.djXmlTargetMusicRoot = event.currentTarget.value.trim();
                  void saveSettingsFields(["djXmlTargetMusicRoot"], "DJ music folder saved.");
                }} />
            </SettingRow>
          </SettingsDisclosure>
          <HistoryMirrorSettings {call} desktop={desktop()} />
          <PlaylistEnrichmentSettings {call} desktop={desktop()} />
          <LocalPlaylistFiles mode="settings" {settings} onChange={(value) => (settings = value)} onSave={() => void saveSettingsFields(["playlistDirectories"],"Playlist folders saved.")} />
        </SettingsAdvanced>
        {#if desktop()}<SettingsDisclosure id="backup-settings" headingId="backup-restore-title" title="Backup & restore"><LazyView loader={loadBackupRestore} label="backup settings" componentProps={{ inspectBackup: inspectBackupForUi, createBackup: createBackupForUi, restoreBackup: restoreBackupForUi, chooseMediaRoot: chooseBackupMediaRoot, estimateBackup: estimateBackupForUi, cancelJob: cancelBackupJob, loadActiveBackupJob, subscribeBackupProgress, loadSchedule: loadBackupSchedule, saveSchedule: saveBackupSchedule, chooseScheduleDestination: chooseBackupScheduleDestination, exportSettings: exportBackupSettings, inspectSettings: inspectBackupSettings, applySettings: applyBackupSettings, previewRestore: previewBackupRestore, allowReplace: true, inSettings: true, resetSettings: resetApplicationSettings, onSettingsReset: applyApplicationSettingsReset, factoryReset: (confirmation: string) => call<void>("factory_reset", { confirmation }), saveBackupCopy: saveBackupCopyForUi }} /></SettingsDisclosure>{/if}
        {:else if settingsCategory === "downloads"}
        <SettingsDisclosure headingId="download-save-settings-title" title="Save to">
          <SettingRow id="music-folder-setting" label="Music folder" hint="Finished downloads are saved here." wrap={false} wide>
            <FolderField label="Music folder" value={settings.musicDirectory} disabled={busy>0}
              nativeCommand={supports("choose_music_directory") ? () => call<string | null>("choose_music_directory") : undefined}
              onPick={(path) => { settings.musicDirectory = path; if (supports("choose_music_directory")) { persistedMusicDirectory = path; setNotice("Music folder saved."); } else saveMusicDirectory(); }}
              onTyped={(path) => { settings.musicDirectory = path; saveMusicDirectory(); }} />
          </SettingRow>
          <SettingRow label="Moved library folder" hint="Relink database paths when downloaded files already moved to another folder.">
            {#if supports("pick_directory")}<button type="button" disabled={busy>0} onclick={() => void startRelocateMovedFolder(settings.musicDirectory)}>Relink moved folder…</button>{/if}
            {#if relocateUndoSummary}
              <button type="button" disabled={busy>0} onclick={() => void undoRelocateMovedFolder()}>Undo last relink ({relocateUndoSummary.movedCount})</button>
            {/if}
          </SettingRow>
          <SettingRow label="Folder layout" hint={settings.downloadLayout === "flat" ? "Music/Artist - Title.ext (all files in one folder)" : settings.downloadLayout === "playlist" ? "Music/Playlists/Name/Artist - Title.ext (playlist folders)" : "Music/Album Artist/Album (Year)/01 - Title.ext · works with Lidarr, Jellyfin, Plex and Navidrome"} infoLabel="About folder layout" info="Playlist folders apply to downloads started from a saved local playlist. Organized folder layout applies when no playlist folder is active. This setting applies to new downloads.">
            <SettingChoice id="download-layout-setting" label="Download folder layout" value={settings.downloadLayout === "artistAlbum" ? "lidarrJellyfin" : (settings.downloadLayout ?? "lidarrJellyfin")} options={[{value:"lidarrJellyfin",label:"Artist / Album (Year) / Track"},{value:"playlist",label:"Playlist folders"},{value:"flat",label:"Flat (all files in one folder)"}]} onchange={(value) => { settings.downloadLayout = value as Settings["downloadLayout"]; void saveSettingsFields(["downloadLayout"], "Download folder layout saved."); }} />
          </SettingRow>
          {#if desktop()}
            <DownloadReorganizationPreview
              preview={() => call("preview_organize_downloads")}
              start={(undo, previewId) => call("start_organize_downloads", { undo, previewId })}
              status={async () => (await call<{ progress: OrganizeProgress | null }>("get_organize_downloads")).progress ?? null}
              cancel={(id) => call("cancel_organize_downloads", { id })}
              onchange={() => refreshJobs()}
            />
          {/if}
        </SettingsDisclosure>
        <SettingsDisclosure headingId="download-settings-title" title="Download from">
          <p class="settings-group-hint">Tried in this order unless you pick a source yourself.</p>
          <p class="settings-group-hint">Order and fallback quality are in Playback › Audio quality.</p>
          <ServerDownloadSettings autoPick={settings.autoPickDownloadSource === true} onAutoPick={(value) => void saveAutoPickDownloadSource(value)}
            manageIncoming={supports("get_network_share") && supports("revoke_paired_device")} />
          <SettingRow label="Clear finished downloads from the list" hint="Removes list entries only, never files or library records."><SettingChoice id="download-clear-finished" label="Clear finished downloads from the list" value={settings.downloadClearFinishedDays ?? 7} options={[{value:1,label:"After 1 day"},{value:7,label:"After 7 days"},{value:30,label:"After 30 days"},{value:0,label:"Never"}]} onchange={(value)=>{settings.downloadClearFinishedDays=Number(value) as Settings["downloadClearFinishedDays"];void saveSettingsFields(["downloadClearFinishedDays"],"Download list setting saved.");}} /></SettingRow>
          <SettingRow label="Recording matching" hint="Set in Playback; applies to downloads too." wrap={false}>
            <button type="button" id="download-recording-matching" onclick={() => void openSettingsCategory("playback", "recording-matching")}>{settings.matchingLevel === "exact" ? "Exact" : settings.matchingLevel === "flexible" ? "Flexible" : "Balanced"}</button>
          </SettingRow>
        </SettingsDisclosure>
        <SettingsDisclosure headingId="after-download-settings-title" title="After download">
          <SettingRow label="Embed lyrics in downloaded files" hint="For offline lyrics." infoLabel="About embedded lyrics" info="Saves a remembered lyric choice or verified matching lyrics into the audio file for offline use. Downloads without suitable lyrics are saved normally."><input type="checkbox" class="setting-switch" role="switch" id="embed-lyrics-setting" checked={settings.embedLyricsOnDownload === true} onchange={(event)=>{settings.embedLyricsOnDownload=event.currentTarget.checked;void saveSettingsFields(["embedLyricsOnDownload"],"Lyric embedding preference saved.");}} /></SettingRow>
          <AutotagSetup part="main" {...autotagSettings} acoustIdConfigured={autotagSettings.acoustidConfigured} onChanged={(change)=>{autotagSettings={...autotagSettings,...change};void saveAutotagSettings();}} />
        </SettingsDisclosure>
        <SettingsAdvanced id="downloads-advanced" summary={soulseekConfigured ? "Soulseek behavior and tagging details" : "Tagging details"}>
          {#if soulseekConfigured}
            <SettingsDisclosure headingId="soulseek-policy-settings" title="Soulseek" level={3}>
              <SoulseekDownloadPolicy unavailable={settings.soulseekWaitForSource ? "wait" : "continue"} upgrade={settings.soulseekLosslessUpgrades === true} inSourceOrder={visiblePreferredDownloadSource === "slskd" || settings.downloadFallbackEnabled === true && (settings.downloadFallbackSources ?? []).includes("slskd")} onchange={(unavailable,upgrade)=>{settings.soulseekWaitForSource=unavailable==="wait";settings.soulseekLosslessUpgrades=upgrade;void saveSettingsFields(["soulseekWaitForSource","soulseekLosslessUpgrades"],"Soulseek download policy saved.");}} />
            </SettingsDisclosure>
          {/if}
          <SettingsDisclosure headingId="autotag-advanced-settings" title="Tagging" level={3}>
            <AutotagSetup part="advanced" {...autotagSettings} onConfigureAcoustId={()=>void configureAcoustId()} acoustIdConfigured={autotagSettings.acoustidConfigured} onChanged={(change)=>{autotagSettings={...autotagSettings,...change};void saveAutotagSettings();}} />
          </SettingsDisclosure>
        </SettingsAdvanced>
        {:else if settingsCategory === "advanced"}
        <ReleaseSetup category="advanced" onSettingsChanged={()=>void call<Settings>("get_settings").then(value=>settings={...value,matchingLevel:value.matchingLevel??"balanced",playbackStartupTimeoutSeconds:value.playbackStartupTimeoutSeconds??20})}/>
        <div id="playback-diagnostics-settings"><LazyView loader={loadPlaybackDiagnosticsSettings} label="playback diagnostics settings" componentProps={{ call, enabled: settings.playbackDiagnosticsEnabled === true, onEnabledChange: savePlaybackDiagnosticsEnabled }} /></div>
        <ToolSetup {settings} {dependencies} onChange={(value)=>(settings=value)} onCheck={()=>void refreshToolDependencies()} onSave={()=>void saveSettingsFields(["ytDlpPath","ffmpegPath","ffprobePath","jsRuntimePath"],"Tool paths saved.")} checking={busy>0} />
        {/if}
        {#if connectionsVisited}<div class="settings-connections" hidden={settingsCategory !== "connections"}>
          {#if capabilities().web}<InstallApp />{/if}
          {#if capabilities().tauri || inAndroidApp() || (capabilities().web && !capabilities().guest)}
            <SettingsDisclosure headingId="devices-sharing-title" title="Devices & Sharing" bind:open={sharingSettingsOpen}>
              <DevicesAndSharing active={!kioskOpen && settingsCategory === "connections" && sharingSettingsOpen} />
            </SettingsDisclosure>
          {/if}
          <BrowserConnections {call} onWriteSyncChange={(provider,enabled)=>remotePlaylistWriteSyncEnabled={...remotePlaylistWriteSyncEnabled,[provider]:enabled}} onChanged={() => { void refreshSearchSources(); }} onBrowse={(source)=>void searchProviderPlaylists(source)}
            sidebarPlaylists={sidebarLayout.showAccountPlaylists} onSidebarPlaylistsChange={(value) => void persistSidebar({...sidebarLayout,showAccountPlaylists:value})}>
            {#snippet services()}<ConnectionsSetup onChanged={(status) => { updateSoulseekConfiguration(status); lyricsTranslationLanguage=status.settings.lyricsTranslation?.targetLanguage ?? "en";lyricsTranslationEnabled=status.settings.lyricsTranslation?.enabled===true; lyricsTranslationCredentialPresent=status.settings.lyricsTranslation?.provider === "googleFree" || status.settings.lyricsTranslation?.provider === "auto" || status.lyricsTranslationCredential?.present===true;contextLookupConfigured=status.contextLookupAvailable===true;contextLookupRevision++; sourceCapabilities={soulseek:soulseekConfigured,discogs:status.settings.discogsEnabled}; void refreshSearchSources(); void loadAutotagState().catch(()=>{}); }} />{/snippet}
            <div class="media-server-settings">
              <div id="subsonic-settings"><SubsonicSettings {call} status={subsonicStatus} onStatus={status => void acceptMediaServerStatus("subsonic", status)} /></div>
              <div id="jellyfin-settings"><SubsonicSettings provider="jellyfin" {call} status={jellyfinStatus} onStatus={status => void acceptMediaServerStatus("jellyfin", status)} /></div>
            </div>
          </BrowserConnections>
          <div class="settings-apps-assistants" data-group="apps-assistants">
        <ReleaseSetup category="connections" {browserStatus}>
          <div id="assistant-permissions-settings">
            <SettingRow label="Allow playback and playlist changes"><input type="checkbox" class="setting-switch" role="switch" bind:checked={automationPermissions.control} onchange={()=>void saveAutomationPermissions()} /></SettingRow>
            <SettingRow label="Allow downloads and audio analysis"><input type="checkbox" class="setting-switch" role="switch" bind:checked={automationPermissions.manage} onchange={()=>void saveAutomationPermissions()} /></SettingRow>
            <SettingRow label="Allow agents to drive the UI"><input type="checkbox" class="setting-switch" role="switch" bind:checked={automationPermissions.uiControl} onchange={()=>void saveAutomationPermissions()} /></SettingRow>
          </div>
        </ReleaseSetup>
          </div>
        </div>{/if}
        </div>{/if}
        </div>
      </section>
    {:else if view === "search"}
      {#if searchRelease}<ReleaseView {getReleaseEditions} onOpenEdition={edition => void openSearchAlbum(edition)} onSaveCompleteAlbum={saveReleaseToLibrary} onSaveToLibrary={saveTracksToLibrary} bind:this={searchReleaseComponent} playingTrack={playingTrack} bufferingTrack={loadingPlaybackTrack} {paused} release={searchRelease} tracks={searchReleaseTracks} loading={searchReleaseBusy} error={searchReleaseError} onAddAlbumToPlaylist={addAlbumToPlaylist} onPlayAlbum={playReleaseAlbum} onQueueAlbum={(items,resource)=>queueArtistTracks(items,"append",resource)} onPlay={playArtistTrack} onQueue={queueArtistTracks} onDownload={(track)=>void openDownloadChooser(track)} onDownloadAlbum={(items,onReceipt)=>queueReleaseDownload(items,searchRelease!,onReceipt as ((receipt:AlbumBatchReceipt)=>void|Promise<void>)|undefined)} onSearchAlbumYouTube={() => { const release = searchRelease; if (release) void openRegularYouTubeSearch(youtubeSearchText(release.title, release.credits.map(credit => credit.name).join(" "))); }} onSearchAlbumSoulseek={() => openSoulseekAlbumSearch(searchRelease!)} soulseekSearchAvailable={soulseekAlbumSearchAvailable} onFavorite={(track)=>void favorite(track)} onArtist={(track)=>void discoverArtist(track)} onReleaseArtist={(name, artist) => artist ? discoverRelatedArtist(artist, name) : browseArtistProvider(name, "musicbrainz")} onPlaylist={(track)=>void addArtistTrack(track)} onAddSelectedToPlaylist={addTracksToPlaylist} onContext={(track,event)=>{actionTrack=track;actionAnchor={x:event.clientX,y:event.clientY};}} />{:else}
<LazyView loader={loadSearchPanel} label="search" componentProps={searchPanelProps} onInstance={captureSearchPanelInstance} />{/if}
    {:else if view === "radio"}
      <LazyView loader={loadRadioView} label="radio" componentProps={radioViewProps} />
    {:else if view === "source-browser"}
      {#if provider==="spotify" || provider==="youtube"}{#key `${provider}:${remoteOwner}:${remotePlaylistUrl}`}
        {#if remotePlaylistUrl}<LazyView pendingActions={phone ? mobileListPrelude : undefined} loader={loadRemotePlaylistDetail} label="remote playlist" componentProps={{ ...remotePlaylistDetailProps, mobileListActions: phone ? mobileListActions : undefined }} />
        {:else if remoteOwner}<LazyView loader={loadRemotePlaylists} label="remote playlists" componentProps={remotePlaylistsProps} />
        {:else}<section class="provider-search-fallback"><h2>Search {provider === "spotify" ? "Spotify" : "YouTube"} playlists</h2><p>Use main Search to find public playlists. Saved account playlists stay in the sidebar.</p><button class="primary" onclick={() => void searchProviderPlaylists(provider as "spotify" | "youtube")}>Search playlists</button></section>{/if}
      {/key}{:else}<SourcePresets {provider} onImport={importPreset} onOpen={(url)=>void run(()=>call("open_external_url",{url}))} />{/if}
    {:else if view === "directory-browser"}
      <div aria-hidden="true"></div>
    {:else if view === "history"}
      <section class="history-page" aria-label="Listening history" bind:this={historyPage}>
        <form class="history-filters sticky-bar" onsubmit={(event)=>{event.preventDefault();void loadHistory();}} onkeydown={(event)=>{ if (event.key === "Enter" && event.target instanceof HTMLInputElement && event.target.type !== "date") { event.preventDefault(); void loadHistory(); } }}>
          {#if phone}<h1 class="mobile-list-title">History</h1>{@render mobileListBack()}{/if}
          {#snippet historyOptions()}
            <label>From<input type="date" aria-label="History from date" bind:value={historyFrom} onchange={() => void loadHistory()} /></label><label>To<input type="date" aria-label="History to date" bind:value={historyTo} onchange={() => void loadHistory()} /></label>
          {/snippet}
          <ListHeader bind:value={historyQuery} ariaLabel="Search playback history" listName="history" spec={historySpec} bind:filter={() => historyView, setHistoryView} sourceControls={historyOptions}
            resultCount={displayedHistoryItems.length} totalCount={historyItems.length} noun="play" trailing={phone ? mobileListOptions : undefined}
            activeCount={Number(Boolean(historyFrom || historyTo))} oninput={() => void tick().then(() => { if (!historyQuery.trim()) void loadHistory(); })} onClear={() => { historyFrom = ""; historyTo = ""; void loadHistory(); }} />
        </form>
        {#if !phone}<div class="detail-actions"><CollectionActions name="listening history" disabled={!displayedHistoryItems.length} playTitle="Play listening history"
            onPlay={() => playHistoryList(false)}
            onShuffle={() => playHistoryList(true)}
            moreLabel="More history actions" onMore={button => { const r = button.getBoundingClientRect(); historyMenuAnchor = { left: r.left, right: r.right, top: r.top, bottom: r.bottom }; }} /><small class="history-count">{historyTotal.toLocaleString("en-US")} {historyTotal === 1 ? "play" : "plays"}</small></div>{/if}
        {#if historyMenuAnchor}<ActionSheet label="History actions" title="Listening history" anchorRect={historyMenuAnchor} onClose={() => historyMenuAnchor = null} groups={[
          { id: "download", title: "Download and share", entries: [{ id: "export-history", label: "Export history…", icon: "download", destructive: false, primary: false, disabled: false, run: () => { showPortableHistory = true; } }] },
          { id: "remove", title: "Remove", entries: [{ id: "clear-history", label: "Clear history", icon: "remove", destructive: true, primary: false, disabled: !historyItems.length || !supports("clear_playback_history"), run: clearListeningHistory }] },
        ]} />{/if}
        {#if displayedHistoryItems.length}<TrackList {playbackFailed} {playingFromStream} onAlbum={(track) => void openTrackAlbum(track)} virtualizationThreshold={50} orderedRows={displayedHistoryItems.map((item,index)=>({kind:"track" as const,key:item.sessionId,trackIndex:index}))} focusedRowKey={historyFocusedSessionId} tracks={displayedHistoryItems.map(item=>item.track)} listLabel="Playback history tracks" presentation="playlist" playingTrack={playingTrack} bufferingTrack={loadingPlaybackTrack} playingTrackId={playingTrack?.id??""} bufferingTrackId={loadingPlaybackTrack?.id ?? ""} {paused} position={(_,index)=>index+1} meta={historySource} timestamp={(_,index)=>({label:new Date(displayedHistoryItems[index].playedAt).toLocaleString(undefined,{dateStyle:"medium",timeStyle:"short"}),full:new Date(displayedHistoryItems[index].playedAt).toString()})} onPlay={async (track,list,index)=>{ await startPreview(track,false,false,list,index); }} onDownload={(track)=>openDownloadChooser(track)} onFavorite={favorite} onArtist={(track)=>discoverArtist(track)} onNext={(track)=>queueArtistTracks([track],"next")} onQueue={(track)=>queueArtistTracks([track],"append")} onPlaylist={addArtistTrack} onInfo={(track)=>openPlayerPanel("info",track)} onContextRow={(track,rowIndex)=>{actionRow={track,index:rowIndex};}} onContext={(track,event)=>{actionTrack=track;actionAnchor={x:event.clientX,y:event.clientY};}} removeContext={capabilities().tauri ? "history" : undefined} onRemoveRow={(_track,index)=>removeHistoryEntry(index)} initialScroll={historyScroll} scrollContainer={phone ? mainElement : historyPage} onScroll={(value)=>historyScroll=value}/>
        {:else}<EmptyState title={historyBusy?"Loading history…":historyQuery||historyProvider||historyFrom||historyTo?"No matching plays":"Nothing played yet"} hint="Songs appear here when audio starts." />{/if}
        {#if historyHasMore}<button disabled={historyBusy} onclick={()=>void loadHistory(!historyOptionsPending)}>{historyOptionsPending ? "Apply filters and reload" : "Show earlier plays"}</button>{/if}
      </section>
    {:else if view === "downloads"}
      {#if phone}<div class="phone-downloads-intro">
        <button type="button" class="phone-downloads-saved" onclick={() => void openPlaylist(DOWNLOADS_PLAYLIST_ID)}>Downloaded tracks <span aria-hidden="true">›</span></button>
      </div>{/if}
      <LinkedDownloads play={(track) => void playArtistTrack(track)} />
      <DownloadWatches onCount={(count)=>activeDownloadWatchCount=count} onReview={(track)=>openDownloadChooser(track,undefined,undefined,undefined,"slskd")} />
      {#if webDevice.active && !webDevice.active.guest}<ServerDownloads refreshKey={jobs} />{/if}
      <DownloadsList refreshKey={jobs} onSavedSearches={soulseekConfigured ? () => showSavedSoulseekSearches = true : undefined} canShowFile={supports("open_in_file_manager")} onFindSource={(job) => void openDownloadChooser(job.track)} onShowFile={(id) => { const job = jobs.find(item => item.id === id); if (job?.outputPath) void run(() => call("open_in_file_manager", { path: job.outputPath })); }} />
    {:else if view === "library" && mediaServerScope}
      {@const server = mediaServerScope}
      {@const serverStatus = mediaServerStatus(server)}
      {#if serverStatus?.visible}
        {#key JSON.stringify([server, libraryBrowser.subsonicScope ?? null])}
          <LazyView pendingActions={phone ? mobileListPrelude : undefined} loader={loadSubsonicLibrary} label={server === "jellyfin" ? "Jellyfin library" : "Subsonic library"} componentProps={{
            call, provider: server, status: serverStatus, scope: libraryBrowser.subsonicScope, onStatus: (status: SubsonicStatus) => setMediaServerStatus(server, status),
            mobileListActions: phone ? mobileLibraryListActions : undefined,
            onClearScope: () => void chooseLibrarySource(server),
            onPlay: playArtistTrack, onArtist: (track: Track) => discoverArtist(track), onAlbum: (track: Track) => openTrackAlbum(track),
            onFavorite: (track: Track) => void favorite(track), onPlaylist: (track: Track) => addArtistTrack(track),
            onAddSelectedToPlaylist: addTracksToPlaylist, onAddAlbumToPlaylist: addAlbumToPlaylist, onQueue: queueArtistTracks, favoriteIds: favoriteTrackIds,
            onSearchAlbumYouTube: (title: string, artist: string) => void openRegularYouTubeSearch(youtubeSearchText(title, artist)),
            onSearchAlbumSoulseek: soulseekAlbumSearchAvailable ? openSoulseekAlbumSearchByTitle : undefined,
            playingTrack, bufferingTrack: loadingPlaybackTrack, paused, playbackFailed,
          }} />
        {/key}
      {:else}
        <p>Enable the server in Connections to browse its library.</p>
      {/if}
    {:else if view === "library" && (libraryBrowser.tab !== "tracks" || libraryBrowser.entity)}
      <LazyView pendingActions={phone ? mobileListPrelude : undefined} loader={loadLibraryBrowser} label="library" componentProps={{ mobileListActions: phone ? mobileLibraryListActions : undefined, onPlayBookmark: (bookmark: TrackBookmark) => void playTrackBookmark(bookmark), onSaveBookmark: savePlayingBookmark, onOpenAlbumArtist: (name: string, savedTracks: readonly Track[]) => void run(() => openSavedAlbumArtist(name, savedTracks)), onOpenComposerArtist: (name: string, target: ComposerArtistTarget, ids: { musicbrainz?: string | null; spotify?: string | null }) => void run(() => openComposerArtist(name, target, ids)), browserState: libraryBrowser, libraryServers, showCatalogProviderFilter: settings.showLibraryCatalogFilter === true, showProviderCounts, call, onNavigate: navigateLibraryBrowser, onStateChange: updateLibraryBrowser, onBrowse: (entry: LibraryEntity, familyProvider?: string | null) => void run(() => browseLibraryEntity(entry, familyProvider)), onPlay: playArtistTrack, onQueue: queueArtistTracks, onDownload: (track: Track) => void openDownloadChooser(track), onFavorite: (track: Track) => void favorite(track), onPlaylist: (track: Track) => void addArtistTrack(track), onArtist: (track: Track) => void discoverArtist(track), onAlbum: (track: Track) => void openTrackAlbum(track), onContext: (track: Track, event: MouseEvent) => { actionTrack = track; actionAnchor = { x: event.clientX, y: event.clientY }; }, onAddSelectedToPlaylist: (items: Track[]) => void addTracksToPlaylist(items), onDownloadAlbum: (items: Track[]) => queueAlbumWithOwnership(items), onSearchAlbumYouTube: (entry: LibraryEntity) => void openRegularYouTubeSearch(youtubeSearchText(entry.name, entry.artist)), onSearchAlbumSoulseek: (entry: LibraryEntity) => openSoulseekAlbumSearchByTitle(entry.name, entry.artist), soulseekSearchAvailable: soulseekAlbumSearchAvailable, onAddAlbumToPlaylist: addAlbumToPlaylist, playingTrack, bufferingTrack: loadingPlaybackTrack, bufferingTrackId: loadingPlaybackTrack?.id ?? "", playbackFailed, paused }} />
    {:else}
      {#snippet mainTrackActions()}
      <div class="toolbar" class:playlist-toolbar={view === "collections"} class:chart-toolbar={view === "charts"} class:library-toolbar={view === "library"} class:empty-library-toolbar={view === "library" && !showCreatePlaylist}>
        {#if playlistHeroVisible}<button onclick={() => void createNewPlaylist()}>＋ New playlist</button>{/if}
        {#if view === "charts" && !activeBrowserImport}<select
            aria-label="Chart provider"
            bind:value={provider}
            onchange={() => {
              genres = [];
              genreUrl = "";
              void loadGenres();
            }}
          >
            <option value="traxsource">Traxsource</option>
            <option value="beatport">Beatport</option>
          </select>
          <select aria-label="Chart genre" bind:value={genreUrl}>
            <option value="">Choose genre</option>
            {#each genres as g}<option value={g.chartUrl}>{g.name}</option
              >{/each}</select
          >
          <button disabled={!genreUrl} onclick={() => void run(async () => { await call("open_external_url", { url: genreUrl }); })}>Open Top 100 in browser ↗</button>
          <button
            class="primary"
            onclick={() => void loadChart()}
            disabled={!genreUrl}>Browse Top 100</button
          >
          <button onclick={() => void loadChart(true)} disabled={!genreUrl}
            >↻</button
          >
        {:else if view === "library"}
          <button onclick={() => showLibraryCleanup = true}>Review unsorted entries</button>
          <button onclick={() => showEnrichmentReview = true}>Review suggestions</button>

          {#if showCreatePlaylist}<input bind:value={newCollection} placeholder="New playlist name" aria-label="New playlist name" /><button disabled={!newCollection.trim()} onclick={() => void createCollection().then(() => (showCreatePlaylist = false))}>Create</button>{/if}

        {:else if view === "collections"}
          {#if collectionId === DOWNLOADS_PLAYLIST_ID}
            <button aria-label="Open download activity" onclick={()=>{openPlayerPanel("downloads");void refreshJobs();}}>Download activity</button>
            {#if desktop()}
              <button class="danger" disabled={Boolean(busy)} onclick={() => void removeMissingDownloads()}>Remove missing</button>
              {#if downloadsRedownloadConfirmation}
                <button class="primary" disabled={Boolean(busy) || batchRunning} onclick={() => void confirmAbsentDownloads()}>Confirm re-download ({downloadsRedownloadConfirmation.items.length})</button>
                <button onclick={() => downloadsRedownloadConfirmation = null}>Cancel re-download</button>
              {:else}
                <button disabled={Boolean(busy) || batchRunning} onclick={() => void previewAbsentDownloads()}>Re-download all not on disk</button>
              {/if}
            {/if}
          {/if}
          {#if legacyChapterPlaylist && desktop()}
            <button disabled={Boolean(busy)} onclick={() => void redownloadLegacyChapters()}>Re-download missing chapters</button>
            <button class="danger" disabled={Boolean(busy)} onclick={() => void deletePlaylist()}>Remove playlist</button>
          {/if}
          {@const savedCount = currentCollection?.trackCount ?? 0}
          <span class="playlist-action-scope">All {savedCount} saved tracks · filters ignored</span>
          <button onclick={openPlaylistImport}>Import tracks</button>
          {#if renamingPlaylist}<input aria-label="Playlist name" bind:value={renamePlaylistName} onkeydown={(event)=>{if(event.key==="Enter")void renameCurrentPlaylist();if(event.key==="Escape")renamingPlaylist=false;}} /><button onclick={()=>void renameCurrentPlaylist()}>Save name</button>{/if}
          {#if currentPlaylistCreator}<button disabled={Boolean(busy)} onclick={()=>void refreshLinkedPlaylist(collectionId)}>Refresh</button>{#if (currentPlaylistCreator.provider === "spotify" || currentPlaylistCreator.provider === "youtube") && currentPlaylistCreator.canEdit}<LazyView loader={loadPlaylistSync} label="playlist sync" componentProps={{call,bindingId:currentPlaylistCreator.bindingId,enabled:remotePlaylistWriteSyncEnabled[currentPlaylistCreator.provider as "spotify" | "youtube"],onApplied:()=>refreshLinkedPlaylist(collectionId)}} />{/if}{/if}<button class="playlist-context-trigger" aria-label={`More actions for ${pageHeading}`} title="More actions" aria-haspopup="dialog" onclick={openCurrentPlaylistMenu}><MenuIcon name="more" /></button>{/if}
      </div>
      {/snippet}
      {#if !playlistHeroVisible}{@render mainTrackActions()}{/if}
      {#snippet mainChartActions()}
      {#if view === "charts"}<div class="chart-context" class:import-context={Boolean(activeBrowserImport)}>
          <span
            >{playlistHeroVisible ? "" : chart?.title ?? "Genre charts"}{#if chart?.stale}<span class="tag"
                >Cached</span
              >{/if}</span
          >
          <div class="chart-source-actions">

            {#if activeBrowserImport}<label>Import date<select aria-label="Imported playlist version" value={importDateFilter || activeBrowserImport.id} onchange={(event) => { if (event.currentTarget.value === "all") void run(showAllImportDates); else { const version = browserImports.find((item) => item.id === event.currentTarget.value); if (version) void run(() => openBrowserImport(version)); } }}><option value="all">All import dates</option>{#each browserImports.filter((item) => item.sourceUrl === activeBrowserImport?.sourceUrl) as version}<option value={version.id}>{new Date(version.fetchedAt).toLocaleString()} · {version.capturedCount} tracks{version.complete ? "" : " · partial"}</option>{/each}</select></label>{/if}
            {#if chart && !activeBrowserImport}<small class="chart-date"
                >{new Date(chart.fetchedAt).toLocaleString()}</small
              >{/if}{#if !activeBrowserImport && snapshots.length}<select class="desktop-chart-snapshot"
                aria-label="Saved chart snapshots"
                value={chart?.id ?? ""}
                onchange={(e) => void loadSnapshot(e.currentTarget.value)}
              >
                <option value="" disabled>Saved snapshots</option>
                {#each snapshots as s}<option value={s.id}
                    >{new Date(s.fetchedAt).toLocaleString()}</option
                  >{/each}</select
              >{/if}
            {#if activeBrowserImport || chart}
              <button class="playlist-context-trigger" aria-label={`More actions for ${pageHeading}`} title="More actions" aria-haspopup="dialog" onclick={openCurrentPlaylistMenu}><MenuIcon name="more" /></button>
            {/if}
          </div>
        </div>
        {#if !activeBrowserImport}<details class="mobile-chart-tools">
          <summary>Browse charts · {provider === "beatport" ? "Beatport" : "Traxsource"}</summary>
          <div class="mobile-chart-tool-fields">
            <label>Provider<select aria-label="Mobile chart provider" bind:value={provider} onchange={() => { genres = []; genreUrl = ""; void loadGenres(); }}><option value="traxsource">Traxsource</option><option value="beatport">Beatport</option></select></label>
            <label>Genre<select aria-label="Mobile chart genre" bind:value={genreUrl}><option value="">Choose genre</option>{#each genres as g}<option value={g.chartUrl}>{g.name}</option>{/each}</select></label>
            <button disabled={!genreUrl} onclick={() => void run(async () => { await call("open_external_url", { url: genreUrl }); })}>Open Top 100 in browser ↗</button>
        <button class="primary" onclick={() => void loadChart()} disabled={!genreUrl}>Browse Top 100</button>
            <button onclick={() => void loadChart(true)} disabled={!genreUrl}>Refresh chart</button>
            {#if snapshots.length}<label>Saved snapshots<select aria-label="Mobile saved chart snapshots" value={chart?.id ?? ""} onchange={(e) => void loadSnapshot(e.currentTarget.value)}>{#each snapshots as s}<option value={s.id}>{new Date(s.fetchedAt).toLocaleString()}</option>{/each}</select></label>{/if}
            <label class="mobile-chart-url">Chart URL<input aria-label="Mobile chart URL" bind:value={genreUrl} placeholder="Paste a supported chart URL" /></label>
            <button class="mobile-chart-open" disabled={!genreUrl} onclick={() => void loadChart()}>Open chart URL</button>
          </div>
        </details>
        <div class="url-row desktop-chart-url">
          <input
            aria-label="Chart URL"
            bind:value={genreUrl}
            placeholder="Or paste a supported chart URL"
          />
          <button disabled={!genreUrl} onclick={() => void loadChart()}
            >Open chart</button
          >
        </div>{/if}{/if}
      {/snippet}
      {#if !playlistHeroVisible}{@render mainChartActions()}{/if}
      {#if view === "library"}
        {#if mirrorStatus || pausedMirrors.length}<section class="library-overview" aria-label="Playlist file status">
          {#if mirrorStatus}<p class="sync-warning" role="status">{mirrorStatus}</p>{/if}
          {#each pausedMirrors as id}<button onclick={() => void run(async () => { await call("resume_playlist_mirror", { collectionId: id }); await syncMirrors(); })}>Restore M3U · {id === "favorites" ? "Liked Songs" : collections.find((item) => item.id === id)?.name ?? "playlist"}</button>{/each}
        </section>{/if}
        {#if librarySource === "local" || localFilter === "local"}<div class="local-playlist-region"><LocalPlaylistFiles {settings} onSettings={() => void navigate("settings")} onImported={(created) => { void run(async () => { collections = await call<Collection[]>("list_collections"); await openPlaylist(created.id); }); }} /></div>{/if}
      {/if}

      <div class="workspace" class:track-info-open={showTrackDetails} class:other-panel={showPlayingInfo || showQueue || showDownloads}>
        <section class="track-area">
          {#snippet playlistCreator()}
            {#if currentPlaylistCreator?.ownerName || currentPlaylistCreator?.ownerId}
              <p class="playlist-creator">By {#if currentPlaylistCreator.ownerUrl}<button class="creator-profile-link" title="Browse Spotify creator playlists" onclick={() => void openCurrentPlaylistCreator()}>{currentPlaylistCreator.ownerName || currentPlaylistCreator.ownerId} ↗</button>{:else}{currentPlaylistCreator.ownerName || currentPlaylistCreator.ownerId}{/if}</p>
            {/if}
          {/snippet}
      {#snippet playlistHeroHeader()}
                <header class="playlist-header playlist-scroll-header">
      <div class="playlist-identity">
        {#if playlistHeroVisible}<div class="playlist-hero-cover" aria-hidden="true">
          <PlaylistArtwork coverUrl={view === "collections" ? (currentCollection as { artworkUrl?: string | null } | undefined)?.artworkUrl : undefined} urls={playlistHeroArtwork} fallback={view === "favorites" ? "♥" : "♫"} />
        </div>{/if}
        <div class="playlist-title-copy">
        {#if playlistHeroVisible}<span class="playlist-kind">Playlist</span>{/if}
        {#if phone}<h1 class="playlist-hero-name">{pageHeading}</h1>{:else}<p class="playlist-hero-name" aria-hidden="true">{pageHeading}</p>{/if}
        {@render playlistCreator()}
        {#if playlistHeroVisible}<p class="playlist-summary">{playlistHeroCount.toLocaleString()} tracks</p>{/if}
        {#if view === "collections" && collectionId}
          {@const savedCount = currentCollection?.trackCount ?? 0}
          <CollectionActions name={pageHeading} disabled={savedCount === 0 || playlistPlaybackAction !== null} busy={playlistPlaybackAction === "play"}
            playTitle={`Play all ${savedCount} saved tracks in playlist order, ignoring filters`}
            onPlay={() => void playCurrentPlaylist("play")} onShuffle={() => void playCurrentPlaylist("shuffle")}>
            <button type="button" class="collection-more more-trigger" aria-label={`More playlist actions for ${pageHeading}`} aria-haspopup="dialog" aria-expanded={playlistMenuOpen} onclick={event => { const box = event.currentTarget.getBoundingClientRect(); playlistMenuAnchor = { left: box.left, top: box.top, right: box.right, bottom: box.bottom }; playlistMenuOpen = true; }}><MenuIcon name="more" /></button>
          </CollectionActions>
        {/if}
        {#if view === "collections" && collectionId}<NoteCard kind="playlist" label={pageHeading} args={{ playlistId: collectionId }} heading="About this playlist" addLabel="Add playlist note" showWhenEmpty={false} showEdit={false} />{/if}
        </div>
      </div>
      {#if playlistHeroVisible && playlistHeroArtwork[0]}<img class="playlist-ambient" src={playlistHeroArtwork[0]} alt="" aria-hidden="true" />{/if}
                </header>
      {/snippet}

          {#snippet mainTrackFilters()}
          {#if phoneTrackListNavigation}
            <header class="phone-list-filter-with-actions sticky-bar">
              <h1 class="mobile-list-title">Tracks</h1>
              {@render mobileListBack()}
              {@render listSearch()}
            </header>
          {:else if !playlistHeroVisible}
            {@render listSearch()}
          {/if}
          {#if phoneToolsOpen}<button type="button" class="phone-sheet-scrim" aria-label="Close sort and filter" onclick={() => phoneToolsOpen = false}></button>{/if}
          <div bind:this={trackTools} class="table-tools" class:phone-sheet-open={phoneToolsOpen} class:compact-tools={playlistHeroVisible || view === "library"}
            class:selection-only={!phoneToolsOpen && !localPlaylistSelectionMode && !batchSelectionMode && !checked.length && !localSortPending && !batchRunning}>
            <div class="phone-sheet-head"><strong>Sort & filter</strong><button type="button" onclick={() => phoneToolsOpen = false}>Done</button></div>
            {#if phone && playlistHeroVisible}
              {@render mainTrackActions()}
              {@render mainChartActions()}
              {@render playlistCreator()}
              {#if view === "collections" && collectionId}<NoteCard kind="playlist" label={pageHeading} args={{ playlistId: collectionId }} heading="About this playlist" addLabel="Add playlist note" showWhenEmpty={false} showEdit={false} />{/if}
            {/if}
            {#if phone && !swipeHintSeen && view === "library" && sorted.length}<div class="phone-swipe-hint" role="note"><span>Swipe a row right to play it next, left to add it to the queue. Press and hold for more.</span><button type="button" onclick={dismissSwipeHint}>Got it</button></div>{/if}
            {#if view === "collections"}
              {#if !localPlaylistSelectionMode}<button class="sr-only" aria-label="Select playlist tracks" onclick={() => localPlaylistSelectionMode = true}>Select</button>{/if}
            {:else if !batchSelectionMode}
              <button class="sr-only" aria-label="Select tracks for batch actions" onclick={() => batchSelectionMode = true}>Select</button>
            {/if}
            {#if localSortPending}<span aria-live="polite">{(tracks.length ? "Preparing results… Showing the previous view." : "Preparing results…") + (sortPreparedRows > 0 ? ` ${sortPreparedRows.toLocaleString()} songs prepared.` : "")}</span>{/if}
            {#if batchRunning}<span role="status">{batchStatus}</span
              ><button onclick={stopBatchMatching}
                >Stop batch matching</button
              >{/if}<small
              >↑ ↓ select · Space play · S shortlist · R reject</small
            >
          </div>
          {/snippet}
          {@render mainTrackFilters()}
          <div
            class="track-scroll desktop-track-list"
            bind:this={table}
            bind:clientHeight={viewportHeight}
            onscroll={(e) => (scrollTop = e.currentTarget.scrollTop)}
          >
            {#if playlistHeroVisible && phone}
              <div class="playlist-scroll-intro phone-playlist-intro" bind:offsetHeight={playlistIntroHeight}>
                {@render playlistHeroHeader()}
              </div>
            {:else if playlistHeroVisible}
              <div class="playlist-scroll-intro" bind:offsetHeight={playlistIntroHeight}>
                {@render playlistHeroHeader()}
                {@render mainTrackActions()}
                {@render mainChartActions()}
              </div>
            {/if}
            {#if playlistHeroVisible}
              <div class="playlist-scroll-search sticky-toolbar" bind:offsetHeight={playlistSearchHeight}>
                {@render listSearch()}
              </div>
            {/if}
            <!-- The phone Library home covers this list: leave it unrendered (it was ~4000 hidden nodes re-laid-out on every navigation). -->
            {#if !phoneHomeShown}
            {#if virtualized && startRow > 0}<div class="track-list-virtual-spacer" aria-hidden="true" style={`height:${startRow * rowHeight}px`}></div>{/if}
            <TrackList hideSelectStart={phone} onSelectionAction={handleSelectionAction} onCancelSelection={cancelListSelection} onSelectAllSelection={() => { if (view === "collections") selectedLocalOccurrences = localOccurrenceRows.map(row => row.key); else checked = sorted.map(track => track.id); }} selectionRemoveLabel={view === "collections" ? "Remove from playlist" : "Remove"} canMerge={view !== "collections"} selectRequest={playlistSelectRequest} {playbackFailed} {playingFromStream} onNext={(track) => queueArtistTracks([track], "next")} onQueue={(track) => queueArtistTracks([track], "append")} onSwipeRemove={view === "collections" && collectionId ? (track, index) => void removePlaylistEntryAt(track, (virtualized ? startRow : 0) + index) : undefined} removeContext={view === "collections" && collectionId ? "playlist" : undefined} onRemoveRow={(track,index) => removePlaylistEntryAt(track,(virtualized ? startRow : 0) + index)} notesPlaylistId={view === "collections" ? collectionId : null} reorderable={view === "collections" && sort === "rank" && !descending && !filter.trim() && localFilter === "all" && !durationMinimum && !durationMaximum && !notedOnly && !playlistReordering && !localPageLoading} reorderCount={view === "collections" ? playlistMoveLimit : undefined} onReorder={movePlaylistEntry} onInvertSelection={() => {if(view === "collections") selectedLocalOccurrences = invertSelection(localOccurrenceRows.map(row=>row.key),selectedLocalOccurrences); else {checked=invertSelection(sorted.map(track=>track.id),checked);mergeConfirmed=false;}}} onAlbum={(track) => void openTrackAlbum(track)} tracks={virtualized ? visibleTracks : sorted} logicalRowCount={sorted.length} fixedRowHeight={virtualized ? rowHeight : undefined} rowKeys={(virtualized ? visibleTracks : sorted).map((track,index) => `${track.id}:${(virtualized ? startRow : 0) + index}`)} focusedRowKey={view === "collections" ? focusedPlaylistRowKey : null} showLibraryStatus={view === "collections"} listLabel="Recordings" presentation="playlist" playingTrack={playingTrack} bufferingTrack={loadingPlaybackTrack} {paused} selectionMode={view === "collections" ? localPlaylistSelectionMode : batchSelectionMode} selectedTrackId={selected?.id} selectedTrackIds={view === "collections" ? selectedLocalOccurrences : checked} selectionPicked={selectionPickedTracks} selectionKeys={view === "collections" ? localOccurrenceRows.slice(virtualized ? startRow : 0, virtualized ? endRow : sorted.length).map(row => row.key) : undefined} selectionLabel={(track, index) => view === "collections" ? `Select occurrence ${(virtualized ? startRow : 0) + index + 1}: ${track.title} for playlist` : `Select ${track.title}`} trackTitle={(track) => [track.title, bpmAnnotation(track), analysisAnnotation(track, "key")].filter(Boolean).join("\n")} position={(_, index) => (virtualized ? startRow : 0) + index + 1} meta={(track) => [track.bpm != null ? `${analysisAnnotation(track, "bpm") ? "≈" : ""}${String(track.bpm)} BPM` : "", track.key ? `${analysisAnnotation(track, "key") ? "≈" : ""}${track.key}` : "", !track.album && track.label ? track.label : "", track.disposition === "shortlist" ? "Shortlisted" : "", rowDownloadFeedback[track.id] ?? ""].filter(Boolean).join(" · ")} onPlay={(track, _window, index) => select(track, "click", (virtualized ? startRow : 0) + index)} onRowSelect={(track, event, index) => selectTrackRow(track, event, index)} onFavorite={favorite} onDownload={(track) => void openDownloadChooser(track, undefined, undefined, currentSavedPlaylistContext())} onArtist={(track) => void discoverArtist(track)} onContextRow={(track, rowIndex) => { actionRow = { track, index: (virtualized ? startRow : 0) + rowIndex }; }} onContext={(track, event) => { actionTrack = track; const rect = event.type === "contextmenu" ? null : (event.currentTarget as HTMLElement).getBoundingClientRect(); actionAnchor = rect ? { x: rect.right, y: rect.bottom } : { x: event.clientX, y: event.clientY }; }} onSelect={(track, event, index) => { const checkedNow = (event.currentTarget as HTMLInputElement).checked; if (view === "collections") toggleLocalOccurrence((virtualized ? startRow : 0) + index, checkedNow); else { checked = checkedNow ? [...new Set([...checked, track.id])] : checked.filter(id => id !== track.id); mergeConfirmed = false; } }} virtualizationThreshold={100000} />
            {#if virtualized && endRow < sorted.length}<div class="track-list-virtual-spacer" aria-hidden="true" style={`height:${(sorted.length - endRow) * rowHeight}px`}></div>{/if}
            {/if}
            {#if !sorted.length && !phoneHomeShown && ["library","favorites","collections"].includes(view) && (localPageLoading || (view === "library" && !guestLibraryAccess && !localPageAnswered)) && !localPageError}<EmptyState icon="none" role="status"><span class="empty-title">Loading…</span></EmptyState>
            {:else if !sorted.length && !phoneHomeShown && ["library","favorites","collections"].includes(view) && localPageError}<PageError message="Could not load this list." detail={localPageError} onRetry={() => void loadLocalPage()} />
            {:else if !sorted.length && !phoneHomeShown}<EmptyState icon={view === "favorites" ? "heart" : view === "charts" ? "search" : view === "collections" ? "list" : "music"}>
                <span class="empty-title">
                  {view === "collections" && collectionId && (appliedFilter.trim() || localFilter !== "all" || durationMinimum || durationMaximum || notedOnly)
                    ? "No tracks match the current filters"
                    : tracks.length
                      ? "No matching recordings"
                    : view === "charts"
                      ? "Find your next record"
                      : view === "collections"
                        ? collectionId
                          ? "This playlist is empty"
                          : "Choose a playlist"
                        : view === "library"
                          ? "No saved recordings yet"
                          : view === "favorites"
                            ? "No favorites yet"
                            : "Nothing here yet"}
                </span>
                <span class="empty-hint">
                  {view === "charts"
                    ? browserImports.length
                      ? "Choose a provider and genre, or open a saved import from the menu above."
                      : "Choose a provider and genre to browse a real chart."

                      : view === "collections"
                        ? collectionId
                          ? "Add recordings from Charts or Search to this playlist."
                          : "Choose a saved playlist above, or create one to collect recordings."
                        : view === "library"
                          ? "Import a playlist, album, or chart to start your library. Completed downloads appear with their local audio files."
                          : view === "favorites"
                            ? "Use the heart on a recording to save it to your Favorites playlist."
                      : "Save recordings or import local files to build your library."}
                </span>
                {#if view === "library" && appliedFilter.trim() && !jellyfinStatus?.endpoint}
                  <p class="jellyfin-empty-hint" data-testid="jellyfin-not-connected">Jellyfin isn't connected on this device · <button type="button" class="link-button" onclick={() => phone ? void phoneSettings("connections") : void navigate("settings").then(() => openSettingsCategory("connections"))}>Connect</button></p>
                {/if}
              </EmptyState>{/if}
            {#if ["library","favorites","collections"].includes(view)&&tracks.length<localPageTotal}<div class="load-more-row" use:autoPage={{key:`${view}:${collectionId}:${tracks.length}:${localPageTotal}`,enabled:!localPageLoading&&!localSortPending,onMore:()=>loadLocalPage(true)}}><button disabled={localPageLoading||localSortPending} onclick={()=>void loadLocalPage(true)}>{localSortPending?"Preparing sort…":localPageLoading?"Loading…":"Load more tracks"}</button></div>{/if}
          </div>
          {#if view === "library" && selected && showTrackDetails}{@const asset = filesForTrack(selected)[0]}{#if asset}<div class="toolbar">
                <span>{asset.finalCodec} · {asset.processing}</span>
                {#if supports("open_in_file_manager")}<button
                  onclick={() =>
                    void run(() =>
                      call("open_in_file_manager", { path: asset.path }),
                    )}>Show file</button
                >{/if}
                <button
                  onclick={() =>
                    void run(async () => {
                      const result = await call<LocalAsset>("export_mp3", {
                        assetId: asset.id,
                      });
                      setNotice(`MP3 exported: ${result.path}`);
                    })}>Export MP3</button
                >
              </div>{/if}
          {/if}
        </section>
        {#if showTrackDetails && selected && !showPlayingInfo && !showQueue && !showDownloads}
        <aside class="details" class:drawer-open={Boolean(selected) && showTrackDetails}>
          {#if selected}<button class="drawer-close" aria-label="Close recording details" onclick={() => (showTrackDetails = false)}>Close</button>{#if selected.artworkUrl && !failedArtwork[selected.artworkUrl]}<img
                class="artwork"
                src={selected.artworkUrl}
                onerror={() => { if (selected) recoverArtwork(selected); }}
                alt="Release artwork"
                loading="lazy"
              />{:else}<div class="artwork artwork-empty"><ArtworkImage urls={[]} generated={selected} /></div>{/if}
            <div class="eyebrow">{selected.provider} · RECORDING</div>
            <h2>{selected.title}</h2>
            <p class="artist"><button class="artist-link" aria-label={`Find recordings by ${selected.artist}`} onclick={() => void discoverArtist(selected!)}>{selected.artist}</button></p>
            {#if selected.version}<span class="tag">{selected.version}</span
              >{/if}
            <div class="detail-actions">
              <button
                class="primary"
                onclick={() => void startPreview(selected!)}>Preview</button
              >
              <SourceLink track={selected} />
              <button onclick={() => void favorite(selected!)}
                >{isFavorite(selected) ? "★ Saved" : "☆ Save"}</button
              >
            </div>
            <dl>
              {#if metadataCount(selected,null,["views","viewCount","view_count"])!==null}<dt>Views</dt><dd>{metadataCount(selected,null,["views","viewCount","view_count"])?.toLocaleString()}</dd>{/if}
              {#if metadataCount(selected,null,["plays","playCount","play_count"])!==null}<dt>Plays</dt><dd>{metadataCount(selected,null,["plays","playCount","play_count"])?.toLocaleString()}</dd>{/if}
              {#each [["Label", selected.label], ["Release", selected.album], ["Genre", selected.genre], ["BPM", selected.bpm], ["Key", selected.key], ["Duration", time(playableDuration(selected))], ["Released", selected.releaseDate], ["ISRC", selected.isrc], ["Catalog", selected.catalogNumber]] as [key, value]}<dt
                >
                  {key}
                </dt>
                <dd>{value ?? "—"}{#if key === "BPM" && analysisAnnotation(selected, "bpm")} <small title={analysisAnnotation(selected, "bpm")}>Estimated</small>{/if}{#if key === "Key" && analysisAnnotation(selected, "key")} <small title={analysisAnnotation(selected, "key")}>Estimated</small>{/if}</dd>{/each}
            </dl>
            <div class="detail-actions">
              <button onclick={() => void disposition(selected!, "shortlist")}
                >Shortlist</button
              >
              <button onclick={() => void disposition(selected!, "reject")}
                >Reject</button
              >
            </div>
            <div class="detail-actions"><button onclick={() => void addArtistTrack(selected!)}>Add to playlist…</button></div>
            <h3>Cached chart appearances</h3>
            {#if membershipTrackId === selected.id}
              {#if membershipLoading}<p class="membership-note">
                  Loading saved appearances…
                </p>
              {:else if membershipError}<p class="membership-note">
                  {membershipError}
                </p>
              {:else if !memberships.length}<p class="membership-note">
                  No saved chart appearances for this recording.
                </p>
              {:else}{#each memberships as membership}<article
                    class="chart-membership"
                  >
                    <div class="eyebrow">
                      {membership.provider} · CACHED SNAPSHOT
                    </div>
                    <strong>{membership.title}</strong>
                    <p>
                      {membership.rank != null
                        ? `Rank ${membership.rank} · `
                        : ""}{new Date(membership.fetchedAt).toLocaleString()}
                    </p>
                    <button
                      onclick={() =>
                        void run(() =>
                          call("open_external_url", {
                            url: membership.sourceUrl,
                          }),
                        )}>Open source chart</button
                    >
                  </article>{/each}{/if}
            {/if}
            <h3>Full recording sources</h3>
            <label class="checkbox-row"
              ><input type="checkbox" aria-label="Also save an MP3 copy" checked={outputProfile === "mp3"} onchange={(e) => (outputProfile = e.currentTarget.checked ? "mp3" : "source")} />
              Also save an MP3 copy <small>Originals are always kept; the MP3 is an extra copy.</small>
            </label>
            <button class="full" onclick={() => void findSources()}
              >Find YouTube & SoundCloud matches</button
            >
            <details>
              <summary>Add an authorized source URL</summary>
              <select aria-label="Source provider" bind:value={sourceProvider}>
                <option value="direct">Direct audio download</option>
                <option value="bandcamp">Bandcamp</option>
                <option value="youtube">YouTube</option>
                <option value="soundcloud">SoundCloud</option>
              </select>
              <label
                >URL<input bind:value={sourceUrl} placeholder="https://…" />
              </label>
              <button
                disabled={!sourceUrl.trim()}
                onclick={() => void addSource()}>Inspect source</button
              >
            </details>
            {#each candidates as c}<article class="candidate">
                <div class="eyebrow">{c.provider} · {c.confidence}</div>
                <strong>{c.title}</strong>
                <p>
                  {c.uploader ?? "Unknown uploader"} · {time(c.durationSeconds)}
                </p>
                <span class="tag">Permission: {c.permission}</span>
                {#each c.reasons as reason}<small>{reason}</small>{/each}
                {#if c.formats.length}<label
                    >Audio format<select
                      value={candidateFormats[candidateKey(c)] ?? ""}
                      onchange={(e) =>
                        (candidateFormats = {
                          ...candidateFormats,
                          [candidateKey(c)]: e.currentTarget.value,
                        })}
                    >
                      <option value=""
                        >Best available source audio (automatic)</option
                      >
                      {#each c.formats as f}<option value={f.id}
                          >{f.codec} · {f.extension}{f.bitrate
                            ? ` · ${Math.round(f.bitrate)} kbps`
                            : ""}{f.sampleRate
                            ? ` · ${f.sampleRate} Hz`
                            : ""}{f.lossless ? " · lossless" : ""}</option
                        >{/each}
                    </select></label
                  >{/if}
                <div class="detail-actions">
                  {#if ["youtube", "soundcloud"].includes(c.provider)}<button onclick={() => void previewCandidate(c)}>Play audio</button>{/if}
                  <button onclick={() => void inspect(c)}>Inspect</button>
                  <button
                    disabled={c.permission === "restricted"}
                    onclick={() => void download(c)}
                    >Download selected profile</button
                  >
                </div>
              </article>{/each}
            <details>
              <summary>Edit metadata</summary>
              <label>Artist<input bind:value={selected.artist} /> </label>
              <label>Title<input bind:value={selected.title} /> </label>
              <label>Version<input bind:value={selected.version} /> </label>
              <label>Label<input bind:value={selected.label} /> </label>
              <label
                >BPM<input type="number" bind:value={selected.bpm} />
              </label>
              <label>Key<input bind:value={selected.key} /> </label>
              <button
                onclick={() =>
                  void run(async () => {
                    await call("update_track", { track: selected });
                    setNotice("Metadata saved.");
                  })}>Save correction</button
              >
            </details>{:else}<div class="details-empty">
              <span>◉</span>
              <h3>Listen closer</h3>
              <p>
                Select a recording to listen and compare sources.
              </p>
            </div>{/if}
        </aside>{/if}
      </div>
    {/if}
  {#if portablePlaylistTarget}<PortablePlaylist collection={portablePlaylistTarget} {call} initialMode={portablePlaylistInitialMode} includeYtdlpSearchDefault={includeYtdlpSearchDefault} onClose={()=>{portablePlaylistTarget=null;void refreshPlaylistOrganization();}} />{/if}
  {#if playlistMirrorSettingsTarget}<PlaylistMirrorSettings collections={playlistMirrorCollections()} initialCollectionId={playlistMirrorSettingsTarget.collectionId} {call} onClose={()=>playlistMirrorSettingsTarget=null} onSaved={()=>{void syncMirrors();}} />{/if}
{#if selectedAnalysisOpen}
    <dialog class="download-dialog analysis-review" use:activateDownloadDialog={closeSelectedAnalysis} aria-labelledby="selected-analysis-title" aria-modal="true" tabindex="-1" onclick={(event) => {
      if (event.target !== event.currentTarget) return;
      const bounds = event.currentTarget.getBoundingClientRect();
      if (event.clientX < bounds.left || event.clientX > bounds.right || event.clientY < bounds.top || event.clientY > bounds.bottom) closeSelectedAnalysis();
    }}>
      <header>
        <button type="button" class="analysis-close" aria-label={selectedAnalysisBusy ? "Close and cancel analysis" : "Close analysis review"} onclick={closeSelectedAnalysis}>×</button>
        <h2 id="selected-analysis-title">Review BPM and key analysis</h2>
        {#if selectedAnalysisKind === "stream"}
          <p>Analysis reads the full streamed tracks. Audio isn’t saved, and existing BPM and key values are kept unless you choose to replace them.</p>
        {:else}
          <p>Analysis reads registered local audio and does not change audio files. Choose which measurements to apply.</p>
        {/if}
      </header>
      {#if selectedAnalysisJob}
        <p role="status">{selectedAnalysisJob.state === "completed" ? "Analysis complete" : selectedAnalysisJob.state === "cancelled" ? "Analysis cancelled" : selectedAnalysisJob.state === "cancelling" ? "Cancelling analysis…" : "Analyzing selected audio…"} · {selectedAnalysisJob.completed} of {selectedAnalysisJob.total}</p>
        {#if selectedAnalysisBusy}<progress max={selectedAnalysisJob.total || 1} value={selectedAnalysisJob.completed} aria-label="Selected track analysis progress"></progress>{/if}
        <div class="analysis-review-controls">
          <fieldset class="analysis-apply-options">
            <legend>Apply fields</legend>
            <label><input type="checkbox" bind:checked={applyAnalysisBpm} /><span>BPM</span></label>
            <label><input type="checkbox" bind:checked={applyAnalysisKey} /><span>Key</span></label>
          </fieldset>
          <fieldset class="analysis-replace-options">
            <legend>Replace existing values</legend>
            <label><input type="checkbox" bind:checked={replaceAnalysisBpm} disabled={!applyAnalysisBpm} /><span>Replace existing BPM, including manual values</span></label>
            <label><input type="checkbox" bind:checked={replaceAnalysisKey} disabled={!applyAnalysisKey} /><span>Replace existing key, including manual values</span></label>
            <p>Without replacement, existing imported and manually entered values are kept.</p>
          </fieldset>
        </div>
        <div class="analysis-review-list">
          {#each selectedAnalysisJob.results as row (row.assetId)}
            {@const reviewTrack = selectedAnalysisTracks[row.assetId]}
            <section class="analysis-review-row">
              <strong>{reviewTrack?.title ?? row.recordingId}</strong>
              <small>{reviewTrack?.artist ?? "Local audio"} · {row.status === "completed" ? `Whole track · ${Math.round((row.analysis?.coverage ?? 0) * 100)}% coverage` : row.error ?? row.status}</small>
              {#if row.kind === "stream" && row.sourceProvider && row.sourceId}<small class="analysis-source-identity">Verified source: {row.sourceProvider} · {row.sourceId}</small>{/if}
              {#if row.analysis}
                <div><span>BPM: {reviewTrack?.bpm ?? "—"} → {row.analysis.bpm?.bpm ?? "No estimate"}{#if row.analysis.bpm?.relatedTempoAlternativeBpm}<small> · alternative {row.analysis.bpm.relatedTempoAlternativeBpm}</small>{/if}</span>
                  {#if !applyAnalysisBpm}<small>BPM will stay unchanged.</small>{:else if analysisFieldExists(reviewTrack, "bpm") && !replaceAnalysisBpm}<small>Existing BPM will be kept{analysisFieldIsManual(reviewTrack, "bpm") ? " · marked manual" : ""}.</small>{:else if applyAnalysisBpm && replaceAnalysisBpm && analysisFieldExists(reviewTrack, "bpm")}<small>Existing BPM will be replaced by your explicit choice.</small>{/if}
                </div>
                <div><span>Key: {reviewTrack?.key ?? "—"} → {row.analysis.key?.key ?? "No confident estimate"}</span>
                  {#if !applyAnalysisKey}<small>Key will stay unchanged.</small>{:else if analysisFieldExists(reviewTrack, "key") && !replaceAnalysisKey}<small>Existing key will be kept{analysisFieldIsManual(reviewTrack, "key") ? " · marked manual" : ""}.</small>{:else if applyAnalysisKey && replaceAnalysisKey && analysisFieldExists(reviewTrack, "key")}<small>Existing key will be replaced by your explicit choice.</small>{/if}
                </div>
                <small>Detected with {row.analysis.analyzerVersion} · {Math.round(row.analysis.durationSeconds)} seconds · estimates are not catalog credits</small>
              {:else if row.error}<p role="alert">{row.error}</p>{/if}
            </section>
          {/each}
        </div>
      {:else}
        <p>Starting analysis…</p>
      {/if}
      <footer>
        {#if selectedAnalysisBusy}<button type="button" onclick={() => void cancelSelectedAnalysis()}>Cancel analysis</button>{/if}
        <button type="button" onclick={closeSelectedAnalysis}>{selectedAnalysisBusy ? "Close and cancel" : "Close"}</button>
        {#if selectedAnalysisJob?.state === "completed"}
          <button type="button" class="primary" disabled={selectedAnalysisBusy || (!applyAnalysisBpm && !applyAnalysisKey) || !selectedAnalysisJob.results.some(row => row.status === "completed" && row.analysis && !selectedAnalysisApplied.includes(row.assetId))} onclick={() => void applySelectedAnalysis()}>
            {selectedAnalysisBusy ? "Applying…" : "Apply reviewed values"}
          </button>
        {/if}
      </footer>
    </dialog>
{/if}

  {#if showPortableHistory}<PortableHistory {call} includeYtdlpSearchDefault={includeYtdlpSearchDefault} onClose={()=>showPortableHistory=false} />{/if}
    {/key}
  </main>
  {#if tapSession}<TapDelayOverlay title={tapSession.mode === "beat" ? "Tap along with the beat you hear" : "Tap along with the clicks you hear"} hint={tapSession.mode === "beat" ? "Tap, click or press Space on every beat of the song, as you hear it from the speaker. About 12 taps." : "Music is paused. Tap, click or press Space with every click you hear from the speaker."} count={tapSession.count} wanted={tapSession.mode === "beat" ? TAPS_WANTED : 16} waiting={tapSession.waiting} error={tapSession.error} onTap={onTapPressed} onCancel={() => endTap()} />{/if}
  {#if kioskOpen && (capabilities().tauri || (capabilities().web && !capabilities().guest))}
    <PartyLayer onclose={closeKiosk} onJump={partyJump} {paused} standalone={!playingTrack} onOpenDisplay={playingTrack ? rect => openDisplayMenu(rect) : undefined} onOpenSettings={() => { closeKiosk(); openShareSettings(); }} />
  {/if}
  {#if playlistTrack}<div class="download-backdrop">
    <dialog class="download-dialog playlist-picker-dialog" use:activateDownloadDialog={closePlaylistPicker} aria-labelledby="playlist-picker-title" tabindex="-1">
      <header><div><div class="eyebrow">PLAYLIST</div><h2 id="playlist-picker-title">{shortcutSlot!==null?`Assign playlist shortcut ${shortcutSlot+1}`:playlistAlbumName?`Add ${playlistAlbumName} to playlist`:playlistTracks.length>1?`Add ${playlistTracks.length} recordings`:"Add recording"}</h2><p>{#if playlistAlbumName}{playlistTracks.length} loaded {playlistTracks.length === 1 ? "track" : "tracks"}{:else}{playlistTrack.artist} — {playlistTrack.title}{#if playlistTracks.length>1}{` and ${playlistTracks.length-1} more`}{/if}{/if}</p></div>
        <button aria-label="Close playlist picker" onclick={closePlaylistPicker}>✕</button></header>
      <form onsubmit={(event) => { event.preventDefault(); void addArtistTrackToPlaylist(); }}>
        {#if playlistWriteError}<p role="alert">{playlistWriteError}</p>{/if}
        <label>Playlist name
          <input aria-label="Search playlist destinations" placeholder="Search or create a playlist"
            bind:value={playlistDestinationQuery} oninput={() => playlistDestinationId = ""} use:focusPlaylistSearch
            onkeydown={(event) => {
              if (event.key !== "ArrowDown") return;
              const choices = event.currentTarget.form?.querySelector("select");
              if (choices) { event.preventDefault(); choices.focus(); }
            }} />
        </label>
        {#if playlistDestinationsStatus === "loading"}
          <p role="status">Loading playlists…</p>
        {:else if playlistDestinationsStatus === "unavailable"}
          <p role="status">Couldn’t load playlists. Reopen the picker to try again.</p>
        {:else if playlistDestinations.length}
          <select aria-label="Choose playlist for track"
            bind:value={() => newPlaylistDestinationName ? CREATE_PLAYLIST_DESTINATION : selectedPlaylistDestination?.id ?? "", (id) => playlistDestinationId = id}
            onkeydown={(event) => { if (event.key === "Enter") { event.preventDefault(); void addArtistTrackToPlaylist(); } }}>
            <option value="" disabled>Choose a matching playlist</option>
            {#each playlistDestinations as collection (collection.id)}
              <option value={collection.id}>{collection.name} ({collection.trackCount})</option>
            {/each}
            {#if canCreatePlaylistDestination}
              <option value={CREATE_PLAYLIST_DESTINATION}>Create “{playlistDestinationName}”</option>
            {/if}
          </select>
        {:else if newPlaylistDestinationName}
          <p role="status">No matching playlist.</p>
        {/if}
        <footer>
          <button type="button" onclick={closePlaylistPicker}>Cancel</button>
          <button type="submit" class="primary" disabled={playlistWriteBusy || playlistDestinationsStatus !== "ready" || (!selectedPlaylistDestination && !newPlaylistDestinationName)}>
            {newPlaylistDestinationName && playlistDestinationsStatus === "ready" ? "Create & add" : "Add to playlist"}
          </button>
        </footer>
      </form>
    </dialog>
  </div>{/if}
  {#if linkPrompt}<div class="download-backdrop">
    <dialog use:activateDownloadDialog={() => finishLinkChoice(null)} class="download-dialog" aria-label="Download destination">
      <h3>Download {linkPrompt.name}</h3>
      <DownloadWhereSource bind:destination={linkChoice} bind:source={linkSource} serverName={downloadLink.profile.name ?? "the server"} />
      {#if linkChoice === "server"}<p>{linkSource === "best" ? "The server picks the best source it has." : `The server looks on ${DOWNLOAD_SOURCES.find(item => item.id === linkSource)?.label}.`} Follow the import in Downloads.</p>
        {#if linkPrompt.track}
          <button type="button" class="choose-match" aria-expanded={linkChoosing} onclick={() => { linkChoosing = !linkChoosing; if (!linkChoosing) linkPick = null; }}>{linkChoosing ? "Let the server choose" : "Choose a match…"}</button>
          {#if linkChoosing}<LinkedMatchPicker track={linkPrompt.track} source={linkSource} serverName={downloadLink.profile.name ?? "the server"} onPick={candidate => linkPick = candidate} />{/if}
        {/if}
      {/if}
      <footer><button onclick={() => finishLinkChoice(null)}>Cancel</button>
        <button class="primary" onclick={() => finishLinkChoice(linkChoice)}>{linkChoice === "device" ? "Continue" : "Download"}</button>
      </footer>
    </dialog>
  </div>{/if}
  {#if downloadTrack}<div class="download-backdrop">
      <dialog class="download-dialog download-sheet" use:activateDownloadDialog aria-labelledby="download-title" tabindex="-1">
        <header>
          <div><div class="eyebrow">DOWNLOAD REVIEW</div><h2 id="download-title">Download recording</h2>
            <p>{downloadTrack.artist} — {downloadTrack.title}</p></div>
          <button aria-label="Close download chooser" onclick={() => { downloadRequest++; downloadTrack = null; downloadPlaylistContext = null; downloadCandidates = []; downloadCandidate = null; }}>✕</button>
        </header>
        <DownloadDestination bind:value={downloadDestination} />
        {#if error}<p class="banner error download-error" role="alert" data-testid="download-error">{cleanErrorText(error)}</p>{/if}
        {#if downloadLoading}<p role="status">{downloadCandidate ? "Checking quality and additional sources…" : "Finding a source…"}</p>{/if}
        <DownloadSourceChooser candidates={downloadCandidates} selected={downloadCandidate} selectedFormatId={downloadCandidate ? candidateFormats[candidateKey(downloadCandidate)] : undefined} soulseekStatus={downloadSoulseekStatus} loading={downloadLoading} preferredProvider={preferredSource(settings)} providerOrder={downloadProviderOrder(preferredSource(settings),true,settings.downloadFallbackSources??defaultDownloadFallbackSources)} existingFiles={downloadFiles} onSelect={(candidate)=>void inspectDownloadCandidate(candidate)} onPreferred={(assetId)=>downloadTrack&&void preferTrackFile(downloadTrack,assetId)} onReplace={(assetId)=>{const file=downloadFiles.find(item=>item.id===assetId);if(file)downloadDisposition={mode:"replace",targetAssetId:file.id,expectedHash:file.hash};}} />
        {#if downloadDisposition.mode==="replace"}<div class="download-replacement" role="status">Replace selected file after validation. A recoverable backup will be kept. <button onclick={()=>downloadDisposition={mode:"keep"}}>Keep existing files instead</button></div>{/if}
        {#if !downloadLoading && !downloadCandidates.length}<p>No source found. Try searching for this recording.</p>{/if}
        {#if downloadCandidate}
          {#if ["youtube", "soundcloud"].includes(downloadCandidate.provider)}
            <button type="button" aria-label={isCandidatePreviewCurrent(downloadCandidate, downloadTrack) && nativeSnapshot?.status !== "paused" ? "Pause selected source preview" : "Preview selected source"}
              onclick={() => downloadCandidate && void previewCandidate(downloadCandidate, downloadTrack)}>
              {isCandidatePreviewCurrent(downloadCandidate, downloadTrack) && nativeSnapshot?.status !== "paused" ? "Pause preview" : "Preview source"}
            </button>
          {/if}
          {#if downloadCandidate.chapters?.length}
            <details class="chapter-download-options" open={Boolean(focusedDownloadChapterId)}>
              <summary>{focusedDownloadChapterId ? "Selected chapter" : `Download chapters · ${downloadCandidate.chapters.length}`}</summary>
              {#if focusedDownloadChapterId}
                {@const focusedChapter = downloadCandidate.chapters.find((chapter) => chapter.id === focusedDownloadChapterId)}
                {#if focusedChapter}<div class="focused-chapter">
                  <div><strong>{focusedChapter.suggestedTrack ? `${focusedChapter.suggestedTrack.artist} — ${focusedChapter.suggestedTrack.title}` : focusedChapter.title}</strong><small>{time(focusedChapter.endTime - focusedChapter.startTime)} · {time(focusedChapter.startTime)}–{time(focusedChapter.endTime)}</small></div>
                  <button type="button" class="change-chapter" onclick={() => { focusedDownloadChapterId = null; splitChapters = false; selectedChapterIds = []; }}>Change chapter</button>
                </div>{/if}
              {:else}
                <div class="chapter-tools">
                  <button type="button" disabled={busy > 0} onclick={() => void run(async () => { if (!downloadCandidate) return; const enriched = await call<Candidate>("enrich_chapters", { candidate: downloadCandidate }); downloadCandidate = enriched; })}>Find chapter metadata</button>
                  <label class="bulk-chapters"><input type="checkbox" checked={splitChapters} onchange={(event) => { splitChapters = event.currentTarget.checked; selectedChapterIds = []; }} />Select multiple</label>
                </div>
                {#each downloadCandidate.chapters as chapter (chapter.id)}
                  <div class="chapter-download-row">
                    {#if splitChapters}<input class="chapter-select-checkbox" type="checkbox" aria-label={`Select ${chapter.title} for bulk download`} checked={selectedChapterIds.includes(chapter.id)} onchange={(event) => { selectedChapterIds = event.currentTarget.checked ? [...selectedChapterIds, chapter.id] : selectedChapterIds.filter((id) => id !== chapter.id); }} />{/if}
                    <button type="button" class="chapter-select" aria-label={`Select chapter ${chapter.title}`} onclick={() => focusDownloadChapter(chapter.id)}><strong>{chapter.suggestedTrack ? `${chapter.suggestedTrack.artist} — ${chapter.suggestedTrack.title}` : chapter.title}</strong><small>{time(chapter.endTime - chapter.startTime)} · {time(chapter.startTime)}–{time(chapter.endTime)}{#if chapter.suggestionConfidence} · {chapter.suggestionConfidence === "exact_unique_catalog_match" ? "Clear match" : "Needs review"}{/if}</small></button>
                    <button type="button" class="chapter-download-icon" aria-label={`Download chapter ${chapter.title}`} title="Download chapter" disabled={busy > 0 || downloadSubmitting} onclick={() => void downloadSingleChapter(chapter)}>↓</button>
                  </div>
                {/each}
                {#if splitChapters}<p class="chapter-bulk-note">Chapter labels are separate track tags. Review each selected source before it downloads.</p><button type="button" class="download-selected-chapters" disabled={!selectedChapterIds.length || downloadSubmitting || downloadCandidate.permission === "restricted"} onclick={() => void queueDownloadChoice()}>Download {selectedChapterIds.length || "selected"} chapter{selectedChapterIds.length === 1 ? "" : "s"}</button>{/if}
              {/if}
            </details>
          {/if}
          {#if downloadDestination === "device"}<details class="download-tags">
            <summary>Edit tags · {downloadMetadata.artist} — {downloadMetadata.title}</summary>
            <p>These fields come from the track details. Audio-source and chapter labels may be unverified.</p>
            <label>Artist<input aria-label="Download tag artist" bind:value={downloadMetadata.artist} /></label>
            <label>Title<input aria-label="Download tag title" bind:value={downloadMetadata.title} /></label>
            <label>Version or mix<input aria-label="Download tag version" bind:value={downloadMetadata.version} /></label>
            <label>Label<input aria-label="Download tag label" bind:value={downloadMetadata.label} /></label>
            <label>BPM<input aria-label="Download tag BPM" type="number" min="0" max="1000" step="0.01" inputmode="decimal" bind:value={downloadMetadata.bpm} /></label>
            {#if downloadBpmAnnotation()}<small class="estimated-bpm-note" title={downloadBpmAnnotation()}>The shown BPM is an audio analysis estimate, not verified catalog metadata.</small>{/if}
            <label>Key<input aria-label="Download tag key" bind:value={downloadMetadata.key} /></label>
            {#if downloadKeyAnnotation()}<small class="estimated-bpm-note" title={downloadKeyAnnotation()}>The shown musical key is an audio analysis estimate, not verified catalog metadata.</small>{/if}
            <button onclick={() => (metadataReviewOpen = true)}>Find metadata</button>
            {#if metadataReviewOpen}<MetadataReview track={downloadTrack} resolve={async (track, recording) => resolveRecordingMetadata(track, null, recording)} onApply={applyDownloadMetadata} onClose={() => (metadataReviewOpen = false)} />{/if}
            <details class="more-download-tags"><summary>More metadata tags</summary>
              <label>Album<input aria-label="Download tag album" bind:value={downloadMetadata.album} /></label>
              <label>Genre<input aria-label="Download tag genre" bind:value={downloadMetadata.genre} /></label>
              <label>Release date<input aria-label="Download tag release date" bind:value={downloadMetadata.releaseDate} /></label>
              <label>ISRC<input aria-label="Download tag ISRC" bind:value={downloadMetadata.isrc} /></label>
              <label>Catalog number<input aria-label="Download tag catalog number" bind:value={downloadMetadata.catalogNumber} /></label>
            </details>
          </details>{/if}
          <div class="download-catalog-source"><span>{trackSourceLabel(downloadTrack)}</span><SourceLink track={downloadTrack} /></div>
          {#if downloadCandidate.formats?.length}<details class="download-advanced"><summary>Advanced audio options</summary>
            <label>Audio quality
              <select value={candidateFormats[candidateKey(downloadCandidate)] ?? ""} onchange={(e) => candidateFormats = { ...candidateFormats, [candidateKey(downloadCandidate!)]: e.currentTarget.value } }>
                <option value="">{downloadCandidate.provider === "bandcamp" ? "Bandcamp stream · MP3 · 128 kbps" : "Best available source audio"}</option>
                {#each downloadCandidate.formats as format}<option value={format.id}>{format.codec} · {format.extension}{format.bitrate ? ` · ${Math.round(format.bitrate)} kbps` : ""}{format.sampleRate ? ` · ${format.sampleRate} Hz` : ""}{format.lossless ? " · lossless" : ""}</option>{/each}
              </select>
            </label>
          </details>{:else if downloadCandidate}<button onclick={() => void inspectDownloadCandidate(downloadCandidate!)}>Check available audio quality</button>{/if}
        {/if}
        {#if downloadDestination === "device" && capabilities().tauri}<label class="download-directory">Music folder
          <input aria-label="Download folder" bind:value={settings.musicDirectory} placeholder="Choose a folder in Settings" />
          <small>{settings.musicDirectory.trim() && settings.musicDirectory.trim() === persistedMusicDirectory.trim() ? "Saved destination" : settings.musicDirectory.trim() ? "Will be saved when you queue" : "Not configured"}</small>
        </label>
        {#if !settings.musicDirectory}<button onclick={() => { downloadTrack = null; void navigate("settings"); }}>Open Settings</button>{/if}{/if}
        <footer>
          <button onclick={() => { downloadRequest++; downloadTrack = null; downloadPlaylistContext = null; downloadCandidates = []; downloadCandidate = null; }}>Cancel</button>
          <button class="primary" disabled={!downloadCandidate || downloadSubmitting || downloadCandidate.permission === "restricted" || (splitChapters && !focusedDownloadChapterId && !selectedChapterIds.length)} onclick={() => void queueDownloadChoice()}>{downloadDestination === "server" ? (inAndroidApp() ? "Download" : "Download on the server") : "Download"}</button>
        </footer>
      </dialog>
    </div>{/if}
  {#if showFullNowPlaying}{@render notifications(true)}{/if}
  <CoverTintHost url={coverTintUrl} mode={npCoverTint} fullscreen={showFullNowPlaying} light={settings.theme === "light" || settings.theme === "system" && systemLight} />
  {#snippet playerPanel()}
  {#if showPlayingInfo || showQueue}<section class="player-panel-host" class:fullscreen-panel={showFullNowPlaying} aria-label="Player panel">{#if showQueue}
  <!-- svelte-ignore a11y_no_noninteractive_tabindex, a11y_no_noninteractive_element_interactions (Keyboard and pointer splitter.) -->
  <div class="queue-panel-resize" role="separator" tabindex="0" aria-label="Resize queue panel" aria-orientation="vertical" aria-valuemin="280" aria-valuemax="420" aria-valuenow={infoPanelWidth} onpointerdown={resizeQueuePanel} onkeydown={(event)=>{if(event.key==="ArrowLeft"||event.key==="ArrowRight"){event.preventDefault();saveLayoutWidth("info",infoPanelWidth+(event.key==="ArrowLeft"?10:-10));}}}></div>{/if}<nav class="player-panel-tabs"><button class:active={showPlayingInfo} onclick={()=>openPlayerPanel("info")}>Now playing</button><button class:active={showQueue} onclick={()=>openPlayerPanel("queue")}>Queue</button><button aria-label="Close player panel" onclick={()=>openPlayerPanel(null)}>×</button></nav>
  {#if showPlayingInfo && (infoTrack || playingTrack)}{@const shownTrack = infoTrack || playingTrack!}{@const shownActionTrack = shownTrack.id===playingTrack?.id ? playbackActionTrack??shownTrack : shownTrack}<PlayingInfo musicVideoVersion={shownTrack.id === playingTrack?.id ? musicVideoVersion : undefined} contextTargets={shownActionTrack.id !== shownTrack.id ? [{track:shownActionTrack,label:"Current item",targetKind:"song"},{track:shownTrack,label:"Playing source",targetKind:"set"}] : undefined} contextLookupConfigured={contextLookupConfigured} contextLookupRevision={contextLookupRevision} loadRecording={recordingInformation.load} onChooseSource={(t: Track) => void openRegularYouTubeSearch(youtubeSearchText(t.title, t.artist, t.version))} onRecordingRelease={(release,artist) => void browseRecordingRelease(release,artist)} loadArtist={loadNowPlayingArtist} onArtistRef={(artist) => {openPlayerPanel(null);void discoverArtistRef(artist);}} onArtistName={(name) => {openPlayerPanel(null);void openSharedArtistByName(name);}} onAlbum={trackAlbumTarget(shownTrack) ? () => { const track = shownTrack; openPlayerPanel(null); void openTrackAlbum(track, { allowExternal: false }); } : undefined} stationName={shownTrack.id===playingTrack?.id ? playingRadioStation?.name ?? "" : ""} stationUrl={shownTrack.id===playingTrack?.id ? playingRadioStation?.homepageUrl ?? playingRadioStation?.sourceUrl : undefined} liveBpm={shownTrack.id===playingTrack?.id && !paused ? liveBpmEstimate : null} liveKey={shownTrack.id===playingTrack?.id && !paused ? liveKeyEstimate : null} lastLiveBpm={shownTrack.id===playingTrack?.id ? lastLiveBpm : null} lastLiveKey={shownTrack.id===playingTrack?.id ? lastLiveKey : null} liveBpmStatus={shownTrack.id===playingTrack?.id ? settings.liveBpmEnabled !== true ? "disabled" : paused ? "paused" : liveBpmPollStatus : undefined} liveBpmStatusReason={shownTrack.id===playingTrack?.id ? liveBpmPollReason : null} artworkDisplayUrl={artworkDisplayUrls[shownTrack.artworkUrl ?? ""]} onArtworkError={(track,failedUrl)=>void recoverDisplayArtwork(track,failedUrl)} onFavorite={()=>void favorite(shownTrack.id===playingTrack?.id?(playbackActionTrack??shownTrack):shownTrack)} favorite={isFavorite(shownActionTrack)} docked={true} activeChapter={shownTrack.id===playingTrack?.id ? activeChapter?.title : undefined} panelWidth={infoPanelWidth} onPanelWidthChange={(width)=>saveLayoutWidth("info",width)} onPlay={()=>{if(shownTrack.id===playingTrack?.id)void toggleCurrentPlayback();else void startPreview(shownTrack);}} onOpenMpv={mpvAvailable?()=>void openTrackInMpv(shownTrack):undefined} onIdentifyRadio={shownTrack.id===playingTrack?.id&&(playingRadioStation||true||preview?.sourceGeneration!==undefined)?()=>void (radioRecognizing?cancelRadioIdentification():identifyPlayingTrack()):undefined} onCancelIdentifyRadio={!playingRadioStation ? () => cancelRadioIdentification() : undefined} identifyProgress={radioIdentifyProgress} identifyingRadio={radioRecognizing} loudnessStatus={shownTrack.id === playingTrack?.id ? (nativeSnapshot as (NativePlaybackSnapshot & {
    loudnessNormalization?: LoudnessPlaybackStatus;
}) | null)?.loudnessNormalization ?? null : null} loudnessMode={loudnessSettings.mode} loudnessAnalysisJob={loudnessAnalysisJob} pendingLoudnessAnalysisCount={pendingLoudnessAssetIds.length} loudnessAnalysisMessage={loudnessAnalysisMessage} onAnalyzeLoudness={trackAsset(shownActionTrack) || shownActionTrack.localPath ? () => void analyzeLoudnessTracks([shownActionTrack]) : undefined} onCancelLoudnessAnalysis={cancelLoudnessAnalysis} onRetryLoudnessAnalysis={retryQueuedLoudnessAnalysis} analysisEstimate={shownTrack.id===playingTrack?.id ? currentPlaybackAnalysisEstimate : null} analysisStatus={shownTrack.id===playingTrack?.id ? currentLocalAnalysisStatus || streamMediaAnalysisStatus : ""} trackDetectionView={shownTrack.id===playingTrack?.id && currentPlayingTrackDetectionOwner()!==null ? playingTrackDetectionView : savedDetectionViewsByTrack[shownTrack.id] ?? null} trackDetectionStatus={shownTrack.id===playingTrack?.id ? playingTrackDetectionStatus : ""} trackDetectionDisabledReason={shownTrack.id===playingTrack?.id ? playingTrackDetectionDisabledReason : ""} trackDetectionAvailable={desktop() && shownTrack.id===playingTrack?.id && currentPlayingTrackDetectionOwner()!==null} onTrackDetectionToggle={togglePlayingTrackDetection} trackDetectionKeepEnabledForQueue={keepTrackDetectionForQueue} onTrackDetectionKeepEnabledForQueueToggle={(enabled)=>keepTrackDetectionForQueue=enabled} trackDetectionMarkersEnabled={detectionMarkersEnabled} onTrackDetectionMarkersToggle={(enabled)=>detectionMarkersEnabled=enabled} onTrackDetectionSeek={(seconds)=>{if(shownTrack.id===playingTrack?.id)seekChapter(seconds);else void (async()=>{await startPreview(shownTrack);if(playingTrack?.id===shownTrack.id)seekChapter(seconds);})();}} onTrackDetectionOpen={(track)=>void startPreview(track)} onTrackDetectionAddToPlaylist={(track)=>void addArtistTrack(track,false)} onTrackDetectionsAddToPlaylist={(tracks)=>void addTracksToPlaylist(tracks)} track={shownTrack} trackLibrarySummary={trackLibrarySummaryTrackId === shownTrack.id && trackLibrarySummary ? { ...trackLibrarySummary, playlists: projectPlaylistMembershipsForDisplay(trackLibrarySummary.playlists, remotePlaylistBindings) } : null} trackLibrarySummaryLoading={trackLibrarySummaryLoading && trackLibrarySummaryTrackId === shownTrack.id} trackLibrarySummaryRequested={trackLibrarySummaryTrackId === shownTrack.id} onSaveLibraryArtistCredits={saveLibraryArtistCredits} asset={trackAsset(shownTrack)} verifyFilePresence availableFiles={trackInfoFiles?.trackId === shownTrack.id && (trackInfoFiles.files.length > 0 || !shownTrack.playbackRange) ? trackInfoFiles.files : filesForTrack(shownTrack)} preferredAssetId={shownTrack.assetId??null} onPreferredFile={(assetId)=>void preferTrackFile(shownTrack,assetId)} onLocateFile={assetId => void locateTrackInfoFile(shownTrack, assetId)} onRedownloadFile={() => void openDownloadChooser(shownTrack)} onRemoveFileRecord={assetId => void removeTrackInfoFileRecord(shownTrack, assetId)} streamQuality={shownTrack.id === playingTrack?.id && ((preview?.kind === "native" ? nativeSnapshot?.quality?.sourceKind !== "localAsset" : preview?.kind === "audio" || !playingTrack?.localPath)) ? { codec: nativeSnapshot?.quality?.codec ?? preview?.audioCodec, bitrateKbps: nativeSnapshot?.quality?.bitrateKbps ?? preview?.audioBitrateKbps, sampleRate: nativeSnapshot?.quality?.sampleRate, channels: nativeSnapshot?.quality?.channels, bitrateOrigin: nativeSnapshot?.quality?.bitrateOrigin, live: Boolean(playingRadioStation) } : undefined} onUpgrade={()=>void openDownloadChooser(shownActionTrack)} onRadio={() => { showPlayingInfo = false; void startSongRadio(shownActionTrack); }} radioBusy={radioBusy === shownTrack.id} candidate={shownTrack.id === playingTrack?.id ? playingCandidate : null} libraryCopy={shownTrack.id === playingTrack?.id ? nativeSnapshot?.quality?.libraryCopy ?? null : null} onPlayOriginal={() => void startPreview({ ...shownTrack, provenance: { ...(shownTrack.provenance ?? {}), libraryCopyDeclined: true } })} onClose={() => { showPlayingInfo = false; infoTrack = null; }} onArtist={() => { const track = shownTrack; openPlayerPanel(null); void discoverArtist(track, { resolveFromRecording: true }); }} onDownload={() => { showPlayingInfo = false; void openDownloadChooser(shownActionTrack); }} onPlaylist={() => { showPlayingInfo = false; void addArtistTrack(shownActionTrack); }} onHistoryOccurrence={(sessionId)=>void openHistoryOccurrence(sessionId)} onPlaylistMembership={(playlistId,trackId)=>void openPlaylistMembership(playlistId,trackId)} onMoreInfo={() => searchMoreInfo(shownTrack,shownTrack.id===playingTrack?.id?playingCandidate:null,shownTrack.id===playingTrack?.id?activeChapter?.title:undefined)} />{/if}
  {#if showQueue}<PlaybackQueuePanel compactTools={showFullNowPlaying && !phone} hostActions={!capabilities().guest} onSelectionAction={(action, picked) => action === "playlist" ? addTracksToPlaylist(picked) : action === "download" ? void queueSelected(picked) : likeTracks(picked)} {phone} inline={phoneNowPlaying} partyItems={partyQueueItems} onPartyBlock={(id, name) => void blockPartyGuest(id, name)} {favoriteTrackIds} onVisibleTrack={loadSavedTrackDetections} {detectionsByTrack} onSeekDetection={(parent,observation,index)=>{void (async()=>{if(parent.id!==playingTrack?.id)await startPreview(parent,true,false,queueTracks,index);if(playingTrack?.id===parent.id)seekChapter(observation.detectedAtSeconds);})();}} onInfoDetection={(track)=>void startPreview(track)} onAddDetectionToPlaylist={(track)=>void addArtistTrack(track,false)} onAddDetectionsToPlaylist={(tracks)=>void addTracksToPlaylist(tracks)} queueRevision={nativeSnapshot?.queueRevision} onInteractionMove={queueUiMove??undefined} interactionSignal={queueUiController?.signal} paused={paused} buffering={playbackLoading} activePlaybackTrack={playbackActionTrack} {chapterRangesByTrack} radioNowPlaying={currentRadioSong} radioStationName={playingRadioStation?.name??""} radioQueueHistory={previousRadioQueue} {radioRecognizing} radioIdentifyProgress={radioIdentifyProgress} onIdentifyRadio={playingRadioStation?()=>void (radioRecognizing?cancelRadioIdentification():identifyPlayingRadio()):undefined} onCancelIdentifyRadio={undefined} onIdentifyCurrent={playingTrack && !playingRadioStation ? () => void (radioRecognizing ? cancelRadioIdentification() : identifyPlayingTrack()) : undefined} onCancelIdentifyCurrent={()=>cancelRadioIdentification()} identifyingCurrentAudio={radioRecognizing} onPlayRadioTrack={(track)=>void startPreview(track)} onDownloadRadioTrack={(track)=>void openDownloadChooser(track)} onFavoriteRadioTrack={(track)=>void favorite(track)} onArtistRadioTrack={(track)=>void discoverArtist(track)} onInfoRadioTrack={(track)=>openPlayerPanel("info",track)} onContextRadioTrack={(track)=>{actionTrack=track;actionAnchor=null;}} onInfoTrack={(track)=>openPlayerPanel("info",track)} onAddToPlaylist={(track)=>void addArtistTrack(track,false)} {chaptersByTrack} onPlayChapter={(parent,chapter)=>{const candidate=candidateForQueue(parent);if(candidate)playChapter(parent,candidate,chapter);}} onQueueChapter={(parent,chapter)=>{const candidate=candidateForQueue(parent);if(candidate)queueChapter(parent,candidate,chapter,"append");}} onAddChapterToPlaylist={(parent,chapter)=>void addChapterToPlaylist(parent,chapter)} onDownloadChapter={(parent,chapter)=>{const candidate=candidateForQueue(parent);if(candidate)void downloadChapter(parent,candidate,chapter);}} onInfoChapter={(parent,chapter)=>{const candidate=candidateForQueue(parent);if(candidate){const virtual=virtualChapterTrack(parent,candidate,chapter);if(virtual)searchMoreInfo(virtual,candidate,chapter.title);}}} onQueueAllChapters={(parent,chapters)=>queueAllChapters(parent,chapters)} onInspectChapters={(parent)=>void inspectQueueChapters(parent)} tracks={queueTracks} queueOffset={queueOffset} queueTotal={queueTotal} queueLimit={queueLimit} onPageChange={loadQueuePage} onClearQueue={clearQueueExceptCurrent} onClearBelow={clearQueueBelow} entryIds={nativeSnapshot?.queueEntryIds} userQueuedEntryIds={nativeSnapshot?.queueUserQueuedEntryIds} contextName={nativeSnapshot?.queueContextName ?? null} undoNotice={queueUndoInPanel ? {message:notice,canUndo:Boolean(queueUndoToken)} : null} onUndoReplacement={() => void undoQueueReplacement()} onDismissUndoNotice={() => { noticeHeld = false; setNotice(""); }} onHoldUndoNotice={(held) => noticeHeld = held} currentIndex={queueIndex-queueOffset} chapters={currentSourceChapters} {position} chapterPosition={playingTrack?.playbackRange ? chapterAbsolutePosition(playingTrack, position) : position} {repeatMode} {shuffleEnabled} onClose={() => openPlayerPanel(null)} onPlay={playQueueIndex} onMove={moveQueueItem} onSortUpcoming={sortUpcoming} onRemove={removeQueueItem} onRemoveMany={removeQueueItems} onSeek={seekChapter} onToggleShuffle={toggleShuffle} onCycleRepeat={cycleRepeat} />{/if}
  </section>{/if}
  {/snippet}
  {#if !phoneNowPlaying}{@render playerPanel()}{/if}
  {#if showAddRadio}<AddRadioStationDialog onClose={() => showAddRadio = false} onStationsChanged={stations => { radioStations = stations; }} />{/if}
  {#if albumNavigationChoices.length}
    <ActionMenu label="Choose album" title="Choose album" closeLabel="Cancel album selection" anchorRect={albumChoiceAnchor} anchorAlign="start" {playerHeight} class="album-choice-menu" onClose={cancelAlbumLookup}>
      {#each albumNavigationChoices as choice (`${choice.release.release.provider}:${choice.release.release.id}`)}
        {@const details = [
          choice.release.credits.map(credit => credit.name).filter(Boolean).join(", "),
          choice.release.year ?? choice.release.releaseDate?.slice(0, 4),
          choice.release.format,
          choice.release.release.provider === "musicbrainz" ? "MusicBrainz" : choice.release.release.provider === "discogs" ? "Discogs" : choice.release.release.provider,
        ].filter(Boolean).join(" · ")}
        <button type="button" class="album-choice-row" onclick={() => chooseAlbum(choice)}>
          <span><strong>{choice.release.title}</strong>{#if details}<small>{details}</small>{/if}</span>
        </button>
      {/each}
    </ActionMenu>
  {/if}
  {#if spotifyTrackArtistChoices.length}
    <!-- "Go to artist" with several credited artists: the same anchored menu / bottom sheet as every other action, provider-neutral rows. -->
    <ActionSheet class="artist-choice-menu" label="Go to artist" title="Go to artist" closeLabel="Close artist choices" anchor={actionAnchor} {playerHeight} onClose={() => spotifyTrackArtistChoices = []}
      groups={[{ id: "goto", title: "Go to artist", entries: spotifyTrackArtistChoices.map((artist, index) => ({
        id: `artist:${artist.id}`, label: artist.name, icon: "user" as const, destructive: false, primary: false, disabled: false,
        image: safeArtworkUrl(artist.artworkUrl) || undefined,
        detail: [index === 0 ? "Main artist" : "Featured", artist.followers != null ? `${artist.followers.toLocaleString()} followers` : "", artist.topRelease ?? ""].filter(Boolean).join(" · "),
        ariaLabel: `Open artist ${artist.name}`,
        run: () => void openSpotifyTrackArtist(artist) })) }]} />
  {/if}
  {#if showReleaseSetup}
    <dialog use:modalDialog={() => showReleaseSetup = false} class="release-onboarding" aria-label="Welcome to Burrata">
      <ReleaseSetup onboarding {browserStatus} onSettingsChanged={()=>void call<Settings>("get_settings").then(value=>settings={...value,matchingLevel:value.matchingLevel??"balanced",playbackStartupTimeoutSeconds:value.playbackStartupTimeoutSeconds??20})} onComplete={()=>showReleaseSetup=false}/>
    </dialog>
  {/if}
  {#if mergeDialogOpen}<dialog class="download-dialog merge-dialog" use:modalDialog={() => mergeDialogOpen = false} aria-label="Merge recordings" tabindex="-1"><form onsubmit={(event) => { event.preventDefault(); mergeDialogOpen = false; void mergeSelected(); }}><h2>Merge {checked.length} recordings</h2><p>Only merge copies of the same recording and version. The first selected recording is kept and the others are folded into it.</p><label class="merge-check"><input type="checkbox" bind:checked={mergeConfirmed} /> Same recording &amp; version</label><footer><button type="button" onclick={() => mergeDialogOpen = false}>Cancel</button><button class="primary" disabled={!mergeConfirmed || checked.length < 2}>Merge {checked.length}</button></footer></form></dialog>{/if}
  {#if renameTarget}<Dialog class="playlist-picker-dialog" size="sm" label={`Rename ${renameTarget.kind}`} title={`Rename ${renameTarget.kind==="radio"?"station":"playlist"}`} onClose={()=>renameTarget=null}><form id="sidebar-rename-form" onsubmit={(event)=>{event.preventDefault();void saveSidebarRename();}}><label>Name<input aria-label="New name" maxlength="160" bind:value={sidebarRenameValue}/></label></form>{#snippet footer()}<button type="button" onclick={()=>renameTarget=null}>Cancel</button><button class="primary" form="sidebar-rename-form" disabled={!sidebarRenameValue.trim()}>Save</button>{/snippet}</Dialog>{/if}
  <ConfirmHost />
  {#if radioActions}{@const menu=radioActions}<PlaylistMenu onDelete={()=>void removeSidebarStation(menu.station)} kind="radio station" name={menu.station.name} anchor={menu.anchor} {playerHeight} onRename={()=>startSidebarRename("radio",menu.station.id,menu.station.name)} onOpen={()=>openRadioStation(menu.station)} onQueue={()=>queueArtistTracks([radioStationTrack(menu.station)],"append")} onOpenSource={()=>void openSourceToRefresh(menu.station.homepageUrl??menu.station.sourceUrl)} onClose={()=>radioActions=null}/>{/if}
  {#if playlistActions}{@const menu = playlistActions}<PlaylistMenu onQueue={menu.collection.trackCount > 0 && collections.some(item=>item.id===menu.collection.id)?()=>void queueSavedPlaylist(menu.collection.id):undefined} onRefresh={remotePlaylistBindings.some(binding=>binding.collectionId===menu.collection.id||binding.sourceCollectionId===menu.collection.id)?()=>void refreshLinkedPlaylist(menu.collection.id):undefined} onExport={collections.some(item=>item.id===menu.collection.id)||menu.collection.id==="favorites"?()=>{portablePlaylistInitialMode="export";if(menu.collection.id==="favorites")portablePlaylistTarget={id:"favorites",name:menu.collection.name,trackCount:favoriteTrackIds.length};else portablePlaylistTarget=menu.collection;}:menu.collection.id==="history"?()=>showPortableHistory=true:undefined} onMoveToFolder={collections.some(item=>item.id===menu.collection.id)||menu.collection.id==="favorites"?()=>{portablePlaylistInitialMode="folder";if(menu.collection.id==="favorites")portablePlaylistTarget={id:"favorites",name:menu.collection.name,trackCount:favoriteTrackIds.length};else portablePlaylistTarget=menu.collection;}:undefined} onCopy={menu.collection.id==="favorites"||menu.collection.id===playlistPreferences.favoritesPlaylistId?()=>void copyFavoritesPlaylist():activeBrowserImport?.collectionId===menu.collection.id?()=>void run(copyCurrentImport):undefined} onRename={()=>startSidebarRename("playlist",menu.collection.id,menu.collection.name)} onDownload={!capabilities().web && collections.some(item=>item.id===menu.collection.id)?()=>void downloadPlaylist(menu.collection.id, view === "charts" && activeBrowserImport?.collectionId === menu.collection.id):undefined} onDownloadServer={destinationAvailability().server && collections.some(item=>item.id===menu.collection.id)?()=>void downloadPlaylistToServer(menu.collection.id, menu.collection.name):undefined} onOpenSource={(sourceUrlForCollection(menu.collection.id) || (menu.collection.id===chart?.id?currentChartSourceUrl:null)) ? () => void openSourceToRefresh((sourceUrlForCollection(menu.collection.id) || currentChartSourceUrl)!) : undefined} name={menu.collection.name} anchor={menu.anchor} {playerHeight} onClose={() => (playlistActions = null)} onOpen={view === "charts" && menu.collection.id === chart?.id && !activeBrowserImport ? undefined : () => void openPlaylist(menu.collection.id)} onMirrorSettings={collections.some(item=>item.id===menu.collection.id)||menu.collection.id==="favorites"||menu.collection.id==="history"?() => playlistMirrorSettingsTarget = { collectionId: menu.collection.id, name: menu.collection.name }:undefined} onDelete={menu.collection.id!==DOWNLOADS_PLAYLIST_ID && collections.some(item=>item.id===menu.collection.id)?()=>void deletePlaylist(menu.collection):undefined} />{/if}
  {#if playlistMenuOpen && view === "collections" && collectionId}
    <ActionSheet class="playlist-menu" label={`Actions for ${pageHeading}`} title={pageHeading} closeLabel="Close playlist actions" anchorRect={playlistMenuAnchor} groups={[]} onClose={() => playlistMenuOpen = false}>
      {#snippet extra()}
        <button type="button" class="sheet-row" data-testid="playlist-note-action" onclick={() => { playlistMenuOpen = false; if (collectionId) openNoteEditor({ target: { kind: "playlist", label: pageHeading, args: { playlistId: collectionId } } }); }}><MenuIcon name="note" /><span>{playlistHasNote ? "Edit playlist note" : "Add playlist note"}</span></button>
      {/snippet}
    </ActionSheet>
  {/if}
  {#if actionTrack}{@const menuTrack = actionTrack}{@const searchActions = view === "search" && searchTrackMenu?.trackId === menuTrack.id ? searchTrackMenu.actions : undefined}{@const albumTarget = trackAlbumTarget(menuTrack)}<TrackMenu track={menuTrack} onPlay={view === "collections" ? () => { const exact = actionRow?.track === menuTrack ? actionRow.index : -1; const at = exact >= 0 ? exact : sorted.findIndex(item => item.id === menuTrack.id); void startPreview(menuTrack, false, false, sorted, at < 0 ? undefined : at); } : undefined} onSearchYouTube={() => void openRegularYouTubeSearch(youtubeSearchText(menuTrack.title, menuTrack.artist, menuTrack.version))} onRadio={() => void startSongRadio(menuTrack)} radioBusy={radioBusy === menuTrack.id} anchor={actionAnchor} {playerHeight} onRemoveFromHistory={view === "history" && capabilities().tauri && actionRow?.track === menuTrack ? () => void removeHistoryEntry(actionRow!.index) : undefined} onRemoveFromPlaylist={view === "collections" && actionRow?.track === menuTrack ? () => void removePlaylistEntryAt(menuTrack, actionRow!.index) : undefined} onRemove={view === "collections" ? () => void removePlaylistRecordingOccurrences(menuTrack) : undefined} onClose={() => { actionTrack = null; actionRow = null; searchTrackMenu = null; }} onNext={() => queueArtistTracks([searchActions?.trackForQueue() ?? menuTrack], "next")} onQueue={() => queueArtistTracks([searchActions?.trackForQueue() ?? menuTrack], "append")} onCheckChapters={searchActions?.checkChapters} onShowRecordingCredits={searchActions?.showRecordingCredits} catalogAlternatives={searchActions?.catalogAlternatives} onPlaylist={() => void addArtistTrack(menuTrack)} albumActionLabel={albumTarget?.kind === "search" ? "Find album" : "Go to album"} onGoToAlbum={albumTarget ? () => void openTrackAlbum(menuTrack) : undefined} onGoToAlbumUnavailable={!albumTarget} onFavorite={() => void favorite(menuTrack)} onDownload={() => void openDownloadChooser(menuTrack, undefined, undefined, currentSavedPlaylistContext())} onLocate={menuTrack.localAvailability === "missing" ? () => openPlayerPanel("info", menuTrack) : undefined} onUpgrade={()=>void openDownloadChooser(menuTrack)} onMoreInfo={() => searchMoreInfo(menuTrack,importedAudioCandidate(menuTrack))} onArtist={() => void discoverArtist(menuTrack)} onOpenMpv={mpvAvailable?()=>void openTrackInMpv(menuTrack):undefined} onDetails={() => openPlayerPanel("info", menuTrack)} onAddNote={() => { const entry = view === "collections" && collectionId ? playlistPosition(menuTrack) : null; openNoteEditor({ track: menuTrack, playlistId: entry === null ? null : collectionId, position: entry === null ? null : entry - 1 }); }} onSelect={searchActions ? searchActions.startSelection : () => { if (view === "collections") { localPlaylistSelectionMode = true; const exact = actionRow?.track === menuTrack ? actionRow.index : -1; const at = exact >= 0 ? exact : localOccurrenceRows.findIndex(row => row.track.id === menuTrack.id); if (at >= 0) { toggleLocalOccurrence(at, true); localOccurrenceAnchor = at; } return; } batchSelectionMode = true; if (!checked.includes(menuTrack.id)) checked = [...checked, menuTrack.id]; }} />{/if}
  <NoteEditorHost />
  {#if bookmarksDialogTrack}<TrackBookmarksDialog track={bookmarksDialogTrack} {call} onPlay={bookmark => playTrackBookmark(bookmark)} onSave={savePlayingBookmark} onDelete={deletePlayingBookmark} onClose={() => bookmarksDialogTrack = null} />{/if}
  {#if bookmarkNoteEditor}<BookmarkEditDialog bookmark={bookmarkNoteEditor} focus="note" noteOnly onSave={savePlayingBookmark} onClose={() => bookmarkNoteEditor = null} />{/if}
  {#if showDisplayMenu && (showFullNowPlaying || kioskOpen)}<NpDisplayMenu config={npConfig} presets={allPresets(npUserPresets)} activeId={npActiveId} canSideBySide={sideBySideCapable} showFullArtwork={showFullArtwork} onShowFullArtworkChange={changeFullscreenArtworkFit} coverTint={npCoverTint} onCoverTint={(value) => { npCoverTint = parseCoverTintMode(value); }} hideControls={npHideControls} onHideControls={(value) => { npHideControls = value; }} spinMultiplier={npSpinMultiplier} onSpinMultiplier={(value) => { npSpinMultiplier = parseSpinMultiplier(value); }} anchorRect={displayMenuAnchor} onChange={applyNpConfig} onApplyPreset={applyNpPreset} onSavePreset={saveCurrentNpPreset} onRenamePreset={renameCurrentNpPreset} onDeletePreset={deleteCurrentNpPreset} onClose={() => { showDisplayMenu = false; }} />{/if}
  {#if showTimingMenu && (showFullNowPlaying || kioskOpen)}<NpTimingMenu config={npConfig} latencyMs={npBeatLatency} onLatency={(ms) => { npBeatLatency = parseBeatLatency(ms); }} outputDelay={outputDelayControlProps} beatInfo={npBeatInfo} onEnableLiveBpm={() => { settings.liveBpmEnabled = true; void saveSettingsFields(["liveBpmEnabled"], "Live playback estimate preference saved."); }} partyScreen={partyScreenAvailable ? { label: kioskOpen ? "Close party screen" : "Party screen", onOpen: () => { if (kioskOpen) closeKiosk(); else void openPartyScreen(); } } : undefined} anchorRect={displayMenuAnchor} onChange={applyNpConfig} onMoreSettings={openNowPlayingSettings} onClose={() => { showTimingMenu = false; }} />{/if}
  {#if seekBookmarkRequest}<SeekBookmarkMenu request={seekBookmarkRequest} playerHeight={phoneNowPlaying ? 0 : playerHeight} onAdd={addPlayingBookmark} onSeek={(value) => void seekPlayer(value)} onSave={savePlayingBookmark} onDelete={deletePlayingBookmark} onClose={() => seekBookmarkRequest = null} />{/if}
  {#if infoSearchTarget}<TrackInfoSearch track={infoSearchTarget.track} candidate={infoSearchTarget.candidate} chapterTitle={infoSearchTarget.chapterTitle} onClose={() => (infoSearchTarget=null)} onCatalogSearch={openCatalogInfoSearch} onWebSearch={openWebInfoSearch} onOpenSource={openInfoSource} />{/if}
  {#if npSlimKeep && showFullNowPlaying && !npGridMode && npControlsHidden && playingTrack && (phone || !liveRadioPlayback && playerDuration > 0)}
    <div class="np-slim-keep" bind:this={npSlimBlock} style:--np-slim-inset={phone ? "16px" : "48px"} style:top={npIdleLayout ? `${npIdleLayout.slimTop}px` : null}><div class="np-slim-title"><strong>{liveRadioPlayback ? playerDisplayText.title : playingTrack.title}</strong>{#if liveRadioPlayback ? playerArtistLine.text : playingTrack.artist}<span>{liveRadioPlayback ? playerArtistLine.text : playingTrack.artist}</span>{/if}</div>{#if !liveRadioPlayback && playerDuration > 0}<SlimSeekLine positionSec={Math.max(0, playerPosition - visualDelayMs / 1000)} duration={playerDuration} bookmarks={playingBookmarkMarkers.map(b => b.positionSeconds)} canSeek={Boolean(nativeSnapshot?.canSeek)} coverUrl={radioStationCover ?? artworkDisplayUrls[playingTrack.artworkUrl ?? ""] ?? playingTrack.artworkUrl ?? null} onSeek={(value) => void seekPlayer(value)} />{/if}</div>
  {/if}
  {#if npGridMode && playingTrack}
    <BeatGridSeek reducedMotion={reducedMotionPref.value} track={npBeatGrid.track ?? expandedPlayingTrack ?? playingTrack} positionSec={playerPosition} duration={playerDuration} playing={!paused && !bufferingAudio} canSeek={Boolean(nativeSnapshot?.canSeek)} isLive={liveRadioPlayback}
      live={npLocked && npLocked.estimate.trackId === playingTrack.id ? npLocked.estimate : null} liveAtMs={npLocked?.atMs ?? 0} latencyMs={visualDelayMs} waveform={playbackWaveformForDisplay}
      coverUrl={radioStationCover ?? artworkDisplayUrls[playingTrack.artworkUrl ?? ""] ?? playingTrack.artworkUrl ?? null} bookmarks={playingBookmarkMarkers} noteAnchors={playingNoteAnchors} detections={playbackDetectionMarkers} detectionSourceOffset={playbackDetectionMarkerSourceOffset} onBookmarkRequest={playingTrack && !liveRadioPlayback ? (request) => seekBookmarkRequest = request : undefined}
      showTitle placement={npGridPlacement} gridVertical={npGridVertical} album={playingTrack.album ?? ""} onArtist={() => void openPlayingArtist()} onAlbum={() => void openPlayingAlbum()} zoom={npGridZoom} onZoomChange={(zoom) => { npGridZoom = zoom; }} slim={npSlimSeek} snap={npSnapBeat} revealed={npRevealed}
      onSeek={(value) => void seekPlayer(value)} onReveal={() => npReveal?.poke()} />
  {/if}
  {#if showFullNowPlaying && playingTrack}
    {@const nowPlayingTrack = playingTrack}
    {@const artworkTrack = activeRecordingMatch?.assessment.relationship === "alternative" ? expandedPlayingTrack ?? playingTrack : playingTrack}
    {#await loadNowPlayingView()}
      <div class="now-playing-load-state" style:bottom={`${playerHeight}px`}>
        <p class="lazy-view-status" role="status">Loading Now Playing…</p>
      </div>
    {:then NowPlayingView}
    <NowPlayingView outputDelayMs={visualDelayMs} onOpenDisplay={capabilities().guest ? undefined : (rect) => openDisplayMenu(rect)} beat={{ track: npBeatGrid.track, pulse: npBeatPulse, ring: npBeatRing, latencyMs: visualDelayMs, live: npLocked && npLocked.estimate.trackId === playingTrack?.id ? npLocked.estimate : null, liveAtMs: npLocked?.atMs ?? 0 }} ambientBackground={npBackground === "ambient"} artworkStyle={npArtworkStyle} recordLabel={npRecordLabel} spinSeconds={npSpinSeconds} backgroundMovement={npMovement} sideBySide={sideBySideActive(npSideLyrics, phone, screenWidth)} playing={!paused && !bufferingAudio} artworkGestures={phone ? { onSwipeLeft: () => void advanceQueue(1), onSwipeRight: () => void advanceQueue(-1), onSwipeDown: closePhonePlayer, threshold: 64 } : undefined} notesPlaylistId={nowPlayingNotesSource.playlistId} notesPosition={nowPlayingNotesSource.position} notesOccurrenceId={nowPlayingNotesSource.occurrenceId} {artworkTrack} {musicVideoVersion} {showFullArtwork} onShowFullArtworkChange={changeFullscreenArtworkFit} contextLookupConfigured={contextLookupConfigured} contextLookupRevision={contextLookupRevision} setTrack={nowPlayingTrack} onSeek={seekChapter} track={expandedPlayingTrack ?? nowPlayingTrack} lyricsTrack={currentLyricsTrack ?? nowPlayingTrack} absolutePosition={position} loadLyrics={()=>call("get_current_track_lyrics",{visibleTrack:currentVisibleLyricsTrack()})} findLyrics={()=>call("search_current_track_lyric_candidates",{visibleTrack:currentVisibleLyricsTrack()})} chooseLyrics={(scopeId,candidateId)=>call("select_current_track_lyric_candidate",{visibleTrack:currentVisibleLyricsTrack(),scopeId,candidateId})} saveLyrics={async(sourceHash)=>{const result=await call("save_current_track_lyrics_to_file",{visibleTrack:currentVisibleLyricsTrack(),sourceHash});await refreshCurrentAssetFiles();return result;}} exportLyrics={(sourceHash,text)=>call("export_current_track_lyrics_text",{visibleTrack:currentVisibleLyricsTrack(),sourceHash,text})} translationLanguage={lyricsTranslationLanguage} changeTranslationLanguage={changeLyricsTranslationLanguage} translationEnabled={lyricsTranslationEnabled} translationCredentialPresent={lyricsTranslationCredentialPresent} translateLyrics={translateCurrentTrackLyrics} syncLyrics={playingTrack && currentLyricsTrack?.id === playingTrack.id && nativeSnapshot?.status === "playing" && !paused && !playingRadioStation && !playingTrack.playbackRange && !nativeSnapshot?.chapter ? () => syncLyricsWithAudio(playingTrack!.id) : undefined} syncScope={JSON.stringify([playingTrack?.id??null,nativeSnapshot?.generation??null,seekSerial,nativeSnapshot?.entryId??null])} title={playerDisplayText.title} displayArtist={showSetTitleChoice ? playerDisplayText.artist : undefined}
      titleMode={playbackDisplay.title} onTitleModeChange={showSetTitleChoice ? title => setPlaybackDisplay({ title }) : undefined}
      artworkUrl={radioStationCover ?? artworkDisplayUrls[artworkTrack.artworkUrl ?? ""]} fallbackArtworkUrl={playingFallbackCover} stationLogo={Boolean(radioStationCover)} sourceArtworkUrl={originalArtworkSource(artworkTrack.artworkUrl)} detectedArtworkUrl={segmentDisplayArtwork} artworkMode={playbackDisplay.artwork} onArtworkModeChange={artwork => setPlaybackDisplay({ artwork })} bottom={immersedNowPlaying || npGridMode ? 0 : playerHeight}
      immersive={immersedNowPlaying} onToggleImmersive={() => void toggleImmersiveNowPlaying()} onArtworkTap={phone && immersedNowPlaying ? () => void toggleImmersiveNowPlaying() : undefined}
      panelOpen={showQueue || showPlayingInfo} nextTrack={queueTracks[queueIndex - queueOffset + 1] ?? (repeatMode === "all" && queueOffset === 0 ? queueTracks[0] : null) ?? null} context={playingRadioStationName || "Now playing"}
      loadRecording={recordingInformation.load} onChooseSource={(t: Track) => void openRegularYouTubeSearch(youtubeSearchText(t.title, t.artist, t.version))} onRecordingRelease={(release,artist) => void browseRecordingRelease(release,artist)} loadArtist={loadNowPlayingArtist} onArtistRef={(artist) => {showFullNowPlaying=false;void discoverArtistRef(artist);}} onArtistName={(name) => {showFullNowPlaying=false;void openSharedArtistByName(name);}} onClose={() => { if (immersedNowPlaying) void toggleImmersiveNowPlaying(); else showFullNowPlaying = false; }}
      onArtist={openPlayingArtist}
      onAlbum={playingAlbumTarget ? openPlayingAlbum : undefined}
      onQueue={() => openPlayerPanel("queue")} onFavorite={capabilities().guest ? undefined : () => void favorite(playbackActionTrack ?? playingTrack!)} />
    {:catch}
      <div class="now-playing-load-state" style:bottom={`${playerHeight}px`}>
        <p role="alert">Could not load Now Playing.</p>
        <button type="button" onclick={() => { showFullNowPlaying = false; }}>Close</button>
      </div>
    {/await}
  {/if}
  {#snippet playerLyrics(inline: boolean)}
  {#if playingTrack}
    <LyricsPanel transcriptTrack={playingTrack} bottomInset={playerHeight} onSeek={seekChapter} track={currentLyricsTrack ?? playingTrack} absolutePosition={position} fullscreenRequested={!inline} inlineRequested={inline} onFullscreenClose={()=>{showFullscreenLyrics=false;void tick().then(()=>lyricsButton?.focus());}}
      loadLyrics={()=>call("get_current_track_lyrics",{visibleTrack:currentVisibleLyricsTrack()})} findLyrics={()=>call("search_current_track_lyric_candidates",{visibleTrack:currentVisibleLyricsTrack()})} chooseLyrics={(scopeId,candidateId)=>call("select_current_track_lyric_candidate",{visibleTrack:currentVisibleLyricsTrack(),scopeId,candidateId})} saveLyrics={async(sourceHash)=>{const result=await call("save_current_track_lyrics_to_file",{visibleTrack:currentVisibleLyricsTrack(),sourceHash});await refreshCurrentAssetFiles();return result;}} exportLyrics={(sourceHash,text)=>call("export_current_track_lyrics_text",{visibleTrack:currentVisibleLyricsTrack(),sourceHash,text})} translationLanguage={lyricsTranslationLanguage} changeTranslationLanguage={changeLyricsTranslationLanguage}
      translationEnabled={lyricsTranslationEnabled} translationCredentialPresent={lyricsTranslationCredentialPresent} translateLyrics={translateCurrentTrackLyrics} />
  {/if}
  {/snippet}
  {#if showFullscreenLyrics}{@render playerLyrics(false)}{/if}
  {#if phoneNowPlaying}
    <PhonePlayerTabs active={phonePanel} select={selectPhonePanel} inert={npControlsInert}>
      {#if phonePanel === "lyrics"}{@render playerLyrics(true)}{:else}{@render playerPanel()}{/if}
    </PhonePlayerTabs>
  {/if}
  {#if phoneNowPlaying && !phonePanel}<div class="phone-sheet-handle phone-np-handle" inert={npControlsHidden} use:dragToDismiss={{ onDismiss: closePhonePlayer, sheetSelector: ".now-playing-view", onTap: closePhonePlayer }}><button type="button" aria-label="Close Now Playing" onclick={closePhonePlayer}><svg aria-hidden="true" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="m6 9 6 6 6-6"/></svg></button></div>{/if}
  {#if phone && pinPage}
    {@const page = pinPage}
    {@const libraryPage = view === "library" && phoneRoot === "tracks"}
    {@const listPage = view === "collections" || view === "favorites" || libraryPage}
    <PhoneSheet label="Page options" title={page.label} onClose={() => pinPage = null}>
      {#if webFullscreen.kind !== "none"}
        <div class="sheet-group"><button type="button" class="sheet-row" onclick={runWebFullscreen}><span aria-hidden="true">⤢</span><span>{documentFullscreen ? "Exit full screen" : "Full screen"}</span></button></div>
      {/if}
      {#if chromePrefs.forward || chromePrefs.tabs}
        <div class="sheet-group">
          {#if chromePrefs.forward}<button type="button" class="sheet-row" use:navHistoryTrigger={(x, y) => { pinPage = null; openNavHistory("forward")(x, y); }} disabled={restoringRoute || !forwardRoutes.length} onclick={() => { pinPage = null; void stepRoute("forward"); }}><span aria-hidden="true">→</span><span>Forward</span></button>{/if}
          {#if chromePrefs.tabs}<button type="button" class="sheet-row" disabled={restoringRoute} onclick={() => { pinPage = null; void createWorkspaceTab(); }}><MenuIcon name="plus" /><span>New tab</span></button>{/if}
        </div>
      {/if}
      {#if view === "history"}
        <div class="sheet-group">
          <button type="button" class="sheet-row" disabled={!displayedHistoryItems.length} onclick={() => { pinPage = null; playHistoryList(false); }}><MenuIcon name="play" /><span>Play history · {historyTotal.toLocaleString("en-US")} {historyTotal === 1 ? "play" : "plays"}</span></button>
          <button type="button" class="sheet-row" disabled={!displayedHistoryItems.length} onclick={() => { pinPage = null; playHistoryList(true); }}><MenuIcon name="shuffle" /><span>Shuffle history</span></button>
          <button type="button" class="sheet-row" onclick={() => { pinPage = null; showPortableHistory = true; }}><MenuIcon name="download" /><span>Export history…</span></button>
          {#if supports("clear_playback_history")}<button type="button" class="sheet-row danger" disabled={!historyItems.length} onclick={clearListeningHistory}><MenuIcon name="remove" /><span>Clear history</span></button>{/if}
        </div>
      {:else if (view === "radio" || phoneRoot === "radio") || listPage || libraryPage}
        <div class="sheet-group">
          {#if view === "radio" || phoneRoot === "radio"}<button type="button" class="sheet-row" onclick={() => { pinPage = null; showAddRadio = true; }}><MenuIcon name="plus" /><span>Add radio station</span></button>{/if}
          {#if view === "collections" && collectionId === DOWNLOADS_PLAYLIST_ID}<button type="button" class="sheet-row" onclick={() => { pinPage = null; openPlayerPanel("downloads"); void refreshJobs(); }}><MenuIcon name="download" /><span>Download activity</span></button>{/if}
          {#if view === "collections" || view === "favorites"}<button type="button" class="sheet-row" onclick={() => { pinPage = null; if (view === "collections") localPlaylistSelectionMode = true; else batchSelectionMode = true; }}><MenuIcon name="select" /><span>Select tracks</span></button>{/if}
          {#if view !== "directory-browser" && view !== "artist" && view !== "settings" && !searchRelease && view !== "radio" && phoneRoot !== "radio"}<button type="button" class="sheet-row" onclick={() => { pinPage = null; void createNewPlaylist(); }}><MenuIcon name="plus" /><span>New playlist</span></button>{/if}
          {#if libraryPage}
            <button type="button" class="sheet-row" onclick={() => { pinPage = null; openPlaylistImport(); }}><MenuIcon name="download" /><span>Import charts or playlists</span></button>
            {#if settings.playlistMirroringEnabled !== false}<button type="button" class="sheet-row" onclick={() => { pinPage = null; void syncMirrors(); }}><MenuIcon name="refresh" /><span>Sync M3U files</span></button>{/if}
            <button type="button" class="sheet-row" onclick={() => { pinPage = null; void run(async () => { deletedCollections = await call<Collection[]>("list_deleted_collections"); }); }}><MenuIcon name="folder-open" /><span>Deleted playlists</span></button>
          {/if}
        </div>
      {/if}
    </PhoneSheet>
  {/if}
  {#if phone}
    <div class="phone-offer"><WebOfferBanner {phone} /></div>
    {#if !phoneNowPlaying && !phoneMoreOpen && !showPlaybackError}
      {#if failedNoticeIds.length}
        <div class="phone-notice failed-notice" role="status" data-testid="failed-download-notice">
          <button type="button" class="failed-notice-open" onclick={() => void openFailedDownloads()}>{failedNoticeIds.length} {failedNoticeIds.length === 1 ? "download" : "downloads"} failed · View</button>
          <button type="button" class="failed-notice-close" aria-label="Dismiss" onclick={() => markFailuresSeen(failedNoticeIds)}>✕</button>
        </div>
      {:else if ytSupport?.updateAvailable && view !== "settings"}
        <button class="phone-notice" onclick={() => void phoneSettings("advanced", "release-setup-title")}>Update ready</button>
      {/if}
    {/if}
  {/if}
  {#if navHistory}
    <NavHistoryMenu title={navHistory.direction === "back" ? "Back to" : "Forward to"} entries={navHistoryEntries} anchor={navHistory.anchor}
      onPick={n => { const direction = navHistory!.direction; navHistory = null; void stepRoute(direction, n); }} onClose={() => navHistory = null} />
  {/if}
  <PhoneTabs tabs={webDevice.active?.guest && !webDevice.allowed.search ? phoneTabs.filter(tab => tab.id !== "search") : phoneTabs} active={phoneTab} badge={ytSupportBadge} onSelect={(tab) => void selectPhoneTab(tab)} />
  <footer use:touchGestures={{ accepts: () => phone && !showFullNowPlaying && Boolean(playingTrack),
    onSwipeLeft: () => void advanceQueue(1), onSwipeRight: () => void advanceQueue(-1), threshold: 56 }} use:swipeUp={{ enabled: phone && !showFullNowPlaying && Boolean(playingTrack), onSwipeUp: openPhonePlayer }} id="burrata-playback-controls" inert={npControlsInert} class:immersive-hidden={immersedNowPlaying && !playerRevealed && !showQueue && !showPlayingInfo} aria-label="Playback controls" class="player" class:has-offer={!phone && Boolean(webDevice.other)} class:has-share-indicator={!phone && (capabilities().tauri || (capabilities().web && !capabilities().guest))} class:share-party={sharing === "party"} class:compact={settings.compactPlaybackBar !== false} class:radio-live={liveRadioPlayback} data-tier={playbarLayout} bind:offsetHeight={playerHeight} bind:clientWidth={playerWidth}>
    {#if !phone}<WebOfferBanner />{/if}
    {#snippet playbackShareIndicator()}
      {#if capabilities().tauri || inAndroidApp() || (capabilities().web && !capabilities().guest)}<ShareIndicator here={view === "settings" && settingsCategory === "connections" && sharingSettingsOpen && !showFullNowPlaying} onMode={mode => sharing = mode} onOpen={() => { if (sharing === "party") window.dispatchEvent(new CustomEvent("burrata:open-kiosk")); else openShareSettings(); }} />{/if}
    {/snippet}
    {#if !phone}{@render playbackShareIndicator()}{/if}
      {#snippet playingHeart()}
        {#if !capabilities().guest}<button class="icon-button player-heart" aria-label={playbackActionTrack?.favorite?"Remove playing track from favorites":"Add playing track to favorites"} aria-pressed={playbackActionTrack?.favorite??false} disabled={!playbackActionTrack || Boolean(liveRadioPlayback&&!currentRadioSong)} title={playbackActionTrack?.favorite ? "Remove playing track from favorites" : "Add playing track to favorites"} onclick={()=>{const track=playbackActionTrack;if(track)void favorite(track);}}><HeartIcon filled={playbackActionTrack?.favorite ?? false} /></button>{/if}
      {/snippet}
    {#snippet miniArt()}
      <div class="mini-art">
        {#if segmentDisplayArtwork && playbackDisplay.artwork !== "set"}<img src={segmentDisplayArtwork} alt="Detected track artwork" />{:else if radioStationCover}<img class="station-art" src={radioStationCover} alt="" />{:else if playingTrack?.artworkUrl && (artworkDisplayUrls[playingTrack.artworkUrl] || !failedArtwork[playingTrack.artworkUrl])}{@const artworkSource = playingTrack.artworkUrl}{#key artworkSource}<img
          src={artworkDisplayUrls[artworkSource] ?? artworkSource}
          onerror={(event) => { if (event.currentTarget instanceof HTMLImageElement && event.currentTarget.isConnected && playingTrack && !event.currentTarget.src.startsWith("data:")) void recoverDisplayArtwork(playingTrack, artworkSource); }}
          alt=""
        />{/key}{:else if playingFallbackCover}<img src={playingFallbackCover} alt="" />{:else if playingRadioStation}<StationLogo stationId={playingRadioStation.id} favicon={playingRadioStation.faviconUrl ?? ""} name={playingRadioStation.name} />{:else}♫{/if}
      </div>
    {/snippet}
    {#snippet playButton()}
        <button class="primary play-button" class:buffering={playbackLoading} aria-busy={playbackLoading} aria-label={playbackLoading ? "Pause loading playback" : paused ? "Play" : "Pause"} title={playbackLoading ? `${playbackLoadingLabel} · click to pause` : paused ? "Play" : "Pause"} onclick={toggleCurrentPlayback}>
          <span class="play-button-icon" aria-hidden="true">{#if phone}<svg width="26" height="26" viewBox="0 0 24 24" fill="currentColor">{#if playbackLoading || !paused}<rect x="6" y="4.5" width="4" height="15" rx="1"/><rect x="14" y="4.5" width="4" height="15" rx="1"/>{:else}<path d="M7 4.8v14.4a1 1 0 0 0 1.5.86l11.6-7.2a1 1 0 0 0 0-1.72L8.5 3.94A1 1 0 0 0 7 4.8z"/>{/if}</svg>{:else}{playbackLoading ? "Ⅱ" : paused ? "▶" : "Ⅱ"}{/if}</span>
          {#if playbackLoading}
            <svg class="play-button-loading-ring" width="30" height="30" viewBox="0 0 30 30" aria-hidden="true" focusable="false">
              <path d="M15 2.5a12.5 12.5 0 0 1 12.5 12.5" />
            </svg>
          {/if}
        </button>
    {/snippet}
    <div class="mini-progress" aria-hidden="true"><span style:width={`${miniProgress(playerPosition, playerDuration)}%`}></span></div>
    <div class="now-playing">
      {#if phoneNowPlaying && phonePanel}
        <button class="np-return" aria-label="Return to Now Playing" onclick={() => selectPhonePanel(null)}
          use:touchGestures={{ onSwipeDown: () => selectPhonePanel(null), threshold: 48 }}>
          {@render miniArt()}
          <span class="player-track-copy">
            <strong class="player-track-title">{playerDisplayText.title}</strong>
            <small class="player-track-artist">{playerArtistLine.text}</small>
          </span>
        </button>
        {@render playButton()}
      {:else if phoneNowPlaying}
        <div class="player-track-copy">
          <strong class="player-track-title">{playerDisplayText.title}</strong>
          <div class="phone-recording-links">
            {#if playerArtistLine.text}<button class="artist-link" title={playerArtistLine.full} onclick={openPlayingArtist}>{playerArtistLine.text}</button>{/if}
            {#if phonePlayingAlbumCaption}<button class="album-link" title={phonePlayingAlbumCaption} onclick={openPlayingAlbum}>{phonePlayingAlbumCaption}</button>{/if}
          </div>
          <AlternativeSourceNotice matching={activeRecordingMatch} requestedTitle={activeRecordingMatch?.requestedRecording?.title ?? playingTrack?.title} requestedArtist={activeRecordingMatch?.requestedRecording?.artist ?? playingTrack?.artist} />
        </div>
        {@render playingHeart()}
      {:else}
      <!-- A group, not a button: on wide layouts the title and artists inside are their own links. -->
      <div class="now-playing-open click-info" role="group" aria-label="Playing track" class:disabled={!playingTrack} oncontextmenu={openPlaybarDisplay} onclick={() => { if (!playingTrack) return; infoTrack = null; if (phone) openPhonePlayer(); else openPlayerPanel("info"); }}>
      <button type="button" class="np-info-open" aria-label="Show playing track information" disabled={!playingTrack}>{@render miniArt()}</button>
      <div class="player-track-copy">
        {#if !phone && playingTrack && playingAlbumTarget && !liveRadioPlayback}
          <strong class="player-track-title"><button type="button" class="playbar-link" title={`Open album: ${playingAlbumTarget.album}`} onclick={event => { event.stopPropagation(); openPlayingAlbum(); }}>{playerDisplayText.title}</button></strong>
        {:else}<strong class="player-track-title">{playerDisplayText.title}</strong>{/if}
        {#if !phone && playingTrack && playerArtistLine.text && (!liveRadioPlayback || currentRadioSong?.artist)}
          {@const names = [...new Map(artistCreditNames(playerArtistLine.full).map(name => [name.toLowerCase(), name])).values()]}
          <small class="player-track-artist">{#if names.length > 1 && !playerArtistLine.truncated}{#each names as name, index (index)}{#if index > 0}<span aria-hidden="true">{", "}</span>{/if}<button type="button" class="playbar-link" aria-label={`Go to artist ${name}`} onclick={event => { event.stopPropagation(); openPlayingArtistNamed(name); }}>{name}</button>{/each}{:else}<button type="button" class="playbar-link" aria-label={`Go to artist ${playerArtistLine.full}`} title={playerArtistLine.truncated ? playerArtistLine.full : undefined} onclick={event => { event.stopPropagation(); openPlayingArtist(); }}>{playerArtistLine.text}</button>{/if}{#if playbackDisplay.title === "full" && showSetTitleChoice && activeChapter}<span class="player-chapter-caption"> · Chapter: {activeChapter.title}</span>{/if}</small>
        {:else}
        <small class="player-track-artist" title={playerArtistLine.truncated ? playerArtistLine.full : undefined}>{playerArtistLine.text}{#if playbackDisplay.title === "full" && showSetTitleChoice && activeChapter}<span class="player-chapter-caption"> · Chapter: {activeChapter.title}</span>{/if}</small>
        {/if}
        {#if musicVideoVersion}<small class="player-source">{musicVideoVersion}</small>{/if}
        <AlternativeSourceNotice matching={activeRecordingMatch} requestedTitle={activeRecordingMatch?.requestedRecording?.title ?? playingTrack?.title} requestedArtist={activeRecordingMatch?.requestedRecording?.artist ?? playingTrack?.artist} />
        <small class="player-status" role={liveRadioPlayback ? undefined : "status"} title={previewStatus}>
          {#if liveRadioPlayback && playbarLayout === "medium"}
            <span class="radio-status-copy sr-only">{playingRadioStationName}</span>
          {:else if liveRadioPlayback}
            <span class="radio-live-meta"><span class="time">{time(playerPosition)}</span><span class="radio-live-label">Live radio</span></span>
            {#if phone}<span class="radio-status-copy" title={playingRadioStationName} aria-label={`Station: ${playingRadioStationName}. ${playerStatusMessage}`}>{playingRadioStationName}</span>{:else}<button type="button" class="radio-status-copy playbar-link" title={`Open station: ${playingRadioStationName}`} aria-label={`Station: ${playingRadioStationName}. ${playerStatusMessage}`} onclick={event => { event.stopPropagation(); openPlayingRadioStation(); }}>{playingRadioStationName}</button>{/if}
          {:else}{playerStatusMessage}{/if}
        </small>
        {#if playingTrack}<PlaybackQuality compact track={playingTrack} asset={nativeSnapshot?.quality?.sourceKind === "localAsset" || preview?.kind === "local" || Boolean(playingTrack?.localPath) ? trackAsset(playingTrack) : null} streamQuality={(preview?.kind === "native" ? nativeSnapshot?.quality?.sourceKind !== "localAsset" : preview?.kind === "audio" || !playingTrack?.localPath) ? { codec: nativeSnapshot?.quality?.codec ?? preview?.audioCodec, bitrateKbps: nativeSnapshot?.quality?.bitrateKbps ?? preview?.audioBitrateKbps, sampleRate: nativeSnapshot?.quality?.sampleRate, channels: nativeSnapshot?.quality?.channels, bitrateOrigin: nativeSnapshot?.quality?.bitrateOrigin, live: Boolean(playingRadioStation) } : undefined} />{/if}
        {#if playerAudioSource && !playingRadioStation}<small class="player-source" title={preview?.kind === "local" ? playingTrack?.localPath ?? playerAudioSource : playerAudioSource}>{playerAudioSource}</small>{/if}
      </div>
      </div>
      {/if}
      {#if phone}{@render playbackShareIndicator()}{/if}
      {#if playingRadioStation && playingTrack}<StationInfo compact track={playingTrack} stationName={playingRadioStation.name} stationUrl={playingRadioStation.homepageUrl ?? playingRadioStation.sourceUrl} streamUrl={playingRadioStation.streamUrl} />{/if}
    </div>

    <div class="player-center">
      <div class="player-transport">
        {#if barShows("shuffle")}<button class="icon-button transport-mode" title={shuffleEnabled ? "Shuffle: on. Turn off shuffle." : "Shuffle: off. Turn on shuffle."} aria-label="Shuffle" aria-pressed={shuffleEnabled} onclick={toggleShuffle}>⤨</button>{/if}
        {#if barShows("autoplayRadio")}<button class="icon-button transport-mode" aria-label="Autoplay radio after queue" title={autoQueueRadio ? "Autoplay radio: on. Turn off related tracks after the queue." : "Autoplay radio: off. Turn on related tracks after the queue."} aria-pressed={autoQueueRadio} onclick={()=>autoQueueRadio=!autoQueueRadio}>∞ Radio</button>{/if}
        {#if barShows("previous")}<button class="icon-button" title="Previous recording" aria-label="Previous recording" onclick={() => { void advanceQueue(-1); }}>⏮</button>{/if}
        {#if !phoneNowPlaying || !phonePanel}{@render playButton()}{/if}
        {#if barShows("next")}<button class="icon-button" title="Next recording" aria-label="Next recording" onclick={() => { void advanceQueue(1); }}>⏭</button>{/if}
        {#if barShows("repeat")}<button class="icon-button transport-mode" title={repeatMode === "off" ? "Repeat: off. Repeat the queue." : repeatMode === "all" ? "Repeat: queue. Switch to repeat one." : "Repeat: one. Turn off repeat."} aria-label={`Repeat: ${repeatMode}`} aria-pressed={repeatMode !== "off"} onclick={cycleRepeat}><span aria-hidden="true">↻</span>{#if repeatMode === "one"}<span class="repeat-one-badge" aria-hidden="true">1</span>{/if}</button>{/if}
      </div>

      {#if liveRadioPlayback && (playbarLayout === "medium" || phoneNowPlaying)}<div class="player-live-pill" role="status" aria-label={`Live radio. Station: ${playingRadioStationName}. Elapsed ${time(playerPosition)}`}>
        <span class="live-dot" aria-hidden="true"></span><span class="radio-live-label">LIVE</span><span class="pill-sep" aria-hidden="true">·</span>{#if playingRadioStation}<button type="button" class="radio-status-copy station-link" title={`Open ${playingRadioStationName}`} onclick={openPlayingRadioStation}>{playingRadioStationName}</button>{:else}<span class="radio-status-copy" title={playingRadioStationName}>{playingRadioStationName}</span>{/if}<span class="time">{time(playerPosition)}</span>
      </div>{/if}
      {#if !liveRadioPlayback}<div class="player-scrubber">
        <span class="time">{time(playerPosition)}</span>
        {#if waveformEnabled && (playbarLayout !== "narrow" || phoneNowPlaying)}
          <WaveformSeek position={Math.max(0, playerPosition - visualDelayMs / 1000)} duration={playerDuration} playing={!paused && !bufferingAudio} playbackIdentity={`${seekIdentity}:${nativeSnapshot?.generation}:${seekSerial}`} {seekIdentity}
            disabled={!nativeSnapshot?.canSeek}
            generation={waveformGeneration} trackId={waveformTrackId} waveform={playbackWaveformForDisplay}
            detections={playbackDetectionMarkers} detectionSourceOffset={playbackDetectionMarkerSourceOffset}
            bookmarks={playingBookmarkMarkers} noteAnchors={playingNoteAnchors} onBookmarkRequest={playingTrack && !liveRadioPlayback ? (request) => seekBookmarkRequest = request : undefined}
            onSeek={(value) => void seekPlayer(value)} />
        {:else}
          <SeekSlider position={playerPosition} duration={playerDuration} playing={!paused && !bufferingAudio} playbackIdentity={`${seekIdentity}:${nativeSnapshot?.generation}:${seekSerial}`} {seekIdentity}
            disabled={!nativeSnapshot?.canSeek}
            detections={playbackDetectionMarkers} detectionSourceOffset={playbackDetectionMarkerSourceOffset}
            bookmarks={playingBookmarkMarkers} noteAnchors={playingNoteAnchors} onBookmarkRequest={playingTrack && !liveRadioPlayback ? (request) => seekBookmarkRequest = request : undefined}
            onSeek={(value) => void seekPlayer(value)} />
        {/if}
        <span class="time">{time(playerDuration)}</span>
      </div>{/if}
    </div>

    <div class="player-right">
      {#if (showSetTitleChoice || segmentDisplayArtwork) && barShows("display")}
        <details class="player-artwork-menu" use:dismissDetails bind:this={playbackDisplayMenu}>
          <summary class="dropdown-trigger" aria-label="Playbar display options" title="Title and artwork display" onclick={() => playbackDisplayAnchor = null}>▧</summary>
          <div class="player-artwork-options dropdown-menu" class:cover-context={playbackDisplayAnchor !== null}
            style:--display-menu-left={playbackDisplayAnchor === null ? undefined : `${playbackDisplayAnchor}px`}
            style:--display-menu-bottom={`${playerHeight + 8}px`}
            role="group" aria-label="Playbar display">
            <PlaybackDisplayChoices titleMode={playbackDisplay.title} artworkMode={playbackDisplay.artwork === "both" ? "detected" : playbackDisplay.artwork}
              onTitleModeChange={showSetTitleChoice ? title => selectPlaybarDisplay({ title }) : undefined}
              onArtworkModeChange={segmentDisplayArtwork ? artwork => selectPlaybarDisplay({ artwork }) : undefined} />
          </div>
        </details>
      {/if}
      {#if barShows("waveform")}{#if !liveRadioPlayback}<button class="icon-button" aria-label={completeStreamWaveformVisible ? "Waveform seek bar, full verified stream waveform" : "Waveform seek bar"} title={`${waveformEnabled ? "Disable" : "Enable"} waveform seek bar${waveformRouteUpgradeStatus ? ` · ${waveformRouteUpgradeStatus}` : playbackWaveformReason ? ` · ${playbackWaveformReason}` : ""}`} aria-pressed={waveformEnabled} disabled={!playingTrack} onclick={toggleWaveformSeek}>〰</button>{/if}{/if}
      {#if barShows("fullscreen")}<button class="icon-button" aria-label="Full-screen Now Playing" title={showFullNowPlaying ? "Exit full-screen Now Playing (Escape)" : "Full-screen Now Playing"} aria-pressed={showFullNowPlaying} disabled={!playingTrack} onclick={() => { const open = !showFullNowPlaying; openPlayerPanel(null); showFullNowPlaying = open; }}>⤢</button>{/if}
      {#if !phoneNowPlaying && barShows("heart")}{@render playingHeart()}{/if}
      {#if !phoneNowPlaying && barShows("queue")}<button class="icon-button queue-toggle" aria-label="Show playback queue and chapters" title="Queue and chapters" aria-pressed={showQueue} onclick={() => openPlayerPanel(showQueue ? null : "queue")}><svg aria-hidden="true" width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8"><path d="M3 5h16M3 10h16M3 15h8"/><path d="m16 14 5 4-5 4z"/></svg><span>Queue</span></button>{/if}
      {#if barShows("volume")}{#snippet volumeControl()}<label class="player-volume-control" title="Volume">
        <span aria-hidden="true">◖))</span>
        <input
          class="volume"
          type="range"
          min="0"
          max="1"
          step="0.01"
          bind:value={volume}
          disabled={!nativeSnapshot?.canVolume}
          aria-label="Volume"
          oninput={(e) => {
            const value = Number(e.currentTarget.value);
            if (true) void nativeCommand({action:"volume",volume:value});

          }}
        />
      </label>{/snippet}
        {#if webDevice.active?.player.output && !webDevice.active.guest && !phoneNowPlaying}<div class="player-output-volume"><OutputSelector output={webDevice.active.player.output} variant="bar" />{@render volumeControl()}</div>{:else}{@render volumeControl()}{/if}{/if}
      {#if !phoneNowPlaying && barShows("lyrics")}<button class="icon-button" bind:this={lyricsButton} title="Fullscreen lyrics" aria-label="Open fullscreen lyrics" disabled={!playingTrack} onclick={()=>showFullscreenLyrics=true}><svg aria-hidden="true" width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8"><rect x="9" y="2" width="6" height="12" rx="3"/><path d="M5 10v2a7 7 0 0 0 14 0v-2M12 19v3M8 22h8"/></svg></button>{/if}
      {#if !phoneNowPlaying && barShows("info")}<button class="icon-button" title="Track info" aria-label="Show track info" onclick={() => openPlayerPanel("info")} disabled={!playingTrack}>ⓘ</button>{/if}
      {#if phoneNowPlaying}
        <PhoneOutput output={webDevice.active?.guest ? undefined : webDevice.active?.player.output}
          browser={capabilities().web} />
      {/if}
      {#if playbarLayout !== "wide" || playbarOverflowItems.length}
        <PlayerOverflowMenu items={playbarOverflowItems}
          volume={{ value: volume, disabled: !nativeSnapshot?.canVolume, onInput: (value) => { volume = value; void nativeCommand({action:"volume",volume:value}); } }}>
          {#snippet extra()}{#if webDevice.active?.player.output && !webDevice.active.guest && !phoneNowPlaying && playbarLayout !== "wide"}<OutputSelector output={webDevice.active.player.output} variant="menu" />{/if}{#if showSetTitleChoice || segmentDisplayArtwork}
            <PlaybackDisplayChoices titleMode={playbackDisplay.title} artworkMode={playbackDisplay.artwork === "both" ? "detected" : playbackDisplay.artwork}
              onTitleModeChange={showSetTitleChoice ? title => selectPlaybarDisplay({ title }) : undefined}
              onArtworkModeChange={segmentDisplayArtwork ? artwork => selectPlaybarDisplay({ artwork }) : undefined} />
          {/if}{/snippet}
        </PlayerOverflowMenu>
      {/if}
    </div>
  </footer>
  <LibraryCleanup open={showLibraryCleanup} {call} onClose={() => showLibraryCleanup=false} onRemoved={() => requestLocalPrefixRefresh(undefined,true)} />
  <EnrichmentReview open={showEnrichmentReview} {call} onClose={() => showEnrichmentReview=false} onChanged={() => requestLocalPrefixRefresh(undefined,true)} />
</div>

{#if relocatePreview}
  <RelocateAssetsDialog
    preview={relocatePreview}
    busy={busy > 0}
    onChooseFolder={() => startRelocateMovedFolder(relocatePreview?.oldRoot)}
    onApply={applyRelocateMovedFolder}
    onClose={() => { if (busy === 0) relocatePreview = null; }}
  />
{/if}


<style>
  .now-playing-load-state {
    position: fixed;
    inset: 0;
    z-index: 50;
    display: grid;
    justify-items: center;
    align-content: center;
    gap: 8px;
    background: var(--surface);
    color: var(--text);
  }
  footer.player.immersive-hidden:not(:focus-within){transform:translateY(100%);pointer-events:none}
  /* Idle auto-hide (artwork view): opacity + transform only; reachable by keyboard (focus-within reveals), no aria-hidden. */
  :global(.app-shell.np-idle) { cursor: none; }
  /* Beat grid instead of the playback bar: the normal bar fades out and comes back on reveal (pointer at the bottom edge, focus, tap on the time). */
  :global(.app-shell.np-gridbar) footer.player, :global(.app-shell.np-gridbar .phone-player-tabs) { transition: opacity .25s ease, transform .25s ease; }
  :global(.app-shell.np-gridbar:not(.np-reveal)) footer.player, :global(.app-shell.np-gridbar:not(.np-reveal) .phone-player-tabs) { opacity: 0; transform: translateY(8px); pointer-events: none; }
  /* Phone portrait, grid shown: the footer keeps only a compact title + artist line just above the grid (tap still opens track info). */
  .np-slim-keep { position: fixed; left: var(--np-slim-inset); right: var(--np-slim-inset); bottom: calc(10px + var(--sai-bottom)); z-index: 62; color: #f4f2f7; animation: np-slim-in .25s ease .2s backwards; }
  :global(.app-shell.light) .np-slim-keep { color: #1c1a22; }
  /* Title and artist stay visible when the controls hide (never a cover with no name). */
  .np-slim-title { display: flex; gap: 8px; justify-content: center; align-items: baseline; margin-bottom: 8px; font-size: 14px; white-space: nowrap; overflow: hidden; text-shadow: 0 1px 8px rgba(0,0,0,.35); }
  .np-slim-title strong { font-weight: 650; overflow: hidden; text-overflow: ellipsis; } .np-slim-title span { opacity: .7; overflow: hidden; text-overflow: ellipsis; }
  :global(.app-shell.light) .np-slim-title { text-shadow: none; }
  @keyframes np-slim-in { from { opacity: 0; } to { opacity: 1; } }
  :global(.app-shell.np-idle:not(.phone)) footer.player:not(:focus-within), :global(.app-shell.np-idle.phone) footer.player, :global(.app-shell.np-idle .phone-np-handle), :global(.app-shell.np-idle .phone-player-tabs) { opacity: 0; transform: translateY(8px); pointer-events: none; }
  footer.player, :global(.phone-np-handle), :global(.phone-player-tabs) { transition: opacity .3s ease, transform .3s ease; }
</style>
