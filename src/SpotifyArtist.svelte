<script lang="ts">
  import ListHeader from "./ListHeader.svelte";
  import { currentAlbumIndex } from "./lib/album-playback-edition";
  import { autoPage } from "./lib/auto-page";
  import { albumOwnershipCounts } from "./lib/album-ownership.svelte";
  import SaveArtistButton from "./SaveArtistButton.svelte";
  import type { LibraryEntity } from "./lib/library";
  import TrackDownloadFilter from "./TrackDownloadFilter.svelte";
  let downloadAvailability = $state<"all"|"downloaded"|"not-downloaded">("all");
  import TrackDurationFilter from "./TrackDurationFilter.svelte";
  import { trackSortAvailabilityForSources, trackSortOptionLabelForSources } from "./lib/track-sort-availability";
  import type { Track } from "./lib/types";
  import TrackList from "./TrackList.svelte";
  import CompactAlbumCard from "./CompactAlbumCard.svelte";
  import ActionMenu from "./ActionMenu.svelte";
  import CollectionActions from "./CollectionActions.svelte";
  import MenuIcon from "./MenuIcon.svelte";
  import ListGridToggle from "./ListGridToggle.svelte";
  import { readDiscographyLayout, saveDiscographyLayout, type DiscographyLayout } from "./lib/discography-layout";
  import ArtistBanner from "./ArtistBanner.svelte";
  import SourceActionMenu from "./SourceActionMenu.svelte";
  import { ProviderReadCancellation } from "./lib/provider-read-cancellation";
  import { onDestroy, onMount, tick, untrack, type Snippet } from "svelte";
  import { filterTracks, parseDurationBound, sortTracks, type SortDirection, type TrackSortField } from "./lib/track-sort";
  import { providerAccountScope, providerNavigationSnapshots } from "./lib/provider-navigation-snapshots";
  import { safeArtworkUrls } from "./lib/artwork-url";

  type Album = { id: string; title: string; url: string; artworkUrl?: string | null; releaseDate?: string | null; albumType?: string | null; totalTracks?: number | null; artists: string[] };
  type Artist = { id: string; name: string; url: string; artworkUrl?: string | null; genres: string[]; popularity?: number | null; followers?: number | null };
  type ArtistPage = { artist: Artist; albums: Album[]; nextCursor?: string | null; totalAlbums?: number | null; topTracksUnavailable?: string | null };
  type AlbumPage = { album: Album; tracks: Track[]; nextCursor?: string | null; total?: number | null; complete?: boolean };
  type ArtistTracksPage = { provider: string; accountId?: string | null; artistId: string; tracks: Track[]; nextCursor?: string | null; total?: number | null };
  type ReleaseSortField = Extract<TrackSortField, "sourceOrder" | "title" | "releaseDate">;
  type ArtistSnapshot = { page: ArtistPage | null; albums: Album[]; albumPage: AlbumPage | null; albumId: string | null; tracks: Track[]; albumCursor: string | null; trackCursor: string | null; seenAlbumCursors: string[]; seenTrackCursors: string[]; topTracks?: Track[]; topTracksCursor?: string | null; topTracksTotal?: number | null; seenTopTrackCursors?: string[]; topTracksLoaded?: boolean; topTrackSort?: TrackSortField; topTrackSortDirection?: SortDirection; topTrackQuery?: string; topTrackMinDuration?: string; topTrackMaxDuration?: string; loadedTopTrackCount?: number; sort: TrackSortField; sortDirection: SortDirection; releaseSort?: ReleaseSortField; releaseSortDirection?: SortDirection; releaseQuery?: string; minDuration: string; maxDuration: string; scroll: number; loadedAlbumCount: number; loadedTrackCount: number; needsRefetch: boolean };
  let { artistId, mobilePrelude, mobileListActions, initialAlbumId = null, navigationSnapshotKey = null, call, onPlay = () => {}, onAlbumOpening = () => {}, onPlaylist = () => {}, onNext, onQueue, onFavorite, onDownload, onArtist, onTrackAlbum, onContext, onAddSelectedToPlaylist, onQueueSelected, onAddAlbumToPlaylist, onSaveToLibrary, onSaveCompleteAlbum, onBrowseArtistProvider, onShowMergedArtist, onShowSharedDiscography, onSearchAlbumYouTube, onDownloadAlbum, onSearchAlbumSoulseek, playingTrack = null, bufferingTrack = null, playingTrackId = "", bufferingTrackId = "", paused = false, showProviderCounts = true, initialScroll = 0, onScroll = () => {}, searchArtistFallback = null }: {
    artistId: string;
    initialAlbumId?: string | null;
    navigationSnapshotKey?: string | null;
    call: (command: string, args: Record<string, unknown>) => Promise<unknown>;
    onPlay?: (track: Track, list: Track[], index: number) => void;
    onAlbumOpening?: () => void;
    onPlaylist?: (track: Track) => void;
    onNext?: (track: Track) => void;
    onQueue?: (track: Track) => void;
    onFavorite?: (track: Track) => void;
    onDownload?: (track: Track) => void;
    onArtist?: (track: Track) => void;
    onTrackAlbum?: (track: Track) => void | Promise<void>;
    onContext?: (track: Track, event: MouseEvent) => void;
    onAddSelectedToPlaylist?: (tracks: Track[]) => void | Promise<void>; onQueueSelected?: (tracks: Track[]) => void | Promise<void>; onAddAlbumToPlaylist?: (tracks: Track[], title: string) => void | Promise<void>; onSaveToLibrary?: (tracks: Track[]) => void | Promise<void>;
    onSaveCompleteAlbum?: (entry: LibraryEntity, tracks: Track[], expectedCount: number) => Promise<void>;
    onBrowseArtistProvider?: (name: string, provider: "spotify" | "musicbrainz") => void | Promise<void>;
    onDownloadAlbum?: (tracks: Track[]) => void | Promise<unknown>;
    onSearchAlbumSoulseek?: (title: string, artist: string) => void;
    onSearchAlbumYouTube?: (title: string, artists: string[]) => void;
    onShowSharedDiscography?: () => void;
    onShowMergedArtist?: () => void | Promise<void>;
    playingTrack?: Track | null; bufferingTrack?: Track | null; playingTrackId?: string; bufferingTrackId?: string; paused?: boolean; showProviderCounts?: boolean;
    initialScroll?: number; onScroll?: (scrollTop: number) => void;
    mobilePrelude?: Snippet;
    mobileListActions?: Snippet;
    searchArtistFallback?: { id: string; title: string; url: string | null; artworkUrl: string | null } | null;
  } = $props();
  const providerReads = new ProviderReadCancellation((command, args) => call(command, args ?? {}));
  const topTracksReads = new ProviderReadCancellation((command, args) => call(command, args ?? {}));
  const read = (command: string, args?: Record<string, unknown>) => call(command, args ?? {});
  const albumActionReads = new ProviderReadCancellation(read);
  const inlineAlbumReads = new ProviderReadCancellation(read);
  let page = $state<ArtistPage | null>(null);
  let albums = $state<Album[]>([]);
  let albumPage = $state<AlbumPage | null>(null);
  let tracks = $state<Track[]>([]);
  let topTracks = $state<Track[]>([]);
  let topTracksCursor = $state<string | null>(null);
  let topTracksTotal = $state<number | null>(null);
  let topTracksLoaded = $state(false);
  let topTracksBusy = $state(false);
  let topTracksError = $state("");
  let topTracksNotice = $state("");
  let seenTopTrackCursors = new Set<string>();
  let topTracksRequest = 0;
  const MAX_RESTORED_TOP_TRACKS = 5_000;
  let topTrackSort = $state<TrackSortField>("sourceOrder");
  let topTrackSortDirection = $state<SortDirection>("asc");
  let topTrackQuery = $state("");
  let topTrackMinDuration = $state("");
  let topTrackMaxDuration = $state("");
  let busy = $state(false);
  let error = $state("");
  let failedArtistArtwork = $state<string[]>([]);
  let librarySaveStatus = $state<{ albumId: string; kind: "saving" | "success" | "error"; text: string } | null>(null);
  let librarySaveGeneration = 0;
  type AlbumAction = "queue" | "download" | "play" | "playlist" | "shuffle";
  let albumQueueStatus = $state<{ albumId: string; action: AlbumAction; loading: boolean; text: string } | null>(null);
  let albumQueueGeneration = 0;
  let inlineAlbum = $state<{ id: string; tracks: Track[]; loading: boolean; error: string } | null>(null);
  let inlineAlbumRequest = 0;
  let detailAlbumMenu = $state<{ album: Album; anchor: DOMRect } | null>(null);
  let albumCursor = $state<string | null>(null);
  let trackCursor = $state<string | null>(null);
  let seenAlbumCursors = new Set<string>();
  let seenTrackCursors = new Set<string>();
  let sort = $state<TrackSortField>("sourceOrder");
  let trackQuery = $state("");
  let sortDirection = $state<SortDirection>("asc");
  let discographyLayout = $state<DiscographyLayout>(readDiscographyLayout());
  let releaseQuery = $state("");
  let releaseSort = $state<ReleaseSortField>("sourceOrder");
  let releaseSortDirection = $state<SortDirection>("asc");
  let minDuration = $state("");
  let maxDuration = $state("");
  let scrollElement: HTMLElement | null = null;
  let scrollTop = 0;
  let accountScope: string | null = null;
  let initializedArtistId = "";
  let initializedSnapshotKey: string | null = null;
  let restoreGeneration = 0;
  const visibleTrackOccurrences = $derived.by(() => {
    const bySortObject = new Map<Track, { track: Track; sourceIndex: number }>();
    const sortable = tracks.map((track, sourceIndex) => { const copy = { ...track }; bySortObject.set(copy, { track, sourceIndex }); return copy; });
    const filtered = filterTracks(sortable, {
      availability: downloadAvailability,
      query: trackQuery,
      ...(parseDurationBound(minDuration) === null ? {} : { minDurationSeconds: parseDurationBound(minDuration)! }),
      ...(parseDurationBound(maxDuration) === null ? {} : { maxDurationSeconds: parseDurationBound(maxDuration)! }),
    });
    return sortTracks(filtered, sort, sortDirection).map(track => bySortObject.get(track)!);
  });
  const currentTrackIndex = $derived(currentAlbumIndex(playingTrack, tracks));
  const visibleTracks = $derived(visibleTrackOccurrences.map(row => row.track));
  const albumTracksComplete = $derived(Boolean(albumPage && albumPage.complete !== false && albumPage.total !== null && albumPage.total !== undefined && tracks.length === albumPage.total && !trackCursor));
  const sortAvailability = $derived(trackSortAvailabilityForSources(
    tracks, ["spotify"], Boolean(trackCursor || (albumPage?.total != null && tracks.length < albumPage.total)),
  ));
  const visibleTopTrackOccurrences = $derived.by(() => {
    const bySortObject = new Map<Track, { track: Track; sourceIndex: number }>();
    const sortable = topTracks.map((track, sourceIndex) => { const copy = { ...track }; bySortObject.set(copy, { track, sourceIndex }); return copy; });
    const filtered = filterTracks(sortable, {
      availability: downloadAvailability,
    query: topTrackQuery,
    ...(parseDurationBound(topTrackMinDuration) === null ? {} : { minDurationSeconds: parseDurationBound(topTrackMinDuration)! }),
    ...(parseDurationBound(topTrackMaxDuration) === null ? {} : { maxDurationSeconds: parseDurationBound(topTrackMaxDuration)! }),
    });
    return sortTracks(filtered, topTrackSort, topTrackSortDirection).map(track => bySortObject.get(track)!);
  });
  const currentTopTrackIndex = $derived(currentAlbumIndex(playingTrack, topTracks));
  const visibleTopTracks = $derived(visibleTopTrackOccurrences.map(row => row.track));
  const topTrackSortAvailability = $derived(trackSortAvailabilityForSources(
    topTracks, ["spotify"], Boolean(topTracksCursor || (topTracksTotal != null && topTracks.length < topTracksTotal)),
  ));
  const visibleAlbums = $derived.by(() => {
    const byId = new Map(albums.map((album) => [album.id, album]));
    const sortRows: Track[] = albums.map((album) => ({
      id: album.id, provider: "spotify", providerId: `spotify:${album.id}`, sourceUrl: album.url,
      title: album.title, artist: album.artists.join(", "), album: album.title,
      releaseDate: album.releaseDate, favorite: false, provenance: null,
    }));
    return sortTracks(filterTracks(sortRows, { query: releaseQuery }), releaseSort, releaseSortDirection)
      .map((track) => byId.get(track.id)!)
      .filter(Boolean);
  });
  const artistArtworkFallback = $derived(searchArtistFallback?.id === artistId ? searchArtistFallback.artworkUrl : null);
  const artistArtworkCandidates = $derived(safeArtworkUrls([
    page?.artist.artworkUrl,
    artistArtworkFallback,
  ]));
  const artistArtworkUrl = $derived(artistArtworkCandidates.find(url => !failedArtistArtwork.includes(url)) ?? null);
  function rejectArtistArtwork(url: string) {
    if (!failedArtistArtwork.includes(url)) failedArtistArtwork = [...failedArtistArtwork, url].slice(-8);
  }
  function formatReleaseDate(value?: string | null, fallback?: string | null) {
    if (!value) return fallback ?? "Release";
    if (/^\d{4}-01-01$/.test(value.trim())) return value.trim().slice(0, 4); // providers pad year-only dates to Jan 1
    const parts = /^(\d{4})(?:-(\d{2})(?:-(\d{2}))?)?/.exec(value.trim());
    if (!parts) return value;
    const year = Number(parts[1]);
    if (!parts[2]) return String(year);
    const month = Number(parts[2]);
    const day = parts[3] ? Number(parts[3]) : 1;
    const date = new Date(Date.UTC(year, month - 1, day));
    if (date.getUTCFullYear() !== year || date.getUTCMonth() !== month - 1 || date.getUTCDate() !== day) return value;
    return new Intl.DateTimeFormat("en", parts[3]
      ? { month: "short", day: "numeric", year: "numeric", timeZone: "UTC" }
      : { month: "long", year: "numeric", timeZone: "UTC" }).format(date);
  }
  let generation = 0;
  async function loadArtist(id: string, cursor: string | null = null, restoreToken?: number) {
    if (restoreToken === undefined) restoreGeneration += 1;
    else if (restoreToken !== restoreGeneration || artistId !== id) return;
    if (!cursor) { seenAlbumCursors = new Set(); failedArtistArtwork = []; }
    providerReads.cancelAll(); const current = ++generation; busy = true; error = "";
    try {
      const result = await providerReads.read("browse_remote_artist", { artistId: id, cursor });
      if (current !== generation || (restoreToken !== undefined && (restoreToken !== restoreGeneration || artistId !== id))) return;
      page = result as ArtistPage;
      const knownAlbums = new Set((cursor ? albums : []).map(album => album.id));
      albums = [...(cursor ? albums : []), ...page.albums.filter(album => {
        if (knownAlbums.has(album.id)) return false;
        knownAlbums.add(album.id);
        return true;
      })];
      const nextCursor = page.nextCursor ?? null;
      if (nextCursor && (nextCursor === cursor || seenAlbumCursors.has(nextCursor))) {
        albumCursor = null;
        error = "Spotify repeated a releases page. Load more has been stopped to prevent duplicate results.";
      } else {
        if (nextCursor) seenAlbumCursors.add(nextCursor);
        albumCursor = nextCursor;
      }
    } catch (cause) { if (current === generation && (restoreToken === undefined || restoreToken === restoreGeneration)) error = String(cause); }
    finally { if (current === generation && (restoreToken === undefined || restoreToken === restoreGeneration)) busy = false; }
  }
  async function loadTopTracks(id: string, cursor: string | null = null, restoreToken?: number) {
    if (restoreToken !== undefined && (restoreToken !== restoreGeneration || artistId !== id)) return;
    if (cursor === null) { topTracks = []; topTracksTotal = null; topTracksCursor = null; seenTopTrackCursors = new Set(); topTracksError = ""; topTracksNotice = ""; }
    topTracksReads.cancelAll();
    const request = ++topTracksRequest;
    const isCurrent = () => request === topTracksRequest && artistId === id && (restoreToken === undefined || restoreToken === restoreGeneration);
    topTracksBusy = true; topTracksError = "";
    try {
      const result = await topTracksReads.read<ArtistTracksPage>("browse_remote_artist_tracks", { artistId: id, cursor });
      if (!isCurrent()) return;
      if (result.provider !== "spotify" || result.artistId !== id || !Array.isArray(result.tracks)) {
        throw new Error("Spotify returned artist tracks for a different artist or provider.");
      }
      topTracks = [...(cursor ? topTracks : []), ...result.tracks];
      topTracksTotal = Number.isSafeInteger(result.total) && (result.total ?? -1) >= 0 ? result.total! : null;
      topTracksLoaded = true;
      const nextCursor = result.nextCursor ?? null;
      if (nextCursor && (nextCursor === cursor || seenTopTrackCursors.has(nextCursor))) {
        topTracksCursor = null;
        topTracksNotice = "Spotify repeated a top-tracks page. Further loading stopped; the collected tracks are kept.";
      } else {
        if (nextCursor) seenTopTrackCursors.add(nextCursor);
        topTracksCursor = nextCursor;
        topTracksNotice = "";
      }
    } catch (cause) {
      if (isCurrent()) {
        topTracksLoaded = true;
        topTracksError = `Spotify top tracks could not be loaded: ${cause instanceof Error ? cause.message : String(cause)}`;
      }
    } finally { if (isCurrent()) topTracksBusy = false; }
  }
  async function openAlbum(album: Album, restoreToken?: number) {
    if (restoreToken === undefined) onAlbumOpening();
    cancelAlbumActions();
    if (restoreToken === undefined) restoreGeneration += 1;
    else if (restoreToken !== restoreGeneration || artistId !== initializedArtistId) return;
    cancelTopTracks();
    seenTrackCursors = new Set();
    providerReads.cancelAll(); const current = ++generation; busy = true; error = ""; albumPage = null; tracks = []; trackCursor = null;
    try {
      const result = await providerReads.read("browse_remote_album_tracks", { albumId: album.id, cursor: null }) as AlbumPage;
      if (current !== generation || (restoreToken !== undefined && (restoreToken !== restoreGeneration || artistId !== initializedArtistId))) return;
      albumPage = result; tracks = appendAlbumTracks([], result.tracks, null);
      const nextCursor = result.nextCursor ?? null;
      if (nextCursor) { seenTrackCursors.add(nextCursor); trackCursor = nextCursor; }
    } catch (cause) { if (current === generation && (restoreToken === undefined || restoreToken === restoreGeneration)) error = String(cause); }
    finally { if (current === generation && (restoreToken === undefined || restoreToken === restoreGeneration)) busy = false; }
  }
  async function moreTracks(restoreToken?: number) {
    if (restoreToken === undefined) restoreGeneration += 1;
    else if (restoreToken !== restoreGeneration || artistId !== initializedArtistId) return;
    if (!albumPage || !trackCursor) return;
    providerReads.cancelAll(); const current = ++generation;
    const albumId = albumPage.album.id;
    const cursor = trackCursor;
    busy = true; error = "";
    try {
      const result = await providerReads.read("browse_remote_album_tracks", { albumId, cursor }) as AlbumPage;
      if (current !== generation || albumPage?.album.id !== albumId || (restoreToken !== undefined && (restoreToken !== restoreGeneration || artistId !== initializedArtistId))) return;
      tracks = appendAlbumTracks(tracks, result.tracks, cursor);
      const nextCursor = result.nextCursor ?? null;
      if (nextCursor && (nextCursor === cursor || seenTrackCursors.has(nextCursor))) {
        trackCursor = null;
        error = "Spotify repeated a tracks page. Load more has been stopped to prevent duplicate results.";
      } else {
        if (nextCursor) seenTrackCursors.add(nextCursor);
        trackCursor = nextCursor;
      }
    } catch (cause) { if (current === generation && (restoreToken === undefined || restoreToken === restoreGeneration)) error = String(cause); }
    finally { if (current === generation && (restoreToken === undefined || restoreToken === restoreGeneration)) busy = false; }
  }
  function invalidateLibrarySave() { librarySaveGeneration += 1; librarySaveStatus = null; }
  function cancelAlbumActions() {
    invalidateLibrarySave();
    clearInlineAlbum();
    detailAlbumMenu = null;
    albumQueueGeneration++;
    albumQueueStatus = null;
    albumActionReads.cancelAll();
  }
  async function saveLoadedAlbumTracks() {
    const currentAlbum = albumPage;
    if (!currentAlbum || !tracks.length || !onSaveToLibrary || librarySaveStatus?.kind === "saving") return;
    const request = ++librarySaveGeneration;
    const albumId = currentAlbum.album.id;
    const savedTracks = [...tracks];
    const complete = albumTracksComplete;
    librarySaveStatus = { albumId, kind: "saving", text: complete ? "Saving album…" : "Saving loaded tracks…" };
    try {
      await onSaveToLibrary(savedTracks);
      if (request !== librarySaveGeneration || albumPage?.album.id !== albumId) return;
      librarySaveStatus = { albumId, kind: "success", text: complete ? `Saved album (${savedTracks.length} tracks) to your library.` : `Saved ${savedTracks.length} loaded tracks to your library.` };
    } catch (cause) {
      if (request !== librarySaveGeneration || albumPage?.album.id !== albumId) return;
      librarySaveStatus = { albumId, kind: "error", text: `Could not save tracks to your library: ${cause instanceof Error ? cause.message : String(cause)}` };
    }
  }

  async function saveCompleteAlbum() {
    const currentAlbum = albumPage;
    if (!currentAlbum || !onSaveCompleteAlbum || librarySaveStatus?.kind === "saving") return;
    const request = ++librarySaveGeneration;
    const albumId = currentAlbum.album.id;
    const isCurrent = () => request === librarySaveGeneration && albumPage?.album.id === albumId;
    librarySaveStatus = { albumId, kind: "saving", text: "Loading complete album…" };
    try {
      // Fetch into a private snapshot so filters, browsing, and partial UI pages
      // cannot change the set committed by this save.
      const collected = await resolveCompleteAlbum(albumId, isCurrent);
      if (!collected || !isCurrent()) return;
      const expected = collected.length;
      const album = currentAlbum.album;
      const entry: LibraryEntity = { id: '', kind: 'album', name: album.title, artist: album.artists.join(', '), provider: 'spotify', providerId: album.id, sourceUrl: album.url, artworkUrl: album.artworkUrl, releaseDate: album.releaseDate, totalTracks: expected, explicitlySaved: false, trackCount: 0, albumCount: 0 };
      await onSaveCompleteAlbum(entry, collected, expected);
      if (request === librarySaveGeneration && albumPage?.album.id === albumId) librarySaveStatus = { albumId, kind: "success", text: "Album saved to Library." };
    } catch (cause) {
      if (request === librarySaveGeneration && albumPage?.album.id === albumId) librarySaveStatus = { albumId, kind: "error", text: cause instanceof Error ? cause.message : String(cause) };
    }
  }

  async function resolveCompleteAlbum(albumId: string, isCurrent: () => boolean, reads = albumActionReads): Promise<Track[] | null> {
    let collected: Track[] = [];
    let cursor: string | null = null;
    const seen = new Set<string>();
    let expected: number | null = null;
    do {
      const result: AlbumPage = await reads.read<AlbumPage>("browse_remote_album_tracks", { albumId, cursor });
      if (!isCurrent()) return null;
      if (result.album.id !== albumId || result.complete === false || result.total == null || (expected !== null && expected !== result.total)) {
        throw new Error("The album tracklist is incomplete. Retry loading the album.");
      }
      expected = result.total;
      const before = collected.length;
      collected = appendAlbumTracks(collected, result.tracks, cursor);
      cursor = result.nextCursor ?? null;
      if (collected.length > 10_000 || (cursor && (seen.has(cursor) || collected.length === before))) {
        throw new Error("The album returned a repeated or invalid tracks page.");
      }
      if (cursor) seen.add(cursor);
    } while (cursor);
    if (!collected.length || expected !== collected.length) {
      throw new Error("The complete album tracklist is unavailable. Retry loading the album.");
    }
    return collected;
  }

  function setDiscographyLayout(layout: DiscographyLayout) {
    discographyLayout = layout;
    saveDiscographyLayout(layout);
  }

  function clearInlineAlbum() {
    inlineAlbumRequest++;
    inlineAlbum = null;
    inlineAlbumReads.cancelAll();
  }

  const loadedOwnershipAlbums = $state<Record<string, Track[]>>({});
  const ownership = albumOwnershipCounts(() => [
    ...albums.flatMap(album => loadedOwnershipAlbums[album.id] ? [{ key: album.id, tracks: loadedOwnershipAlbums[album.id], total: album.totalTracks }] : []),
    ...(albumPage && !loadedOwnershipAlbums[albumPage.album.id]
      ? [{ key: albumPage.album.id, tracks, total: albumPage.album.totalTracks, partial: !albumTracksComplete }] : []),
  ], 150);

  async function showInlineAlbum(album: Album) {
    clearInlineAlbum();
    const request = inlineAlbumRequest;
    const owner = artistId;
    const isCurrent = () => request === inlineAlbumRequest && artistId === owner;
    inlineAlbum = { id: album.id, tracks: [], loading: true, error: "" };
    try {
      const rows = await resolveCompleteAlbum(album.id, isCurrent, inlineAlbumReads);
      if (isCurrent() && rows) {
        inlineAlbum = { id: album.id, tracks: rows, loading: false, error: "" };
        loadedOwnershipAlbums[album.id] = rows;
      }
    } catch (cause) {
      if (isCurrent()) inlineAlbum = { id: album.id, tracks: [], loading: false, error: cause instanceof Error ? cause.message : String(cause) };
    }
  }

  function toggleInlineAlbum(album: Album) {
    if (inlineAlbum?.id === album.id) clearInlineAlbum();
    else void showInlineAlbum(album);
  }

  async function runAlbumAction(album: Album, action: AlbumAction) {
    if (albumQueueStatus?.loading || (action === "queue" && !onQueueSelected)
      || (action === "download" && !onDownloadAlbum) || (action === "playlist" && !onAddAlbumToPlaylist)) return;
    const request = ++albumQueueGeneration;
    const owner = artistId;
    const isCurrent = () => request === albumQueueGeneration && artistId === owner;
    albumQueueStatus = { albumId: album.id, action, loading: true, text: `Loading tracks for ${album.title}…` };
    try {
      const loadedDetail = albumPage?.album.id === album.id && albumTracksComplete && tracks.length ? tracks : null;
      const loadedInline = inlineAlbum?.id === album.id && inlineAlbum.tracks.length ? inlineAlbum.tracks : null;
      const collected = loadedDetail ?? loadedInline ?? await resolveCompleteAlbum(album.id, isCurrent);
      if (!collected || !isCurrent()) return;
      if (!collected.length) throw new Error("This album has no playable tracks.");
      loadedOwnershipAlbums[album.id] = collected;
      if (action === "play") onPlay(collected[0], collected, 0);
      else if (action === "shuffle") {
        const order = [...collected];
        for (let i = order.length - 1; i > 0; i--) { const j = Math.floor(Math.random() * (i + 1)); [order[i], order[j]] = [order[j]!, order[i]!]; }
        onPlay(order[0]!, order, 0);
      }
      else if (action === "playlist") await onAddAlbumToPlaylist?.(collected, album.title);
      else if (action === "queue") await onQueueSelected?.(collected);
      else await onDownloadAlbum?.(collected);
      if (isCurrent()) albumQueueStatus = null;
    } catch (cause) {
      if (isCurrent()) albumQueueStatus = { albumId: album.id, action, loading: false, text: `Could not load ${album.title}. ${cause instanceof Error ? cause.message : String(cause)}` };
    }
  }

  function appendAlbumTracks(existing: Track[], incoming: Track[], cursor: string | null) {
    const numericOffset = cursor !== null && /^\d+$/.test(cursor) ? Number(cursor) : null;
    const positioned = (track: Track, fallback: number | null): Track => {
      const provenance = track.provenance && typeof track.provenance === "object"
        ? track.provenance as Record<string, unknown>
        : {};
      const serverPosition = provenance.positionScope === "album" && typeof provenance.position === "number"
        && Number.isSafeInteger(provenance.position) && provenance.position > 0
        ? provenance.position - 1
        : null;
      const position = serverPosition ?? fallback;
      return position === null ? track : {
        ...track,
        provenance: { ...provenance, albumPosition: position },
      };
    };
    const seen = new Set(existing.flatMap(track => {
      const entryId = remoteEntryId(track);
      const position = albumPosition(track);
      return entryId ? [`entry:${entryId}`] : position === null ? [] : [`position:${position}`];
    }));
    const additions: Track[] = [];
    incoming.forEach((rawTrack, index) => {
      const fallbackPosition = numericOffset !== null && Number.isSafeInteger(numericOffset + index)
        ? numericOffset + index
        : null;
      const track = positioned(rawTrack, fallbackPosition);
      const entryId = remoteEntryId(track);
      // Older provider bridges did not include an occurrence key. Use a validated numeric
      // offset when available; with opaque cursors, append safely rather than collapsing tracks.
      const occurrenceKey = entryId ? `entry:${entryId}`
        : fallbackPosition === null ? null : `position:${fallbackPosition}`;
      if (occurrenceKey && seen.has(occurrenceKey)) return;
      if (occurrenceKey) seen.add(occurrenceKey);
      additions.push(track);
    });
    const collected = [...existing, ...additions];
    if (!collected.some(track => albumPosition(track) !== null)) return collected;
    return collected.map((track, index) => ({ track, index, position: albumPosition(track) }))
      .sort((a, b) => a.position === null ? (b.position === null ? a.index - b.index : 1)
        : b.position === null ? -1 : a.position - b.position || a.index - b.index)
      .map(({ track }) => track);
  }
  function remoteEntryId(track: Track): string | null {
    const provenance = track.provenance && typeof track.provenance === "object"
      ? track.provenance as Record<string, unknown>
      : {};
    return typeof provenance.remoteEntryId === "string" && provenance.remoteEntryId.trim()
      ? provenance.remoteEntryId
      : null;
  }
  function browseCurrentArtistOnMusicBrainz() {
    const name = page?.artist.name;
    if (name && onBrowseArtistProvider) void onBrowseArtistProvider(name, "musicbrainz");
  }
  function openAlbumArtist(name: string) {
    const key = name.normalize("NFKC").trim().toLocaleLowerCase();
    const creditedTrack = tracks.find(track => track.artist.normalize("NFKC").trim().toLocaleLowerCase() === key);
    if (creditedTrack && onArtist) onArtist(creditedTrack);
    else void onBrowseArtistProvider?.(name, "spotify");
  }
  function albumPosition(track: Track): number | null {
    const provenance = track.provenance && typeof track.provenance === "object"
      ? track.provenance as Record<string, unknown>
      : {};
    const position = provenance.albumPosition;
    return typeof position === "number" && Number.isSafeInteger(position) && position >= 0 ? position : null;
  }
  let initializedAlbumTarget: string | null = null;
  $effect(() => {
    const id = artistId, snapshotKey = navigationSnapshotKey, albumTarget = initialAlbumId;
    untrack(() => { if (id && (id !== initializedArtistId || snapshotKey !== initializedSnapshotKey || albumTarget !== initializedAlbumTarget)) void restoreArtist(id, snapshotKey); });
  });
  onMount(() => () => onScroll(scrollElement?.scrollTop ?? scrollTop));
  onDestroy(() => {
    if (initializedArtistId && accountScope) saveArtistSnapshot(initializedArtistId);
    generation++; restoreGeneration++; providerReads.cancelAll(); cancelTopTracks(); cancelAlbumActions();
  });

  function saveArtistSnapshot(id: string, key = initializedAlbumTarget ? `album:${id}` : `artist:${id}`) {
    const snapshot: ArtistSnapshot = { page, albums, albumPage, albumId: albumPage?.album.id ?? null, tracks, albumCursor, trackCursor, seenAlbumCursors: [...seenAlbumCursors], seenTrackCursors: [...seenTrackCursors], topTracks, topTracksCursor, topTracksTotal, seenTopTrackCursors: [...seenTopTrackCursors], topTracksLoaded, topTrackSort, topTrackSortDirection, topTrackQuery, topTrackMinDuration, topTrackMaxDuration, loadedTopTrackCount: topTracks.length, sort, sortDirection, releaseSort, releaseSortDirection, releaseQuery, minDuration, maxDuration, scroll: scrollElement?.scrollTop ?? scrollTop, loadedAlbumCount: albums.length, loadedTrackCount: tracks.length, needsRefetch: false };
    if (accountScope) providerNavigationSnapshots.put({ kind: "spotify-artist", key, accountScope, snapshot, rows: albums.length + tracks.length + topTracks.length, stripRows: value => ({ ...value, page: null, albums: [], albumPage: null, tracks: [], albumCursor: null, trackCursor: null, seenAlbumCursors: [], seenTrackCursors: [], topTracks: [], topTracksCursor: null, seenTopTrackCursors: [], topTracksLoaded: false, needsRefetch: true }) });
  }

  export function captureNavigationSnapshot(key: string): string {
    saveArtistSnapshot(initializedArtistId || artistId, key);
    return key;
  }

  export async function restoreNavigationSnapshot(key: string) { await restoreArtist(artistId, key); }

  export function getOpenAlbumTitle(): string | null {
    return albumPage?.album.title ?? null;
  }

  let restoring = $state(false);
  let restoreRun = 0;
  async function restoreArtist(id: string, snapshotKey: string | null = null) {
    const run = ++restoreRun;
    restoring = true;
    try { await restoreArtistPages(id, snapshotKey); }
    finally { if (run === restoreRun) restoring = false; }
  }

  async function restoreArtistPages(id: string, snapshotKey: string | null) {
    cancelAlbumActions();
    if (initializedArtistId) saveArtistSnapshot(initializedArtistId);
    const albumTarget = initialAlbumId;
    initializedArtistId = id; initializedSnapshotKey = snapshotKey; initializedAlbumTarget = albumTarget;
    const request = ++restoreGeneration;
    const isCurrent = () => request === restoreGeneration && artistId === id && initialAlbumId === albumTarget && initializedArtistId === id && initializedSnapshotKey === snapshotKey;
    providerReads.cancelAll(); generation++; cancelTopTracks();
    const scope = await providerAccountScope(call, "spotify");
    if (!isCurrent()) return;
    accountScope = scope;
    const saved = providerNavigationSnapshots.get<ArtistSnapshot>("spotify-artist", snapshotKey ?? (albumTarget ? `album:${id}` : `artist:${id}`), accountScope);
    if (initialAlbumId && id === initialAlbumId) {
      page = null; albums = []; topTracks = []; topTracksCursor = null; topTracksTotal = null; topTracksLoaded = false;
      if (saved && !saved.needsRefetch && saved.albumPage?.album.id === initialAlbumId) {
        sort = saved.sort; sortDirection = saved.sortDirection; minDuration = saved.minDuration; maxDuration = saved.maxDuration; scrollTop = saved.scroll;
        albumPage = saved.albumPage; tracks = saved.tracks; trackCursor = saved.trackCursor; seenTrackCursors = new Set(saved.seenTrackCursors);
      } else {
        albumPage = null; tracks = []; trackCursor = null; seenTrackCursors = new Set();
        await openAlbum({ id: initialAlbumId, title: "", url: `https://open.spotify.com/album/${initialAlbumId}`, artists: [] }, request);
      }
      if (!isCurrent()) return;
      await tick(); if (isCurrent() && scrollElement) scrollElement.scrollTop = scrollTop;
      return;
    }
    if (saved && isCurrent()) {
      sort = saved.sort; sortDirection = saved.sortDirection; releaseSort = saved.releaseSort ?? "sourceOrder"; releaseSortDirection = saved.releaseSortDirection ?? "asc"; releaseQuery = saved.releaseQuery ?? ""; minDuration = saved.minDuration; maxDuration = saved.maxDuration; scrollTop = saved.scroll;
      topTracks = saved.topTracks ?? []; topTracksCursor = saved.topTracksCursor ?? null; topTracksTotal = saved.topTracksTotal ?? null; seenTopTrackCursors = new Set(saved.seenTopTrackCursors ?? []); topTracksLoaded = saved.topTracksLoaded ?? false; topTrackSort = saved.topTrackSort ?? "sourceOrder"; topTrackSortDirection = saved.topTrackSortDirection ?? "asc"; topTrackQuery = saved.topTrackQuery ?? ""; topTrackMinDuration = saved.topTrackMinDuration ?? ""; topTrackMaxDuration = saved.topTrackMaxDuration ?? "";
      page = saved.page; albums = saved.albums; albumPage = saved.albumPage; tracks = saved.tracks; albumCursor = saved.albumCursor; trackCursor = saved.trackCursor;
      seenAlbumCursors = new Set(saved.seenAlbumCursors); seenTrackCursors = new Set(saved.seenTrackCursors);
      if (saved.needsRefetch || !page || (!albums.length && saved.loadedAlbumCount > 0)) {
        albums = []; albumPage = null; tracks = []; albumCursor = null;
        await loadArtist(id, null, request);
        if (!isCurrent()) return;
        topTracksLoaded = false; topTracks = []; topTracksCursor = null; seenTopTrackCursors = new Set();
      }
      if (!topTracksLoaded) await loadTopTracks(id, null, request);
      if (!isCurrent()) return;
      const savedTopTrackCount = Math.min(saved.loadedTopTrackCount ?? 0, MAX_RESTORED_TOP_TRACKS);
      const started = Date.now();
      while (isCurrent() && topTracks.length < savedTopTrackCount && topTracksCursor && Date.now() - started < 15_000) {
        const before = topTracks.length; await loadTopTracks(id, topTracksCursor, request); if (!isCurrent() || topTracks.length <= before) break;
      }
      while (isCurrent() && albums.length < saved.loadedAlbumCount && albumCursor && albums.length < 5000 && Date.now() - started < 15_000) {
        const before = albums.length; await loadArtist(id, albumCursor, request); if (!isCurrent() || albums.length <= before) break;
      }
      if (saved.albumId && (saved.albumPage || saved.loadedTrackCount > 0) && (!albumPage || tracks.length < saved.loadedTrackCount)) {
        const album = albums.find(item => item.id === saved.albumId) ?? (saved.albumPage?.album.id === saved.albumId ? saved.albumPage.album : undefined);
        if (album) {
          if (!isCurrent()) return;
          await openAlbum(album, request);
          if (!isCurrent()) return;
          while (isCurrent() && tracks.length < saved.loadedTrackCount && trackCursor && tracks.length < 5000 && Date.now() - started < 15_000) {
            const before = tracks.length; await moreTracks(request); if (!isCurrent() || tracks.length <= before) break;
          }
        }
      }
      if (!isCurrent()) return;
      await tick();
      if (!isCurrent()) return;
      requestAnimationFrame(() => { if (isCurrent() && scrollElement) scrollElement.scrollTop = scrollTop; });
      return;
    }
    page = null; albums = []; albumPage = null; tracks = []; albumCursor = null; trackCursor = null; seenAlbumCursors = new Set(); seenTrackCursors = new Set(); topTracks = []; topTracksCursor = null; topTracksTotal = null; seenTopTrackCursors = new Set(); topTracksLoaded = false; topTracksError = ""; topTracksNotice = "";
    releaseQuery = "";
    if (scrollElement) scrollElement.scrollTop = initialScroll;
    await loadArtist(id, null, request);
    if (isCurrent() && page) await loadTopTracks(id, null, request);
  }
  function cancelTopTracks() { topTracksRequest += 1; topTracksReads.cancelAll(); topTracksBusy = false; }
  function cancelRestore() { restoreGeneration += 1; generation += 1; providerReads.cancelAll(); busy = false; }
