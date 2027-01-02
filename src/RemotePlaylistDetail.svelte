<script lang="ts">
  import { cleanErrorText } from "./lib/not-shared";
  import { webDevice } from "./lib/web-device.svelte";
  import { getScrollTop, onPageScroll, setScrollTop } from "./lib/page-scroll";
  import { durationRange } from "./lib/list-filters";
  import { releaseArguments } from "./lib/release-window";
  import ListHeader from "./ListHeader.svelte";
  import { heroRow } from "./lib/hero-row";
  import { autoPage } from "./lib/auto-page";
  import ActionMenu from "./ActionMenu.svelte";
  import CollectionActions from "./CollectionActions.svelte";
  import MenuIcon from "./MenuIcon.svelte";
  import { pageOptionsAvailable, requestPageOptions } from "./lib/page-options";
  const hasPageOptions = pageOptionsAvailable();
  import { trackSortAvailabilityForSources, trackSortOptionLabelForSources } from "./lib/track-sort-availability";
  import { onDestroy, tick, untrack, type Snippet } from "svelte";
  import TrackList from "./TrackList.svelte";
  import PlaylistArtwork from "./PlaylistArtwork.svelte";
  import { isPhoneLandscape, isSmallPhone } from "./lib/phone.svelte";
  import { safeArtworkUrls } from "./lib/artwork-url";
  import ListStatusLine from "./ListStatusLine.svelte";
  import { listCountLabel } from "./lib/list-count";
  import { fromLegacy, toLegacy, trackListSpec } from "./lib/list-filter-bridge";
  import type { ListFilterState } from "./lib/list-filters";
  import { ProviderReadCancellation } from "./lib/provider-read-cancellation";
  import { filterTracks, sortTracks, type SortDirection, type TrackSortField } from "./lib/track-sort";
  import type { Track } from "./lib/types";
  import { queueRest, type QueueHandle } from "./lib/queue-rest";
  import { normalizeSpotifyUserProfileUrl } from "./lib/spotify-profile-url";
  import { parseSpotifyLink } from "./lib/spotify-link";
  import { providerAccountScope, providerNavigationSnapshots } from "./lib/provider-navigation-snapshots";

  let queueAnchor = $state<DOMRect | null>(null);

  let downloadAvailability = $state<"all"|"downloaded"|"not-downloaded">("all");

  type Provider = "spotify" | "youtube";
  type Page = {
    provider: Provider; playlistId: string; title?: string | null; url?: string | null; artworkUrl?: string | null; imageUrl?: string | null;
    ownerName?: string | null; ownerUrl?: string | null; visibility?: string | null;
    tracks: Track[]; nextCursor?: string | null; total?: number | null; complete?: boolean; publicPagingUnavailable?: boolean;
    canEdit?: boolean; writeCapabilities?: { add: boolean; remove: boolean; reorder: boolean };
  };
  type ImportJob = { jobId?: string; state?: string; completed?: number; total?: number; results?: { complete?: boolean }[]; errors?: { message?: string }[]; error?: string | null };
  type DetailSnapshot = { page: Page | null; tracks: Track[]; cursor: string | null; seenCursors: string[]; filter: string; sort: TrackSortField; sortDirection: SortDirection; minDuration: string; maxDuration: string; releaseFrom?: string; releaseTo?: string; scroll: number; loadedCount: number; needsRefetch: boolean };

  let {
    provider, playlistUrl, call, mobileListActions, mobileBack, showBack = true, onBack = () => {}, onImported = () => {}, onBrowseOwner,
    onPlay, followQueue, onContinueQueue, onQueue, onNext, onDownload, onFavorite, onPlaylist, onAddSelectedToPlaylist, onArtist, onAlbum, onInfo, onContext,
    onQueueTracks, onTitle, playingTrack, bufferingTrack, playingTrackId = "", bufferingTrackId = "", paused = false, knownTitle,
  }: {
    provider: Provider; playlistUrl: string;
    call: <T = unknown>(command: string, args?: Record<string, unknown>) => Promise<T>;
    /** Hide when the enclosing shell already supplies Back navigation. */
    showBack?: boolean;
    mobileListActions?: Snippet; mobileBack?: Snippet;
    onBack?: () => void; onImported?: () => void;
    onBrowseOwner?: (provider: Provider, ownerUrl: string) => void;
    onPlay?: (track: Track, tracks: Track[], index: number) => void | Promise<void>;
    followQueue?: () => QueueHandle; onContinueQueue?: (tracks: Track[]) => unknown;
    onQueue?: (track: Track) => void | Promise<void>; onNext?: (track: Track) => void | Promise<void>;
    onDownload?: (track: Track) => void | Promise<void>; onFavorite?: (track: Track) => void | Promise<void>;
    onPlaylist?: (track: Track) => void | Promise<void>; onAddSelectedToPlaylist?: (tracks: Track[]) => void | Promise<void>; onArtist?: (track: Track) => void | Promise<void>; onAlbum?: (track: Track) => void | Promise<void>;
    onInfo?: (track: Track) => void | Promise<void>; onContext?: (track: Track, event: MouseEvent) => void;
    onQueueTracks?: (tracks: Track[], mode: "append" | "next") => void | Promise<void>;
    /** The loaded playlist's name, for "From: …" under a song played from here. */ onTitle?: (playlistUrl: string, title: string) => void;
    playingTrack?: Track | null; bufferingTrack?: Track | null;
    playingTrackId?: string; bufferingTrackId?: string; paused?: boolean;
    /** The name the opener already showed, for the heading until (or unless) the playlist loads. */
    knownTitle?: string;
  } = $props();
  const providerReads = new ProviderReadCancellation((command, args) => call(command, args ?? {}));

  let page = $state<Page | null>(null);
  let tracks = $state<Track[]>([]);
  let cursor = $state<string | null>(null);
  let loading = $state(false);
  let loadingMore = $state(false);
  let adding = $state(false);
  let importProgress = $state<ImportJob | null>(null);
  let activeJobId = $state<string | null>(null);
  let cancelRequested = $state(false);
  let cancelSent = false;
  let error = $state("");
  let notice = $state("");
  let filter = $state("");
  let sort = $state<TrackSortField>("sourceOrder");
  let sortDirection = $state<SortDirection>("asc");
  let minDuration = $state("");
  let maxDuration = $state("");
  let releaseFrom = $state(""), releaseTo = $state("");
  let destroyed = false;
  let timer: ReturnType<typeof setTimeout> | null = null;
  let finishWait: (() => void) | null = null;
  let browseGeneration = 0;
  let seenCursors = new Set<string>();
  let accountScope: string | null = null;
  let scrollElement = $state<HTMLElement | null>(null);
  let scrollTop = 0;
  let restoreGeneration = 0;
  let initializedKey = "";
  const spotifyGuestAccess = $derived(provider === "spotify" && webDevice.active?.guest ? webDevice.me?.permissions?.spotify ?? "off" : null);
  const publicSpotifyView = $derived(spotifyGuestAccess !== null && spotifyGuestAccess !== "playlists");
  const canPlayPlaylist = $derived(!publicSpotifyView || webDevice.me?.permissions?.searchOnline === true);
  const playlistTitle = $derived(page?.title || (publicSpotifyView ? undefined : knownTitle));
  const spotifyExternalUrl = $derived.by(() => {
    const link = parseSpotifyLink(/^[A-Za-z0-9]{22}$/.test(playlistUrl) ? `spotify:playlist:${playlistUrl}` : playlistUrl);
    return publicSpotifyView && link?.kind === "playlist" ? link.url : null;
  });
  const snapshotKey = () => `${provider}:${playlistUrl}${spotifyGuestAccess === null ? "" : `:${spotifyGuestAccess}`}`;

  const visibleOccurrences = $derived.by(() => {
    const range = durationRange(minDuration, maxDuration);
    const occurrences = tracks.map((track, sourceIndex) => ({ track, sourceIndex, sortObject: { ...track } }));
    const bySortObject = new Map(occurrences.map(row => [row.sortObject, row]));
    const filtered = filterTracks(occurrences.map(row => row.sortObject), {
      availability: downloadAvailability,
      query: filter,
      ...range,
      ...releaseArguments({ releaseFrom, releaseTo }),
    });
    return sortTracks(filtered, sort, sortDirection).map(row => bySortObject.get(row)!);
  });
  const visibleTracks = $derived(visibleOccurrences.map(row => row.track));
  const hasActiveTrackFilter = $derived(Boolean(filter.trim() || downloadAvailability !== "all" || Object.keys(durationRange(minDuration, maxDuration)).length > 0 || releaseFrom || releaseTo));
  const hasMoreRemoteTracks = $derived(Boolean(cursor || page?.complete !== true || (page?.total != null && tracks.length < page.total)));
  const sortAvailability = $derived(trackSortAvailabilityForSources(tracks, [provider], hasMoreRemoteTracks));
  const SORT_FIELDS: [TrackSortField, string][] = [["title", "Title"], ["artist", "Artist"], ["album", "Album"], ["duration", "Duration"], ["releaseDate", "Release date"], ["dateAdded", "Date added"], ["bpm", "BPM"], ["key", "Key"], ["plays", "Plays on service"], ["views", "Views"]];
  const filterSpec = $derived(trackListSpec({ id: "remote-playlist", defaultSort: "sourceOrder", downloads: true, length: true, release: true,
    sorts: [{ id: "sourceOrder", label: "Playlist order" }, ...SORT_FIELDS.map(([id, label]) => ({ id, label: trackSortOptionLabelForSources(sortAvailability, id, label, [provider]), disabled: !sortAvailability[id as keyof typeof sortAvailability] }))] }));
  const filterView = $derived(fromLegacy(filterSpec, { sort, dir: sortDirection, availability: downloadAvailability, minDuration, maxDuration, releaseFrom, releaseTo }));
  function setFilterView(next: ListFilterState) {
    const vars = toLegacy(next);
    sort = vars.sort as TrackSortField; sortDirection = vars.dir; downloadAvailability = vars.availability; minDuration = vars.minDuration; maxDuration = vars.maxDuration;
    releaseFrom = vars.releaseFrom; releaseTo = vars.releaseTo;
    cancelRestore();
  }
  const actionScope = $derived(hasActiveTrackFilter
    ? (hasMoreRemoteTracks ? "matching loaded tracks" : "matching tracks")
    : (hasMoreRemoteTracks ? "loaded tracks" : "all tracks"));
  // Play and Shuffle reach the pages still to load; queueing takes what is loaded.
  const playScope = $derived(cursor && followQueue && onContinueQueue ? (hasActiveTrackFilter ? "matching tracks" : "all tracks") : actionScope);
  const loadedScopeLabel = $derived(listCountLabel(tracks.length, "track", page?.total != null && page.total > tracks.length ? page.total : undefined));
  const summaryLine = $derived(tracks.length || page?.complete === true ? `${loadedScopeLabel}${page?.visibility ? ` · ${page.visibility}` : ""}${page?.complete === false ? " · Snapshot incomplete" : page && page.complete !== true ? " · Completeness unknown" : ""}` : "");
  // A small phone: the header is one row; Shuffle, Save to Library, the creator and the track count are in its menu.
  const oneRow = $derived(Boolean(mobileBack) && isSmallPhone() && !isPhoneLandscape());
  const playlistCoverUrl = $derived(safeArtworkUrls([page?.artworkUrl, page?.imageUrl], 1)[0] ?? null);
  const playlistArtworkUrls = $derived(safeArtworkUrls([...new Set(tracks.slice(0, 16).map(track => track.artworkUrl))], 4));
  const playlistBackdrop = $derived(playlistCoverUrl ?? playlistArtworkUrls[0] ?? "");
  const emptyStateMessage = $derived.by(() => {
    if (tracks.length > 0 || error) return "";
    if (page?.complete === true && page.total === 0) return "This playlist is empty.";
    if (page?.complete !== true && page?.total != null && page.total > 0) {
      return `Couldn't load this playlist's tracks. The provider reported ${page.total} ${page.total === 1 ? "track" : "tracks"}, but returned none.`;
    }
    if (page?.complete === false) return "This playlist is incomplete; no songs have loaded yet.";
    if (page?.complete === true) return "The provider marked this playlist complete but returned no tracks.";
    return page ? "The provider returned no tracks and did not say why." : "";
  });

  $effect(() => {
    const key = snapshotKey();
    untrack(() => {
      if (key !== initializedKey) {
        if (initializedKey) saveSnapshot(initializedKey);
        initializedKey = key;
        void restoreOrBrowse();
      }
    });
  });
  onDestroy(() => {
    saveSnapshot(snapshotKey()); destroyed = true; providerReads.cancelAll(); finishWait?.();
  });

  function saveSnapshot(key: string) {
    const snapshot: DetailSnapshot = { page, tracks, cursor, seenCursors: [...seenCursors], filter, sort, sortDirection, minDuration, maxDuration, ...releaseArguments({ releaseFrom, releaseTo }), scroll: scrollElement ? getScrollTop(scrollElement) : scrollTop, loadedCount: tracks.length, needsRefetch: false };
    if (accountScope && spotifyGuestAccess === null) providerNavigationSnapshots.put({ kind: "playlist-detail", key, accountScope, snapshot, rows: tracks.length, stripRows: value => ({ ...value, page: null, tracks: [], cursor: null, seenCursors: [], needsRefetch: true }) });
  }

  async function restoreOrBrowse() {
    const generation = ++restoreGeneration;
    const requestedKey = snapshotKey();
    const isCurrent = () => !destroyed && generation === restoreGeneration && requestedKey === snapshotKey();
    browseGeneration++; providerReads.cancelAll();
    const scope = spotifyGuestAccess === null ? await providerAccountScope(call, provider) : null;
    if (!isCurrent()) return;
    accountScope = scope;
    const saved = spotifyGuestAccess === null ? providerNavigationSnapshots.get<DetailSnapshot>("playlist-detail", snapshotKey(), accountScope) : null;
    browseGeneration++;
    providerReads.cancelAll();
    if (saved && isCurrent()) {
      page = saved.page; tracks = saved.tracks; cursor = saved.cursor; seenCursors = new Set(saved.seenCursors);
      filter = saved.filter; sort = saved.sort; sortDirection = saved.sortDirection; minDuration = saved.minDuration; maxDuration = saved.maxDuration; ({ releaseFrom = "", releaseTo = "" } = releaseArguments(saved)); scrollTop = saved.scroll;
      if (saved.needsRefetch || !saved.page || saved.tracks.length < saved.loadedCount) {
        page = saved.page ? { ...saved.page, complete: false } : null;
        notice = `Restoring ${saved.loadedCount} previously loaded tracks; provider pages are being fetched again.`;
        const started = Date.now();
        if (!page && isCurrent()) await browse(true, browseGeneration, provider, playlistUrl, generation);
        if (!isCurrent()) return;
        while (isCurrent() && tracks.length < saved.loadedCount && cursor && tracks.length < 5000 && Date.now() - started < 15_000) {
          const before = tracks.length; await browse(false, browseGeneration, provider, playlistUrl, generation);
          if (!isCurrent() || tracks.length <= before) break;
        }
        if (tracks.length < saved.loadedCount) notice = `Showing ${tracks.length} tracks; the previous loaded set could not be fully restored.`;
      }
      if (!isCurrent()) return;
      await tick();
      if (!isCurrent()) return;
      requestAnimationFrame(() => { if (isCurrent() && scrollElement) setScrollTop(scrollElement, scrollTop); });
      return;
    }
    page = null; tracks = []; cursor = null; loading = false; loadingMore = false;
    error = ""; notice = ""; filter = ""; sort = "sourceOrder"; sortDirection = "asc"; minDuration = ""; maxDuration = ""; releaseFrom = ""; releaseTo = ""; seenCursors = new Set();
    await browse(true, browseGeneration, provider, playlistUrl, generation);
  }

  function cancelRestore() { restoreGeneration += 1; browseGeneration += 1; providerReads.cancelAll(); loading = false; loadingMore = false; }
  function retryPlaylistBrowse() {
    // A cursorless incomplete snapshot cannot be continued. Start a fresh first-page
    // request, keeping the partial rows until a replacement response succeeds.
    cursor = null; seenCursors = new Set(); error = ""; notice = "";
    void browse(true);
  }
  async function browse(reset: boolean, generation?: number, requestProvider = provider, requestPlaylistUrl = playlistUrl, restoreToken?: number) {
    if (restoreToken === undefined) { cancelRestore(); generation = browseGeneration; }
    else if (restoreToken !== restoreGeneration) return;
    const requestGeneration = generation ?? browseGeneration;
    const requestedKey = snapshotKey();
    if ((loading || loadingMore) && requestGeneration === browseGeneration) return;
    const requestedCursor = reset ? null : cursor;
    if (!reset && requestedCursor) seenCursors.add(requestedCursor);
    loading = reset; loadingMore = !reset; error = ""; notice = "";
    try {
      const result = await providerReads.read<Page>("browse_remote_playlist", { provider: requestProvider, playlistId: requestPlaylistUrl, ...(requestedCursor ? { cursor: requestedCursor } : {}) });
      if (destroyed || requestGeneration !== browseGeneration || requestedKey !== snapshotKey() || (restoreToken !== undefined && restoreToken !== restoreGeneration) || requestProvider !== provider || requestPlaylistUrl !== playlistUrl) return;
      const previousPage = page;
      page = reset || !previousPage ? result : {
        ...result,
        // Continuation responses may describe a recommendation/sidebar row instead
        // of the playlist whose cursor is being followed. Keep first-page identity
        // and known metadata while taking pagination state from the latest response.
        provider: previousPage.provider,
        playlistId: previousPage.playlistId,
        title: previousPage.title ?? result.title,
        url: previousPage.url ?? result.url,
        artworkUrl: previousPage.artworkUrl ?? result.artworkUrl,
        imageUrl: previousPage.imageUrl ?? result.imageUrl,
        ownerName: previousPage.ownerName ?? result.ownerName,
        ownerUrl: previousPage.ownerUrl ?? result.ownerUrl,
        visibility: previousPage.visibility ?? result.visibility,
        canEdit: previousPage.canEdit ?? result.canEdit,
        writeCapabilities: previousPage.writeCapabilities ?? result.writeCapabilities,
        total: previousPage.total ?? result.total,
      };
      tracks = reset ? result.tracks ?? [] : dedupe([...tracks, ...(result.tracks ?? [])]);
      const nextCursor = result.nextCursor ?? null;
      if (!reset && (nextCursor || (page?.total != null && tracks.length !== page.total))) {
        page = { ...page!, complete: false };
      }
      if (!reset && nextCursor && seenCursors.has(nextCursor)) {
        cursor = null;
        page = { ...page!, complete: false };
        error = "Stopped loading because the same songs came again. The playlist may be incomplete.";
      } else cursor = nextCursor;
    } catch (failure) {
      if (!destroyed && requestGeneration === browseGeneration && requestedKey === snapshotKey() && (restoreToken === undefined || restoreToken === restoreGeneration)) {
        if (publicSpotifyView) {
          page = null; tracks = []; cursor = null; seenCursors.clear(); queueAnchor = null;
        }
        error = publicSpotifyView ? "Spotify did not confirm that this playlist page is public." : `Could not load playlist tracks: ${String(failure)}`;
      }
    }
    finally { if (!destroyed && requestGeneration === browseGeneration && (restoreToken === undefined || restoreToken === restoreGeneration)) { loading = false; loadingMore = false; } }
  }

  $effect(() => { if (page?.title && !loading) onTitle?.(playlistUrl, page.title); });

  function dedupe(rows: Track[]) {
    const keys = new Set<string>();
    return rows.filter(track => {
      const provenance = track.provenance && typeof track.provenance === "object" ? track.provenance as Record<string, unknown> : {};
      const occurrenceId = typeof provenance.remoteEntryId === "string" && provenance.remoteEntryId ? provenance.remoteEntryId : null;
      // Track IDs identify catalog songs, not playlist occurrences. Without a stable
      // occurrence ID we cannot distinguish overlap from a deliberate repeat.
      if (!occurrenceId) return true;
      if (keys.has(occurrenceId)) return false;
      keys.add(occurrenceId);
      return true;
    });
  }

  async function addToLibrary() {
    if (adding) return;
    adding = true; cancelRequested = false; cancelSent = false; importProgress = null; error = ""; notice = "";
    try {
      let job = await call<ImportJob>("import_remote_playlists", { provider, playlistIds: [playlistUrl] });
      if (destroyed) return;
      activeJobId = job.jobId || null; importProgress = job;
      while (activeJobId && !destroyed && !terminal(job.state)) {
        if (cancelRequested && !cancelSent) { await call("cancel_remote_playlist_import", { jobId: activeJobId }); cancelSent = true; }
        await waitForPoll();
        if (destroyed) return;
        job = await call<ImportJob>("get_remote_playlist_import_job", { jobId: activeJobId });
        if (destroyed) return;
        importProgress = job;
      }
      if (job.state === "failed") throw new Error(job.error || job.errors?.[0]?.message || "Import failed.");
      const partial = job.state === "partial" || Boolean(job.errors?.length) || Boolean(job.results?.some(result => result.complete === false));
      if (partial && !job.results?.length && job.state !== "cancelled") throw new Error(job.error || job.errors?.[0]?.message || "No playlist was added. The provider returned an incomplete result.");
      if (job.results?.length) await onImported();
      if (job.state === "cancelled") notice = "Import canceled. Any playlists already added remain in your library.";
      else if (partial) notice = "Playlist added with missing items. Review its incomplete status in your library.";
      else { notice = "Playlist added to your library."; if (!job.results?.length) await onImported(); }
      activeJobId = null;
    } catch (failure) { if (!destroyed) error = `Could not add playlist: ${String(failure)}`; }
    finally { if (!destroyed) adding = false; }
  }

  function waitForPoll() {
    return new Promise<void>(resolve => {
      let done = false;
      const finish = () => { if (done) return; done = true; if (timer !== null) clearTimeout(timer); timer = null; finishWait = null; resolve(); };
      finishWait = finish; timer = setTimeout(finish, 800);
    });
  }

  async function cancelImport() {
    if (!adding || cancelRequested) return;
    cancelRequested = true;
    if (activeJobId) {
      try { await call("cancel_remote_playlist_import", { jobId: activeJobId }); cancelSent = true; }
      catch (failure) { error = `Could not cancel import: ${String(failure)}`; cancelRequested = false; }
    }
  }

  function terminal(state?: string) { return ["completed", "partial", "cancelled", "failed"].includes((state ?? "").toLowerCase()); }
  function progressCount() { return Math.min(importProgress?.total ?? 0, importProgress?.completed ?? 0); }
  function ownerUrl() {
    if (!page?.ownerUrl) return "";
    try {
      const url = new URL(page.ownerUrl);
      if (url.protocol !== "https:" || url.username || url.password || (url.port && url.port !== "443")) return "";
      if (provider === "spotify") {
        return normalizeSpotifyUserProfileUrl(page.ownerUrl) ?? "";
      }
      return ["www.youtube.com", "youtube.com", "music.youtube.com"].includes(url.hostname) ? url.toString() : "";
    } catch { return ""; }
  }
  function openOwner() {
    const url = ownerUrl();
    if (!url) return;
    if (provider === "spotify" && onBrowseOwner) {
      cancelRestore();
      onBrowseOwner("spotify", url);
    } else void call("open_external_url", { url });
  }
  function shuffleAll() {
    if (!visibleTracks.length) return;
    const order = shuffled(visibleTracks);
    void playRows(order[0]!, order, 0, true);
  }
  function shuffled(rows: Track[]) {
    const order = [...rows];
    for (let i = order.length - 1; i > 0; i--) { const j = Math.floor(Math.random() * (i + 1)); [order[i], order[j]] = [order[j]!, order[i]!]; }
    return order;
  }
  function playAll() { if (visibleTracks.length) void playRows(visibleTracks[0]!, visibleTracks, 0); }
  /** Playing a row plays the whole list: pages not loaded yet join the end of the queue. */
  async function playRows(track: Track, list: Track[], index: number, shuffle = false) {
    // Playing a selection plays those songs only.
    const from = list.length === visibleTracks.length ? cursor : null, loaded = tracks, source = { provider, playlistId: playlistUrl };
    const view = { availability: downloadAvailability, query: filter, ...durationRange(minDuration, maxDuration), ...releaseArguments({ releaseFrom, releaseTo }) };
    const field = sort, direction = sortDirection;
    await onPlay?.(track, list, index);
    if (!from || !followQueue || !onContinueQueue) return;
    const arrange = (rows: Track[]) => sortTracks(filterTracks(rows, view), field, direction);
    // Playlist order simply grows at its end; a shuffle or another order has to place the later songs among the rest.
    const reorder = shuffle ? (all: Track[], played: readonly Track[]) => shuffled(all.filter(row => !played.includes(row)))
      : field === "sourceOrder" && direction === "asc" ? undefined
      : (all: Track[], played: readonly Track[]) => {
        const sorted = arrange(all), at = sorted.findIndex(row => row.id === played[played.length - 1]?.id);
        return sorted.slice(at + 1).filter(row => !played.some(other => other.id === row.id));
      };
    await queueRest({ queued: list, loaded, cursor: from, queue: followQueue(), append: onContinueQueue, reorder,
      nextPage: next => call<Page>("browse_remote_playlist", { ...source, cursor: next }),
      arrange });
  }
  function trackMeta(track: Track, index: number) {
    const provenance = track.provenance && typeof track.provenance === "object" ? track.provenance as Record<string, unknown> : {};
    const availability = typeof provenance.availability === "string" ? provenance.availability : track.localAvailability;
    const unavailable = provenance.available === false || availability === "unavailable" || availability === "none" || availability === "missing";
    const rowPosition = provenance.positionScope === "page" || typeof provenance.position !== "number"
      ? (tracks.indexOf(track) >= 0 ? tracks.indexOf(track) + 1 : index + 1)
      : provenance.position;
    const status = unavailable ? `Unavailable from ${provider === "spotify" ? "Spotify" : "YouTube"}` : "";
    const originalPosition = rowPosition === index + 1 ? "" : `Playlist position ${rowPosition}`;
    return [status, originalPosition].filter(Boolean).join(" · ");
  }
  function queueAll(mode: "append" | "next") {
    queueAnchor = null;
    if (!visibleTracks.length) return;
    if (onQueueTracks) void onQueueTracks(visibleTracks, mode);
    else {
      const action = mode === "next" ? onNext : onQueue;
      for (const track of visibleTracks) void action?.(track);
    }
  }
