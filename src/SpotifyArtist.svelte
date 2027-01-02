<script lang="ts">
  import { cleanErrorText } from "./lib/not-shared";
  import { getScrollTop, onPageScroll, pageScrollOn, setScrollTop } from "./lib/page-scroll";
  import { durationRange } from "./lib/list-filters";
  import { releaseArguments } from "./lib/release-window";
  import { autoPage } from "./lib/auto-page";
  import { currentAlbumIndex } from "./lib/album-playback-edition";
  import { spotifyAlbumSourceRequest, type AlbumSourceRequest } from "./lib/album-source";
  import { trackSortChoices } from "./lib/list-filter-bridge";
  import { trackSortAvailabilityForSources, trackSortOptionLabelForSources } from "./lib/track-sort-availability";
  import type { LibraryEntity } from "./lib/library";
  import type { Track } from "./lib/types";
  import AlbumDetailView from "./AlbumDetailView.svelte";
  import { ProviderReadCancellation } from "./lib/provider-read-cancellation";
  import { onDestroy, onMount, tick, untrack, type Snippet } from "svelte";
  import { filterTracks, sortTracks, type SortDirection, type TrackSortField } from "./lib/track-sort";
  import { providerAccountScope, providerNavigationSnapshots } from "./lib/provider-navigation-snapshots";

  /**
   * The catalog (Spotify) album page: loads the album's tracks and hands them to the one shared
   * AlbumDetailView (same header, action menu, track list and Sort & filter panel as the library and
   * release album pages). Spotify artists open on the shared ArtistPage, not here.
   */
  type Album = { id: string; title: string; url: string; artworkUrl?: string | null; releaseDate?: string | null; albumType?: string | null; totalTracks?: number | null; artists: string[] };
  type AlbumPage = { album: Album; tracks: Track[]; nextCursor?: string | null; total?: number | null; complete?: boolean };
  type AlbumSnapshot = { albumPage: AlbumPage | null; albumId: string | null; tracks: Track[]; trackCursor: string | null; seenTrackCursors: string[]; sort: TrackSortField; sortDirection: SortDirection; minDuration: string; maxDuration: string; releaseFrom?: string; releaseTo?: string; scroll: number; loadedTrackCount: number; needsRefetch: boolean };
  let { artistId, mobileListActions, mobileBack, initialAlbumId = null, navigationSnapshotKey = null, call, onPlay = () => {}, onAlbumOpening = () => {}, onPlaylist = () => {}, onNext, onQueue, onFavorite, onDownload, onArtist, onTrackAlbum, onContext, onAddSelectedToPlaylist, onQueueSelected, onAddAlbumToPlaylist, onSaveToLibrary, onSaveCompleteAlbum, onBrowseArtistProvider, onSearchAlbumYouTube, onChooseSources, onDownloadAlbum, onSearchAlbumSoulseek, playingTrack = null, bufferingTrack = null, playingTrackId = "", bufferingTrackId = "", paused = false, showProviderCounts = true, initialScroll = 0, onScroll = () => {} }: {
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
    onChooseSources?: (request: AlbumSourceRequest) => void;
    onSearchAlbumYouTube?: (title: string, artists: string[]) => void;
    playingTrack?: Track | null; bufferingTrack?: Track | null; playingTrackId?: string; bufferingTrackId?: string; paused?: boolean; showProviderCounts?: boolean;
    initialScroll?: number; onScroll?: (scrollTop: number) => void;
    mobileListActions?: Snippet;
    mobileBack?: Snippet;
  } = $props();
  const providerReads = new ProviderReadCancellation((command, args) => call(command, args ?? {}));
  const read = (command: string, args?: Record<string, unknown>) => call(command, args ?? {});
  const albumActionReads = new ProviderReadCancellation(read);
  let downloadAvailability = $state<"all"|"downloaded"|"not-downloaded">("all");
  let albumPage = $state<AlbumPage | null>(null);
  let tracks = $state<Track[]>([]);
  let busy = $state(false);
  let error = $state("");
  let librarySaveStatus = $state<{ albumId: string; kind: "saving" | "success" | "error"; text: string } | null>(null);
  let librarySaveGeneration = 0;
  let trackCursor = $state<string | null>(null);
  let seenTrackCursors = new Set<string>();
  let sort = $state<TrackSortField>("sourceOrder");
  let trackQuery = $state("");
  let sortDirection = $state<SortDirection>("asc");
  let minDuration = $state("");
  let maxDuration = $state("");
  let releaseFrom = $state(""), releaseTo = $state("");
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
      ...durationRange(minDuration, maxDuration),
      ...releaseArguments({ releaseFrom, releaseTo }),
    });
    return sortTracks(filtered, sort, sortDirection).map(track => bySortObject.get(track)!);
  });
  const currentTrackIndex = $derived(currentAlbumIndex(playingTrack, tracks));
  const visibleTracks = $derived(visibleTrackOccurrences.map(row => row.track));
  const albumTracksComplete = $derived(Boolean(albumPage && albumPage.complete !== false && albumPage.total !== null && albumPage.total !== undefined && tracks.length === albumPage.total && !trackCursor));
  const sourceRequest = $derived(onChooseSources && albumPage && albumPage.album.id === initialAlbumId && albumTracksComplete
    ? spotifyAlbumSourceRequest(albumPage.album.id, tracks) : undefined);
  function chooseSources() {
    if (sourceRequest) onChooseSources?.(sourceRequest);
  }
  const sortAvailability = $derived(trackSortAvailabilityForSources(
    tracks, ["spotify"], Boolean(trackCursor || (albumPage?.total != null && tracks.length < albumPage.total)),
  ));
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
  async function openAlbum(album: Album, restoreToken?: number) {
    if (restoreToken === undefined) { onAlbumOpening(); releaseFrom = ""; releaseTo = ""; }
    cancelAlbumActions();
    if (restoreToken === undefined) restoreGeneration += 1;
    else if (restoreToken !== restoreGeneration || artistId !== initializedArtistId) return;
   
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
  // An incomplete tracklist (paging, timeout, rate limit) is completed in the
  // background with exponential backoff; the user never has to ask.
  let tracklistRetries = 0, tracklistRetryTimer: ReturnType<typeof setTimeout> | undefined;
  $effect(() => {
    const albumId = albumPage?.album.id, cursor = trackCursor, failed = error, working = busy;
    clearTimeout(tracklistRetryTimer);
    if (!albumId || !cursor || working) return;
    if (!failed) tracklistRetries = 0;
    if (tracklistRetries >= 5) return;
    const delay = failed ? Math.min(30_000, 2_000 * 2 ** tracklistRetries) : 0;
    tracklistRetryTimer = setTimeout(() => { if (failed) tracklistRetries += 1; void moreTracks(); }, delay);
    return () => clearTimeout(tracklistRetryTimer);
  });
  function invalidateLibrarySave() { librarySaveGeneration += 1; librarySaveStatus = null; }
  function cancelAlbumActions() {
    invalidateLibrarySave();
    albumActionReads.cancelAll();
  }
  let completeAlbum: { id: string; rows: Track[] } | null = null;
  /** The whole album for play/queue/save/download: the loaded page when complete, else every page (fetched once). */
  async function resolveActionTracks(albumId: string): Promise<Track[]> {
    if (albumTracksComplete) return tracks;
    if (completeAlbum?.id === albumId) return completeAlbum.rows;
    try {
      const rows = await resolveCompleteAlbum(albumId, () => albumPage?.album.id === albumId);
      if (!rows) throw new Error("This album changed while loading its tracks. Try again.");
      completeAlbum = { id: albumId, rows };
      return rows;
    } catch (failure) {
      // An unreachable remainder must not block acting on what is loaded (saving loaded tracks, playing them).
      if (tracks.length) return tracks;
      throw failure;
    }
  }
  async function saveCompleteAlbum(preloaded?: Track[]) {
    const currentAlbum = albumPage;
    if (!currentAlbum || !onSaveCompleteAlbum || librarySaveStatus?.kind === "saving") return;
    const request = ++librarySaveGeneration;
    const albumId = currentAlbum.album.id;
    const isCurrent = () => request === librarySaveGeneration && albumPage?.album.id === albumId;
    librarySaveStatus = { albumId, kind: "saving", text: "Loading complete album…" };
    try {
      // Fetch into a private snapshot so filters, browsing, and partial UI pages
      // cannot change the set committed by this save.
      const collected = preloaded?.length && preloaded.length === (albumPage?.total ?? -1) ? preloaded : await resolveCompleteAlbum(albumId, isCurrent);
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

  const albumSortOptions = $derived(trackSortChoices({ id: "sourceOrder", label: "Track number" }, sortAvailability, (field, label) => trackSortOptionLabelForSources(sortAvailability, field as TrackSortField, label, ["spotify"])).map(choice => ({ value: choice.id, label: choice.label, disabled: choice.disabled })));
  const albumTrackListProps = $derived({
    showProviderCounts, showLibraryStatus: true,
    position: (_track: Track, index: number) => (visibleTrackOccurrences[index]?.sourceIndex ?? index) + 1,
    tracks: visibleTracks,
    isCurrentRow: playingTrack ? (_: Track, index: number) => visibleTrackOccurrences[index]?.sourceIndex === currentTrackIndex : undefined,
    selectionContext: `album:${artistId}:${albumPage?.album.id ?? ""}`, selectionKeys: visibleTrackOccurrences.map(row => String(row.sourceIndex)),
    selectionTracks: tracks, selectionTrackKeys: tracks.map((_, index) => String(index)), listLabel: `${albumPage?.album.title ?? "Album"} tracks`,
    onPlay: (track: Track, list: Track[], index: number) => onPlay(track, list, index), onDownload, onFavorite, onNext, onQueue, onPlaylist, onArtist, onAlbum: onTrackAlbum, onContext,
    onAddSelectedToPlaylist, onQueueSelected, playingTrack, bufferingTrack, playingTrackId, bufferingTrackId, paused,
  });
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
    untrack(() => { if (id && (id !== initializedArtistId || snapshotKey !== initializedSnapshotKey || albumTarget !== initializedAlbumTarget)) void restoreAlbum(id, snapshotKey); });
  });
  onMount(() => () =>
    // In page-scroll mode the document has already moved on to the next page: use the position last seen here.
    onScroll(scrollElement && !pageScrollOn() ? scrollElement.scrollTop : scrollTop));
  onDestroy(() => {
    if (initializedArtistId && accountScope) saveAlbumSnapshot(initializedArtistId);
    generation++; restoreGeneration++; providerReads.cancelAll(); cancelAlbumActions();
  });

  function saveAlbumSnapshot(id: string, key = `album:${id}`) {
    const snapshot: AlbumSnapshot = { albumPage, albumId: albumPage?.album.id ?? null, tracks, trackCursor, seenTrackCursors: [...seenTrackCursors], sort, sortDirection, minDuration, maxDuration, ...releaseArguments({ releaseFrom, releaseTo }), scroll: scrollElement ? getScrollTop(scrollElement) : scrollTop, loadedTrackCount: tracks.length, needsRefetch: false };
    if (accountScope) providerNavigationSnapshots.put({ kind: "spotify-artist", key, accountScope, snapshot, rows: tracks.length, stripRows: value => ({ ...value, albumPage: null, tracks: [], trackCursor: null, seenTrackCursors: [], needsRefetch: true }) });
  }

  export function captureNavigationSnapshot(key: string): string {
    saveAlbumSnapshot(initializedArtistId || artistId, key);
    return key;
  }

  export async function restoreNavigationSnapshot(key: string) { await restoreAlbum(artistId, key); }

  export function getOpenAlbumTitle(): string | null {
    return albumPage?.album.title ?? null;
  }

  let restoring = $state(false);
  let restoreRun = 0;
  async function restoreAlbum(id: string, snapshotKey: string | null = null) {
    const run = ++restoreRun;
    restoring = true;
    try { await restoreAlbumPages(id, snapshotKey); }
    finally { if (run === restoreRun) restoring = false; }
  }

  async function restoreAlbumPages(id: string, snapshotKey: string | null) {
    cancelAlbumActions();
    if (initializedArtistId) saveAlbumSnapshot(initializedArtistId);
    const albumTarget = initialAlbumId;
    if (!albumTarget) return;
    initializedArtistId = id; initializedSnapshotKey = snapshotKey; initializedAlbumTarget = albumTarget;
    const request = ++restoreGeneration;
    const isCurrent = () => request === restoreGeneration && artistId === id && initialAlbumId === albumTarget && initializedArtistId === id && initializedSnapshotKey === snapshotKey;
    providerReads.cancelAll(); generation++;
    const scope = await providerAccountScope(call, "spotify");
    if (!isCurrent()) return;
    accountScope = scope;
    const saved = providerNavigationSnapshots.get<AlbumSnapshot>("spotify-artist", snapshotKey ?? `album:${id}`, accountScope);
    ({ releaseFrom = "", releaseTo = "" } = releaseArguments(saved && saved.albumId === albumTarget ? saved : {}));
    if (saved && !saved.needsRefetch && saved.albumPage?.album.id === albumTarget) {
      sort = saved.sort; sortDirection = saved.sortDirection; minDuration = saved.minDuration; maxDuration = saved.maxDuration; scrollTop = saved.scroll;
      albumPage = saved.albumPage; tracks = saved.tracks; trackCursor = saved.trackCursor; seenTrackCursors = new Set(saved.seenTrackCursors);
    } else {
      albumPage = null; tracks = []; trackCursor = null; seenTrackCursors = new Set();
      await openAlbum({ id: albumTarget, title: "", url: `https://open.spotify.com/album/${albumTarget}`, artists: [] }, request);
    }
    if (!isCurrent()) return;
    await tick(); if (isCurrent() && scrollElement) setScrollTop(scrollElement, scrollTop);
  }
  function cancelRestore() { restoreGeneration += 1; generation += 1; providerReads.cancelAll(); busy = false; }
</script>

<section class="spotify-artist" class:album-view={Boolean(albumPage)} aria-label="Spotify album" bind:this={scrollElement} use:onPageScroll={(top) => { scrollTop = top; onScroll(top); }} onscroll={(event) => { scrollTop = (event.currentTarget as HTMLElement).scrollTop; onScroll(scrollTop); }}>
  {#if mobileBack && !albumPage}<div class="mobile-list-prelude">{@render mobileBack()}</div>{/if}
  {#if error}<p class="error" role="alert">{cleanErrorText(error)}</p>{/if}
  {#if albumPage}
    {@const album = albumPage.album}
    {@const trackTotal = albumPage.total ?? tracks.length}
    <AlbumDetailView
      metadata={{ title: album.title, artist: album.artists.join(" · "), artistNames: album.artists, year: formatReleaseDate(album.releaseDate, ""), artworkUrl: album.artworkUrl, sourceLabel: "Spotify", sourceUrl: album.url,
        trackCountLabel: trackCursor || (albumPage.total != null && tracks.length < albumPage.total) ? `${tracks.length}${albumPage.total != null ? ` of ${albumPage.total}` : ""} tracks loaded` : null }}
      albumTracks={tracks} analysisIdentity={`spotify:${album.id}:${tracks.length}`} loading={busy && !tracks.length} ownsScroll={false}
      actionTrackCount={Math.max(trackTotal, tracks.length)} resolveAlbumTracks={() => resolveActionTracks(album.id)}
      ownershipTotal={album.totalTracks ?? albumPage.total ?? null}
      onArtistClick={onArtist || onBrowseArtistProvider ? openAlbumArtist : undefined}
      onPlayAlbum={items => { if (items.length) onPlay(items[0]!, items, 0); }}
      onQueueAlbum={items => onQueueSelected?.(items)}
      onDownloadAlbum={onDownloadAlbum ? (items => onDownloadAlbum?.(items)) : undefined}
      onSearchAlbumSoulseek={onSearchAlbumSoulseek ? () => onSearchAlbumSoulseek?.(album.title, album.artists.join(" ")) : undefined} soulseekSearchAvailable={Boolean(onSearchAlbumSoulseek)}
      onSearchAlbumYouTube={onSearchAlbumYouTube ? () => onSearchAlbumYouTube?.(album.title, album.artists) : undefined}
      onChooseSources={sourceRequest ? chooseSources : undefined}
      onAddAlbumToPlaylist={onAddAlbumToPlaylist}
      onSaveAlbum={onSaveCompleteAlbum ? (items => void saveCompleteAlbum(items)) : undefined}
      saveAlbumLabel="Save to Library"
      libraryRelease={{ provider: "spotify", id: album.id }}
      saving={librarySaveStatus?.kind === "saving"} {mobileListActions} {mobileBack}
      trackListProps={albumTrackListProps}
      filterValue={trackQuery} onFilterChange={value => { trackQuery = value; cancelRestore(); }}
      sortValue={sort} sortOptions={albumSortOptions} onSortChange={value => { sort = value as TrackSortField; cancelRestore(); }}
      {sortDirection} onDirectionChange={value => { sortDirection = value; cancelRestore(); }}
      availabilityValue={downloadAvailability} availabilityOptions={[{ value: "all", label: "All tracks" }, { value: "downloaded", label: "Downloaded" }, { value: "not-downloaded", label: "Not downloaded" }]} onAvailabilityChange={value => { downloadAvailability = value as typeof downloadAvailability; cancelRestore(); }}
      {minDuration} {maxDuration} onDurationChange={(minimum, maximum) => { minDuration = minimum; maxDuration = maximum; cancelRestore(); }}
      {releaseFrom} {releaseTo} onReleaseChange={(from, to) => { releaseFrom = from; releaseTo = to; cancelRestore(); }}
      visibleTrackCount={visibleTracks.length} loadingMessage="Loading Spotify album tracks…" emptyMessage="No tracks match this filter.">
      {#snippet scopeHelp()}{#if releaseFrom || releaseTo}<span>Release range applies to loaded tracks. Album actions still use the album.</span>{/if}{/snippet}
      {#snippet notices()}
        {#if librarySaveStatus?.albumId === album.id}<p class={librarySaveStatus.kind === "error" ? "error" : "notice"} role={librarySaveStatus.kind === "error" ? "alert" : "status"}>{librarySaveStatus.text}</p>{/if}
      {/snippet}
    </AlbumDetailView>
    {#if trackCursor}<button use:autoPage={{key:`${trackCursor}:${tracks.length}`,enabled:!busy && !restoring && !error,onMore:() => moreTracks()}} disabled={busy} onclick={() => { cancelRestore(); void moreTracks(); }}>Load more tracks</button>{/if}
  {:else if busy}<p role="status">Loading Spotify album…</p>{/if}
</section>

<style>
  .spotify-artist { height: 100%; min-height: 0; overflow: auto; padding: 1rem; display: flex; flex-direction: column; gap: .8rem; color: var(--text, #eee); background: var(--base, #17191c); border-radius: var(--preset-corner, 12px); }
  .spotify-artist.album-view { padding-block-start: 0; }
  .spotify-artist > .notice, .spotify-artist > .error { margin: 0; }
  :global(.app-shell.phone) .spotify-artist { padding-inline: var(--phone-grid-inset, 8px); }
</style>