</script>

<section class="spotify-artist" class:album-view={Boolean(albumPage)} aria-label={initialAlbumId || albumPage ? "Spotify album" : "Spotify artist"} bind:this={scrollElement} onscroll={(event) => { scrollTop = (event.currentTarget as HTMLElement).scrollTop; onScroll(scrollTop); }}>
  {#if !albumPage}{@render mobilePrelude?.()}{/if}
  {#if error}<p class="error" role="alert">{error}</p>{/if}
  {#if albumPage && albumQueueStatus}<p class={albumQueueStatus.loading ? "notice" : "notice error"} role={albumQueueStatus.loading ? "status" : "alert"}>{albumQueueStatus.text}</p>{/if}
  {#if albumPage}
    <ArtistBanner class="hero album-hero" heading="h1" name={albumPage.album.title} artworkUrl={albumPage.album.artworkUrl}>
      {#snippet details()}
        {@const artists = albumPage?.album.artists ?? []}
        {@const meta = [formatReleaseDate(albumPage?.album.releaseDate, ""), (albumPage?.total ?? tracks.length) ? `${albumPage?.total ?? tracks.length} ${(albumPage?.total ?? tracks.length) === 1 ? "track" : "tracks"}` : "", ownership.label(albumPage?.album.id ?? "")].filter(Boolean)}
        {#if artists.length}<p class="album-artists">{#each artists as artist, index}{#if index > 0}{", "}{/if}{#if onArtist || onBrowseArtistProvider}<button class="album-artist-link" type="button" onclick={() => openAlbumArtist(artist)}>{artist}</button>{:else}{artist}{/if}{/each}</p>{/if}
        {#if meta.length}<p class="album-meta-line">{meta.join(" · ")}</p>{/if}
      {/snippet}
      {#snippet actions()}
        {#if albumPage}
          {@const album = albumPage.album}
          {@const saving = librarySaveStatus?.kind === "saving"}
          {@const saved = librarySaveStatus?.albumId === album.id && librarySaveStatus.kind === "success"}
          {@const canSave = Boolean(onSaveCompleteAlbum || (onSaveToLibrary && tracks.length))}
          <CollectionActions class="album-header-actions" name={album.title} disabled={albumQueueStatus?.loading} busy={albumQueueStatus?.loading} onPlay={() => void runAlbumAction(album, "play")} onShuffle={() => void runAlbumAction(album, "shuffle")}>
            {#if canSave}<button type="button" class="collection-save" aria-label={saved ? "Saved to library" : !onSaveCompleteAlbum && !albumTracksComplete ? "Save loaded tracks to library" : "Save album to library"} aria-pressed={saved} title={saved ? "Saved to library" : !onSaveCompleteAlbum && !albumTracksComplete ? "Save loaded tracks" : "Save to library"} disabled={saving} onclick={() => void (onSaveCompleteAlbum ? saveCompleteAlbum() : saveLoadedAlbumTracks())}><MenuIcon name="heart" /></button>{/if}
            <button type="button" class="collection-more" aria-label="More album actions" aria-haspopup="dialog" onclick={event => {
              event.currentTarget.focus();
              detailAlbumMenu = { album, anchor: event.currentTarget.getBoundingClientRect() };
            }}><MenuIcon name="more" /></button>
          </CollectionActions>
        {/if}
      {/snippet}
    </ArtistBanner>
    <h2 class="album-tracks-title">Tracks <span>{visibleTracks.length}</span></h2>
    {#snippet albumTrackOptions()}
      <select aria-label="Sort tracks" bind:value={sort} onchange={cancelRestore}><option value="sourceOrder">Track number</option><option value="title" disabled={!sortAvailability.title}>{trackSortOptionLabelForSources(sortAvailability, "title", "Title", ["spotify"])}</option><option value="artist" disabled={!sortAvailability.artist}>{trackSortOptionLabelForSources(sortAvailability, "artist", "Artist", ["spotify"])}</option><option value="duration" disabled={!sortAvailability.duration}>{trackSortOptionLabelForSources(sortAvailability, "duration", "Duration", ["spotify"])}</option><option value="album" disabled={!sortAvailability.album}>{trackSortOptionLabelForSources(sortAvailability, "album", "Album", ["spotify"])}</option><option value="releaseDate" disabled={!sortAvailability.releaseDate}>{trackSortOptionLabelForSources(sortAvailability, "releaseDate", "Release date", ["spotify"])}</option><option value="dateAdded" disabled={!sortAvailability.dateAdded}>{trackSortOptionLabelForSources(sortAvailability, "dateAdded", "Date added", ["spotify"])}</option><option value="bpm" disabled={!sortAvailability.bpm}>{trackSortOptionLabelForSources(sortAvailability, "bpm", "BPM", ["spotify"])}</option><option value="key" disabled={!sortAvailability.key}>{trackSortOptionLabelForSources(sortAvailability, "key", "Key", ["spotify"])}</option><option value="plays" disabled={!sortAvailability.plays}>{trackSortOptionLabelForSources(sortAvailability, "plays", "Plays", ["spotify"])}</option><option value="views" disabled={!sortAvailability.views}>{trackSortOptionLabelForSources(sortAvailability, "views", "Views", ["spotify"])}</option></select>
      <TrackDurationFilter expanded showClear={false} bind:minDuration={minDuration} bind:maxDuration={maxDuration} minLabel="Minimum track duration" maxLabel="Maximum track duration" onchange={cancelRestore} extraFiltersActive={downloadAvailability !== "all" || sortDirection !== "asc"}>
        {#snippet extraFilters()}
          <label>Direction<select aria-label="Sort direction" bind:value={sortDirection} onchange={cancelRestore}><option value="asc">Ascending</option><option value="desc">Descending</option></select></label>
          <TrackDownloadFilter bind:value={downloadAvailability} />
        {/snippet}
      </TrackDurationFilter>
    {/snippet}
    <div class="track-controls sticky-toolbar compact-track-filter-bar">
      <ListHeader dock bind:value={trackQuery} ariaLabel="Filter album tracks" listName={albumPage.album.title || "this album"} options={albumTrackOptions} trailing={mobileListActions}
      activeCount={Number(downloadAvailability !== "all") + Number(parseDurationBound(minDuration) !== null || parseDurationBound(maxDuration) !== null)}
      onClear={() => { downloadAvailability = "all"; minDuration = ""; maxDuration = ""; cancelRestore(); }} />
    </div>
    {#if trackCursor}<p class="collection-scope">{tracks.length}{albumPage.total != null ? ` of ${albumPage.total}` : ""} tracks loaded. Load more to include additional tracks.</p>{/if}
    {#if librarySaveStatus?.albumId === albumPage.album.id}<p class={librarySaveStatus.kind === "error" ? "error" : "notice"} role={librarySaveStatus.kind === "error" ? "alert" : "status"}>{librarySaveStatus.text}</p>{/if}
    <TrackList {showProviderCounts} showLibraryStatus libraryMembership={ownership.ids(albumPage.album.id)} presentation="playlist" position={(_track, index) => (visibleTrackOccurrences[index]?.sourceIndex ?? index) + 1} tracks={visibleTracks} isCurrentRow={playingTrack ? (_, index) => visibleTrackOccurrences[index]?.sourceIndex === currentTrackIndex : undefined} selectionContext={`album:${artistId}:${albumPage.album.id}`} selectionKeys={visibleTrackOccurrences.map(row => String(row.sourceIndex))} selectionTracks={tracks} selectionTrackKeys={tracks.map((_, index) => String(index))} listLabel={`${albumPage.album.title} tracks`} onPlay={(track, list, index) => onPlay(track, list, index)} onDownload={onDownload} onFavorite={onFavorite} onNext={onNext} onQueue={onQueue} onPlaylist={onPlaylist} onArtist={onArtist} onAlbum={onTrackAlbum} onContext={onContext} {onAddSelectedToPlaylist} {onQueueSelected} {playingTrack} {bufferingTrack} {playingTrackId} {bufferingTrackId} {paused} />
    {#if trackCursor}<button use:autoPage={{key:`${trackCursor}:${tracks.length}`,enabled:!busy && !restoring && !error,onMore:() => moreTracks()}} disabled={busy} onclick={() => { cancelRestore(); void moreTracks(); }}>Load more tracks</button>{/if}
  {:else if page}
    <ArtistBanner class="hero" heading="h1" name={page.artist.name} label="Spotify artist" artworkUrl={artistArtworkUrl} onArtworkError={rejectArtistArtwork}>
      {#snippet details()}{#if page?.artist.genres.length}<p class="artist-genres">{page.artist.genres.join(" · ")}</p>{/if}{/snippet}
      {#snippet actions()}
        {#if page}
          <SaveArtistButton name={page.artist.name} provider="spotify" providerId={page.artist.id} sourceUrl={page.artist.url} artworkUrl={artistArtworkUrl} />
          {#if onBrowseArtistProvider}<button class="browse-provider" type="button" aria-label={`Find ${page.artist.name} on MusicBrainz`} onclick={browseCurrentArtistOnMusicBrainz}>Find on MusicBrainz</button>{/if}
          <SourceActionMenu title={page.artist.name} url={page.artist.url} sourceLabel="Open in Spotify" {onShowMergedArtist} />
        {/if}
      {/snippet}
    </ArtistBanner>
    <section class="top-tracks" aria-labelledby="spotify-top-tracks-title">
      <h2 id="spotify-top-tracks-title">Top tracks {#if topTracksTotal != null}<span>{topTracksTotal}</span>{/if}</h2>
      {#if topTracks.length}
        {#snippet topTrackOptions()}
          <select aria-label="Sort top tracks" bind:value={topTrackSort}><option value="sourceOrder">Provider order</option><option value="title" disabled={!topTrackSortAvailability.title}>{trackSortOptionLabelForSources(topTrackSortAvailability, "title", "Title", ["spotify"])}</option><option value="artist" disabled={!topTrackSortAvailability.artist}>{trackSortOptionLabelForSources(topTrackSortAvailability, "artist", "Artist", ["spotify"])}</option><option value="album" disabled={!topTrackSortAvailability.album}>{trackSortOptionLabelForSources(topTrackSortAvailability, "album", "Album", ["spotify"])}</option><option value="duration" disabled={!topTrackSortAvailability.duration}>{trackSortOptionLabelForSources(topTrackSortAvailability, "duration", "Duration", ["spotify"])}</option><option value="releaseDate" disabled={!topTrackSortAvailability.releaseDate}>{trackSortOptionLabelForSources(topTrackSortAvailability, "releaseDate", "Release date", ["spotify"])}</option><option value="dateAdded" disabled={!topTrackSortAvailability.dateAdded}>{trackSortOptionLabelForSources(topTrackSortAvailability, "dateAdded", "Date added", ["spotify"])}</option><option value="bpm" disabled={!topTrackSortAvailability.bpm}>{trackSortOptionLabelForSources(topTrackSortAvailability, "bpm", "BPM", ["spotify"])}</option><option value="key" disabled={!topTrackSortAvailability.key}>{trackSortOptionLabelForSources(topTrackSortAvailability, "key", "Key", ["spotify"])}</option><option value="plays" disabled={!topTrackSortAvailability.plays}>{trackSortOptionLabelForSources(topTrackSortAvailability, "plays", "Plays", ["spotify"])}</option><option value="views" disabled={!topTrackSortAvailability.views}>{trackSortOptionLabelForSources(topTrackSortAvailability, "views", "Views", ["spotify"])}</option></select>
          <select aria-label="Top tracks sort direction" bind:value={topTrackSortDirection}><option value="asc">Ascending</option><option value="desc">Descending</option></select>
          <TrackDurationFilter expanded showClear={false} bind:minDuration={topTrackMinDuration} bind:maxDuration={topTrackMaxDuration} minLabel="Minimum top track duration" maxLabel="Maximum top track duration" /><TrackDownloadFilter bind:value={downloadAvailability} />
        {/snippet}
        <div class="track-controls sticky-toolbar artist-search-toolbar" aria-label="Top tracks controls">
          <ListHeader dock bind:value={topTrackQuery} ariaLabel="Filter top tracks" listName="top tracks" options={topTrackOptions}
      activeCount={Number(downloadAvailability !== "all") + Number(parseDurationBound(topTrackMinDuration) !== null || parseDurationBound(topTrackMaxDuration) !== null)}
      onClear={() => { downloadAvailability = "all"; topTrackMinDuration = ""; topTrackMaxDuration = ""; cancelRestore(); }} />
        </div>
        <p class="artist-results-count">{visibleTopTracks.length} matching · {topTracks.length} loaded{topTracksTotal != null ? ` of ${topTracksTotal}` : ""}</p>
        <TrackList {showProviderCounts} showLibraryStatus presentation="playlist" tracks={visibleTopTracks} isCurrentRow={playingTrack ? (_, index) => visibleTopTrackOccurrences[index]?.sourceIndex === currentTopTrackIndex : undefined} selectionContext={`artist-top:${artistId}`} selectionKeys={visibleTopTrackOccurrences.map(row => String(row.sourceIndex))} selectionTracks={topTracks} selectionTrackKeys={topTracks.map((_, index) => String(index))} listLabel={`${page.artist.name} top tracks`} onPlay={onPlay} onDownload={onDownload} onFavorite={onFavorite} onNext={onNext} onQueue={onQueue} onPlaylist={onPlaylist} onArtist={onArtist} onAlbum={onTrackAlbum} onContext={onContext} {onAddSelectedToPlaylist} {onQueueSelected} {playingTrack} {bufferingTrack} {playingTrackId} {bufferingTrackId} {paused} />
      {:else if topTracksBusy}<p class="notice" role="status">Loading Spotify top tracks…</p>
      {:else if topTracksError}<p class="notice error" role="alert">{topTracksError}</p>
      {:else}<p class="notice" role="status">{page.topTracksUnavailable || "No top tracks are available for this artist."}</p>{/if}
      {#if topTracksError && topTracks.length}<p class="notice error" role="alert">{topTracksError}</p>{/if}
      {#if topTracksNotice}<p class="notice" role="status">{topTracksNotice}</p>{/if}
      {#if topTracksError}<button disabled={topTracksBusy} onclick={() => void loadTopTracks(artistId, topTracksCursor)}>Retry top tracks</button>{/if}
      {#if topTracksCursor}<button use:autoPage={{key:`${artistId}:${topTracks.length}`,enabled:!restoring && !topTracksBusy && !topTracksError,onMore:()=>loadTopTracks(artistId, topTracksCursor)}} disabled={topTracksBusy} onclick={() => void loadTopTracks(artistId, topTracksCursor)}>Load more top tracks</button>{/if}
    </section>
    <h2>Releases {#if page.totalAlbums != null}<span>{page.totalAlbums}</span>{/if}</h2>
    {#snippet releaseOptions()}
      {#if onShowSharedDiscography}<button type="button" aria-label="Shared discography" aria-pressed="false" onclick={onShowSharedDiscography}>Shared discography · Off</button>{/if}
      <label>Sort releases<select aria-label="Sort releases" bind:value={releaseSort} onchange={cancelRestore}><option value="sourceOrder">Provider order</option><option value="releaseDate">Release date</option><option value="title">Title</option></select></label>
      <label>Direction<select aria-label="Release sort direction" bind:value={releaseSortDirection} onchange={cancelRestore}><option value="asc">Ascending</option><option value="desc">Descending</option></select></label>
      <ListGridToggle value={discographyLayout} itemLabel="albums" groupLabel="Discography layout" onchange={setDiscographyLayout} />
    {/snippet}
    <div class="release-controls sticky-toolbar artist-search-toolbar" aria-label="Discography filters">
      <ListHeader dock bind:value={releaseQuery} ariaLabel="Search discography" listName="releases" options={releaseOptions} />
    </div>
    <p class="artist-results-count">{albums.length} loaded releases</p>
    <div class="albums" class:discography-grid={discographyLayout === "grid"}>
      {#each visibleAlbums as album (album.id)}
        {@const disclosure = inlineAlbum?.id === album.id ? inlineAlbum : null}
        {@const action = albumQueueStatus?.albumId === album.id ? albumQueueStatus : null}
        <CompactAlbumCard class="album-card" title={album.title} artist={album.artists.join(", ") || page.artist.name}
          actions={{
            play: () => void runAlbumAction(album, "play"),
            queue: onQueueSelected ? { run: () => void runAlbumAction(album, "queue"), disabled: Boolean(albumQueueStatus?.loading) } : undefined,
            playlist: onAddAlbumToPlaylist ? { run: () => void runAlbumAction(album, "playlist"), disabled: Boolean(albumQueueStatus?.loading) } : undefined,
            open: () => { cancelRestore(); void openAlbum(album); },
            checkOwnership: !ownership.label(album.id) && !loadedOwnershipAlbums[album.id] ? () => void showInlineAlbum(album) : undefined,
            source: () => { window.open(album.url, "_blank", "noopener,noreferrer"); },
            download: onDownloadAlbum ? { run: () => void runAlbumAction(album, "download"), disabled: Boolean(albumQueueStatus?.loading) } : undefined,
            soulseek: onSearchAlbumSoulseek ? () => onSearchAlbumSoulseek?.(album.title, album.artists.join(" ")) : undefined,
            searchYouTube: onSearchAlbumYouTube ? () => onSearchAlbumYouTube?.(album.title, album.artists) : undefined,
          }}
          layout={discographyLayout} artwork={[album.artworkUrl]} expanded={Boolean(disclosure)} loading={Boolean(disclosure?.loading || action?.loading)}
          playDisabled={Boolean(albumQueueStatus?.loading)} onPlay={() => void runAlbumAction(album, "play")}
          onTitle={() => { cancelRestore(); void openAlbum(album); }} onTracks={() => toggleInlineAlbum(album)}>
          {#snippet metadata()}
            <small class="album-card-meta">{formatReleaseDate(album.releaseDate, album.albumType)}{#if ownership.label(album.id)} · {ownership.label(album.id)}{/if}{#if album.totalTracks != null}{` · ${album.totalTracks} ${album.totalTracks === 1 ? "track" : "tracks"}`}{/if}</small>
          {/snippet}
          {#snippet status()}
            {#if action}<p class:error={!action.loading} role={action.loading ? "status" : "alert"}>{action.text}</p>{/if}
          {/snippet}
          {#snippet tracks()}
            {#if disclosure?.loading}<p class="notice" role="status">Loading Spotify album tracks…</p>
            {:else if disclosure?.error}<p class="error" role="alert">{disclosure.error}</p><button type="button" onclick={() => void showInlineAlbum(album)}>Retry</button>
            {:else if disclosure?.tracks.length}
              {@const inlineIndex = currentAlbumIndex(playingTrack, disclosure.tracks)}
              <TrackList isCurrentRow={playingTrack ? (_, index) => index === inlineIndex : undefined} {showProviderCounts} showLibraryStatus libraryMembership={ownership.ids(album.id)} presentation="playlist" tracks={disclosure.tracks} position={(_, index) => index + 1}
                selectionContext={`spotify-inline-album:${album.id}`} listLabel={`${album.title} tracks`}
                {onPlay} {onDownload} {onFavorite} {onNext} {onQueue} {onPlaylist} {onArtist} onAlbum={onTrackAlbum} {onContext}
                {onAddSelectedToPlaylist} {onQueueSelected} {playingTrack} {bufferingTrack} {playingTrackId} {bufferingTrackId} {paused} />
            {/if}
          {/snippet}
        </CompactAlbumCard>
      {/each}
    </div>
    {#if releaseQuery.trim() && !visibleAlbums.length}<p class="notice">No loaded releases match this search.</p>{/if}
    {#if albumCursor}<button use:autoPage={{key:`${artistId}:${albums.length}`,enabled:!restoring && !busy && !error,onMore:()=>loadArtist(artistId, albumCursor!)}} disabled={busy} onclick={() => { cancelRestore(); void loadArtist(artistId, albumCursor!); }}>Load more releases</button>{/if}
  {:else if busy}<p role="status">Loading Spotify artist…</p>{/if}
</section>

{#if detailAlbumMenu}
  {@const { album, anchor } = detailAlbumMenu}
  <ActionMenu label={`Actions for ${album.title}`} title={album.title} anchorRect={anchor} onClose={() => detailAlbumMenu = null}>
    {#if onQueueSelected}<button type="button" disabled={albumQueueStatus?.loading} onclick={() => { void runAlbumAction(album, "queue"); detailAlbumMenu = null; }}>Queue album</button>{/if}
    {#if onAddAlbumToPlaylist && tracks.length}<button type="button" onclick={() => { void onAddAlbumToPlaylist?.([...tracks], album.title); detailAlbumMenu = null; }}>Add to playlist</button>{/if}
    {#if onSaveCompleteAlbum && onSaveToLibrary && tracks.length && !albumTracksComplete}<button type="button" disabled={librarySaveStatus?.kind === "saving"} onclick={() => { void saveLoadedAlbumTracks(); detailAlbumMenu = null; }}>Save loaded tracks</button>{/if}
    {#if onDownloadAlbum}<button type="button" disabled={albumQueueStatus?.loading} onclick={() => { void runAlbumAction(album, "download"); detailAlbumMenu = null; }}>Download album</button>{/if}
    {#if onSearchAlbumSoulseek}<button type="button" onclick={() => { onSearchAlbumSoulseek?.(album.title, album.artists.join(" ")); detailAlbumMenu = null; }}>Search album on Soulseek</button>{/if}
    {#if onSearchAlbumYouTube}<button type="button" onclick={() => { onSearchAlbumYouTube?.(album.title, album.artists); detailAlbumMenu = null; }}>Search YouTube</button>{/if}
    <a class="source-link" href={album.url} target="_blank" rel="noreferrer" onclick={() => detailAlbumMenu = null}>Open album source</a>
  </ActionMenu>
{/if}

<style>
  .artist-search-toolbar { margin-inline: calc(-1 * var(--artist-inline-inset, 1rem)); padding-inline: var(--artist-inline-inset, 1rem); }
  :global(.app-shell.phone) .spotify-artist { --artist-inline-inset: var(--phone-grid-inset); }
  .artist-results-count { margin: 0; color: var(--muted, #a3a8ae); font-size: .8rem; }
  .albums { display:flex; flex-direction:column; gap:.5rem; min-width:0; }
  .albums.discography-grid { display:grid; grid-template-columns:repeat(auto-fill,minmax(min(190px,100%),1fr)); align-items:start; }
  .album-card-meta { color:var(--muted); }
  .album-artists,.album-meta-line{margin:0;min-width:0;max-width:100%;overflow:hidden;text-overflow:ellipsis;white-space:nowrap}
  .album-meta-line{color:var(--muted);font-size:.85rem}
  .album-artists .album-artist-link{max-width:100%;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;text-decoration:none;color:inherit;padding:0;border:0;background:none;min-height:0;text-align:start}
  .album-artists .album-artist-link:hover{text-decoration:underline}
  :global(.album-hero .collection-save){display:grid;place-items:center;width:44px;height:44px;padding:0;border-radius:50%}
  :global(.album-hero .collection-save[aria-pressed="true"]){color:var(--accent)}
  .album-tracks-title { margin: 0; }
  .artist-genres{margin:.25rem 0;color:var(--muted,#a3a8ae)}
  .spotify-artist{height:100%;min-height:0;overflow:auto;padding:1rem;display:flex;flex-direction:column;gap:.8rem;color:var(--text,#eee);background:var(--base,#17191c);border-radius:12px}.spotify-artist button,.spotify-artist input,.spotify-artist select{font:inherit;color:inherit;background:var(--surface,#202328);border:1px solid var(--border,#454a50);border-radius:7px;padding:.5rem .7rem}.spotify-artist button{cursor:pointer}.spotify-artist button:disabled{opacity:.5}.browse-provider{display:block;margin-top:.45rem;font-size:.85rem}.notice{padding:.7rem;border-radius:7px;background:var(--surface,#202328);color:var(--muted,#a3a8ae)}h2 span{font-size:.8rem;color:var(--muted,#a3a8ae);font-weight:400}.release-controls{display:flex;align-items:center;gap:.5rem;flex-wrap:wrap}.release-controls label{display:flex;align-items:center;gap:.35rem}.track-controls{display:flex;gap:.4rem;flex-wrap:wrap}.track-controls input{width:5.5rem}.error{color:var(--danger)}
  .spotify-artist .track-controls{align-items:center;gap:6px 8px;min-width:0}

  .spotify-artist .track-controls select,.spotify-artist .track-controls input,.spotify-artist .album-library-actions .save-album-to-library{box-sizing:border-box;flex:none;height:34px;min-height:34px;padding:.3rem .5rem;font-size:.8rem;line-height:normal}

  .spotify-artist .album-tracks-title{margin:0;font-size:1.1rem}
  .spotify-artist .release-controls label{display:flex;flex-direction:row;align-items:center;gap:.35rem;margin:0;font-size:.8rem}.spotify-artist .release-controls select{height:34px;min-height:34px;padding:.3rem .5rem;font-size:.8rem}.spotify-artist>h2{margin:0;line-height:1.2}.spotify-artist>.notice{margin:0}
  .top-tracks h2{margin:0;line-height:1.2}.top-tracks h2 span{font-size:.8rem;color:var(--muted,#a3a8ae);font-weight:400}.top-tracks .track-controls{align-items:center;margin-block:.35rem}.top-tracks .track-controls input,.top-tracks .track-controls select{height:34px;min-height:34px;padding:.3rem .5rem;font-size:.8rem}

  @media (min-width:901px) {
    .top-tracks .track-controls { gap:6px 8px; }
    .top-tracks .track-controls>input { flex:1 1 220px; width:auto; min-width:180px; max-width:420px; }


    .top-tracks .track-controls select { height:auto; min-height:34px; line-height:normal; box-sizing:border-box; }
  }
  @media (min-width:901px) and (max-height:650px) {
    .spotify-artist { padding:8px 16px; gap:6px; }
    .spotify-artist.album-view { --album-top-inset: 8px; }
    .top-tracks .track-controls { margin-block:4px; }
  }
  .spotify-artist.album-view { padding-block-start: 0; }
  .spotify-artist.album-view > :global(:first-child) { margin-block-start: var(--album-top-inset, 1rem); }
  .spotify-artist .browse-provider{box-sizing:border-box;min-height:34px;height:auto;padding:.3rem .6rem;font-size:.8rem;line-height:1.2}
  .spotify-artist .browse-provider{display:inline-flex;vertical-align:middle;margin:0}
  .spotify-artist button.album-artist-link { background: transparent; border: 0; padding: 0; text-align: start; text-decoration: underline; text-underline-offset: .18em; }
  .album-artist-link:focus-visible { outline: 2px solid var(--accent); outline-offset: 3px; }
  .spotify-artist .track-controls select,.spotify-artist .release-controls select{appearance:none;-webkit-appearance:none;box-sizing:border-box;display:block;height:34px;min-height:34px;max-height:34px;padding:0 30px 0 9px;font-size:12px;line-height:18px;text-align:left;background-image:linear-gradient(45deg,transparent 50%,var(--muted,#a3a8ae) 50%),linear-gradient(135deg,var(--muted,#a3a8ae) 50%,transparent 50%);background-position:calc(100% - 14px) 50%,calc(100% - 10px) 50%;background-size:4px 4px;background-repeat:no-repeat}
  .spotify-artist>.collection-scope{flex:none;margin:0;padding:0;border:0;border-radius:0;background:none;color:var(--muted,#a3a8ae);font-size:12px;line-height:1.4}
</style>