</script>

<section class="remote-playlist-detail" aria-labelledby="remote-playlist-detail-title" bind:this={scrollElement} use:onPageScroll={(top) => { scrollTop = top; }} onscroll={(event) => { scrollTop = (event.currentTarget as HTMLElement).scrollTop; }}>
  <header class="remote-detail-header playlist-header" class:one-row={oneRow}>
    {#if mobileBack}<div class="hero-back">{@render mobileBack()}</div>{/if}
    {#if showBack}<button class="remote-detail-back" onclick={() => { cancelRestore(); onBack(); }}>← Back to playlists</button>{/if}
    <div class="playlist-identity">
      <div class="playlist-hero-cover" aria-hidden="true"><PlaylistArtwork coverUrl={playlistCoverUrl} urls={playlistArtworkUrls} fallback="♫" /></div>
      <div class="playlist-title-copy">
        {#if !oneRow}<span class="playlist-kind">{provider === "spotify" ? "Spotify playlist" : "YouTube playlist"}</span>{/if}
        <h2 id="remote-playlist-detail-title" title={playlistTitle}>{playlistTitle || "Remote playlist"}</h2>
        {#if oneRow}{:else if ownerUrl()}<p class="playlist-creator">By <button class="creator-profile-link remote-detail-owner" aria-label={provider === "spotify" && onBrowseOwner ? `Browse ${page?.ownerName || "creator"} playlists` : `Open ${page?.ownerName || "creator"} profile in browser`} title={provider === "spotify" && onBrowseOwner ? `Browse ${page?.ownerName || "creator"} playlists` : `Open ${page?.ownerName || "creator"} profile in browser`} onclick={openOwner}>{page?.ownerName || "Open creator profile"}</button></p>{:else if page?.ownerName}<p class="playlist-creator">By {page.ownerName}</p>{/if}
        <!-- No "0 tracks" while nothing has been loaded. -->
        {#if !oneRow && summaryLine}<p class="playlist-summary">{summaryLine}</p>{/if}
      </div>
    </div>
    <CollectionActions class="remote-detail-actions header-actions" name={page?.title || "playlist"} disabled={!canPlayPlaylist || !visibleTracks.length} playTitle={`Play ${playScope}`} onPlay={playAll} onShuffle={oneRow ? undefined : shuffleAll}
      save={oneRow || webDevice.active?.guest ? undefined : { saved: false, label: "Save to Library", disabled: adding || !page, onToggle: () => void addToLibrary() }}
      onMore={canPlayPlaylist && (tracks.length || oneRow && page) ? button => { button.focus(); queueAnchor = button.getBoundingClientRect(); } : undefined} moreLabel="More playlist actions" />
    {#if playlistBackdrop}<img class="playlist-ambient" src={playlistBackdrop} alt="" aria-hidden="true" />{/if}
  </header>
  {#if queueAnchor}
    <ActionMenu label="Playlist actions" title={oneRow ? page?.title || knownTitle || "Remote playlist" : undefined} subtitle={oneRow ? [summaryLine, page?.ownerName ? `By ${page.ownerName}` : ""].filter(Boolean).join(" · ") : undefined} anchorRect={queueAnchor} onClose={() => queueAnchor = null}>
      {#if oneRow}
        <button disabled={!visibleTracks.length} onclick={() => { queueAnchor = null; shuffleAll(); }}><MenuIcon name="shuffle" /><span>Shuffle {playScope}</span></button>
        {#if !webDevice.active?.guest}<button disabled={adding || !page} onclick={() => { queueAnchor = null; void addToLibrary(); }}><MenuIcon name="plus" /><span>Save to Library</span></button>{/if}
        {#if ownerUrl()}<button onclick={() => { queueAnchor = null; openOwner(); }}><MenuIcon name="user" /><span>{provider === "spotify" && onBrowseOwner ? `Browse ${page?.ownerName || "creator"} playlists` : `Open ${page?.ownerName || "creator"} profile in browser`}</span></button>{/if}
      {/if}
      <button disabled={!visibleTracks.length} onclick={() => queueAll("next")}><MenuIcon name="play" /><span>Play {actionScope} next</span></button>
      <button disabled={!visibleTracks.length} onclick={() => queueAll("append")}><MenuIcon name="queue" /><span>Queue {actionScope}</span></button>
      {#if mobileListActions && hasPageOptions()}<button onclick={() => { queueAnchor = null; requestPageOptions(); }}><MenuIcon name="more" /><span>Page options…</span></button>{/if}
    </ActionMenu>
  {/if}
  <!-- Nothing to filter once a load has ended with no tracks. -->
  {#if tracks.length || loading || filter}
    <div class="remote-detail-tools sticky-toolbar compact-track-filter-bar" use:heroRow={Boolean(mobileBack)}>
      <ListHeader dock bind:value={filter} ariaLabel="Filter playlist tracks" listName={page?.title || "this playlist"} oninput={cancelRestore} spec={filterSpec} bind:filter={() => filterView, setFilterView} resultCount={visibleTracks.length} totalCount={!filter.trim() && page?.total != null && page.total > visibleTracks.length ? page.total : undefined} trailing={mobileListActions} />
    </div>
    <ListStatusLine spec={filterSpec} filter={filterView} shown={visibleTracks.length} onReset={setFilterView} />
  {/if}
  {#if loading}<p class="remote-detail-status" role="status">Loading playlist…</p>{/if}
  {#if error}<p class="remote-detail-error" role="alert">{cleanErrorText(error)}</p>{/if}
  {#if page?.publicPagingUnavailable}<p class="remote-detail-status">Spotify did not confirm a revision for this playlist. Only the first page is shown.</p>{/if}
  {#if (error || page?.publicPagingUnavailable) && spotifyExternalUrl}<p class="remote-detail-status"><a href={spotifyExternalUrl} target="_blank" rel="noreferrer">Open in Spotify</a></p>{/if}
  {#if notice}<p class="remote-detail-notice" role="status">{notice}</p>{/if}
  {#if adding && importProgress}<div class="remote-detail-progress" role="status"><span>Adding playlist · {progressCount()} of {importProgress.total ?? 1}</span><progress max={importProgress.total || 1} value={progressCount()}></progress><button onclick={() => void cancelImport()} disabled={cancelRequested}>{cancelRequested ? "Canceling…" : "Cancel import"}</button></div>{/if}
  {#if tracks.length}<TrackList presentation="playlist" scrollContainer={scrollElement} tracks={visibleTracks} selectionContext={`playlist:${provider}:${playlistUrl}`} selectionKeys={visibleOccurrences.map(row => String(row.sourceIndex))} selectionTracks={tracks} selectionTrackKeys={tracks.map((_, index) => String(index))} listLabel={`${page?.title || "Remote playlist"} tracks`} meta={trackMeta} onPlay={canPlayPlaylist && onPlay ? playRows : undefined} onQueue={canPlayPlaylist ? onQueue : undefined} onQueueSelected={canPlayPlaylist && onQueueTracks ? items => onQueueTracks(items, "append") : undefined} onNext={canPlayPlaylist ? onNext : undefined} onDownload={canPlayPlaylist ? onDownload : undefined} onFavorite={onFavorite} onPlaylist={onPlaylist} {onAddSelectedToPlaylist} onArtist={onArtist} onAlbum={onAlbum} onInfo={onInfo} onContext={onContext} {playingTrack} {bufferingTrack} {playingTrackId} {bufferingTrackId} {paused} />{:else if !loading && !error && page}<p class="remote-detail-status">{emptyStateMessage}</p>{/if}
  {#if cursor}<button class="remote-detail-more" use:autoPage={{key:`${cursor}:${tracks.length}`,enabled:!loadingMore&&!loading,onMore:() => browse(false)}} disabled={loadingMore} onclick={() => void browse(false)}>{loadingMore ? "Loading more…" : "Load more tracks"}</button>{/if}
  {#if page?.complete !== true && !page?.publicPagingUnavailable && !cursor}<button class="remote-detail-retry primary" disabled={loading || loadingMore} onclick={retryPlaylistBrowse}>{loading ? "Retrying playlist…" : "Retry loading playlist"}</button>{/if}
</section>

<style>
  .remote-playlist-detail { box-sizing:border-box; flex:1 1 0; min-width:0; min-height:0; height:auto; overflow:auto; display:flex; flex-direction:column; align-items:stretch; gap:8px; color:var(--text); container:remote-playlist / inline-size; }
  .remote-playlist-detail h2 { flex:1 1 220px; min-width:0; margin:0; overflow-wrap:anywhere; }
  .remote-detail-header { box-sizing:border-box; flex:none; min-width:0; min-height:0; height:auto; display:flex; flex-direction:row; flex-wrap:wrap; justify-content:flex-start; align-content:flex-start; gap:6px 12px; }
  .remote-detail-back,.remote-detail-owner { justify-self:start; padding:0; border:0; background:transparent; color:var(--accent,#8e9df2); font-size:11px; line-height:1.4; }
  .remote-detail-back { flex:0 0 100%; text-align:left; }
  .remote-detail-owner { flex:0 1 auto; }
  .remote-detail-tools { display:flex; flex:none; flex-wrap:wrap; align-items:center; align-content:flex-start; gap:6px; min-width:0; min-height:0; height:auto; }
  .remote-detail-more,.remote-detail-progress button { min-height:32px; height:auto; padding:6px 9px; font-size:11px; white-space:nowrap; }
  @container remote-playlist (max-width: 700px) {
    .remote-detail-header .playlist-identity { flex-basis:100%; align-items:flex-start; gap:12px; }
    :global(.remote-detail-actions) { flex-basis:100%; justify-content:flex-start; }
    .playlist-hero-cover { width:clamp(64px, 20cqi, 96px); flex-basis:clamp(64px, 20cqi, 96px); }
  }
  .remote-detail-tools { box-sizing:border-box; padding:4px 12px; }
  .remote-detail-tools > input { flex:1 1 240px; width:auto; min-width:160px; }
  .remote-detail-tools label { flex:0 0 auto; display:flex; flex-direction:row; align-items:center; gap:5px; margin:0; color:var(--muted); font-size:10px; white-space:nowrap; }
  .remote-detail-tools input,.remote-detail-tools select { box-sizing:border-box; align-self:center; height:34px; min-height:34px; max-height:34px; padding:6px 8px; font-size:12px; }
  .remote-detail-tools select { flex:none; min-width:130px; max-width:180px; height:auto; min-height:34px; max-height:none; padding:4px 8px; line-height:normal; }
  .remote-detail-tools label:nth-of-type(2) select { min-width:112px; }
  .remote-detail-status,.remote-detail-error,.remote-detail-notice { flex:none; margin:0; padding:0 12px; font-size:11px; line-height:1.4; overflow-wrap:anywhere; }
  .remote-detail-status { color:var(--muted); }
  .remote-detail-error { color:var(--danger,#d66); }
  .remote-detail-notice { color:var(--success,#5bab8a); }
  .remote-detail-progress { flex:none; display:grid; grid-template-columns:minmax(0,1fr) auto; gap:6px; align-items:center; padding:0 12px; color:var(--muted); font-size:11px; }
  .remote-detail-progress progress { grid-column:1 / -1; width:100%; }
  .remote-detail-more { align-self:center; }
  .remote-detail-retry { align-self:flex-start; width:auto; min-width:0; min-height:34px; height:auto; margin:0 12px; padding:5px 10px; font-size:12px; line-height:1.25; }
  .remote-playlist-detail :global(.shared-track-list) { flex:none; }
  .remote-detail-error::before { content: "✕ "; }
  .remote-detail-notice::before { content: "✓ "; }
</style>
