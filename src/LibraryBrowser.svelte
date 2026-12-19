<script lang="ts">
  import { gridCardPrefs } from "./lib/grid-card-prefs.svelte";
  /** The profile a tap on an artist family opens: explicitly saved first, then the one with the most saved tracks. */
  function bestArtistProfile<T extends { explicitlySaved?: boolean; trackCount?: number }>(profiles: T[]): T {
    return [...profiles].sort((a, b) => Number(Boolean(b.explicitlySaved)) - Number(Boolean(a.explicitlySaved)) || (b.trackCount ?? 0) - (a.trackCount ?? 0))[0]!;
  }
  import { albumOwnershipCounts } from "./lib/album-ownership.svelte";
  import ListGridToggle from "./ListGridToggle.svelte";
  import LetterScrubber from "./LetterScrubber.svelte";
  import { groupByLetter, sectionLetter, showLetterIndex } from "./lib/phone-list";
  import MenuIcon from "./MenuIcon.svelte";
  import { isPhone } from "./lib/phone.svelte";
  const phone = $derived(isPhone());
  import CompactAlbumCard from "./CompactAlbumCard.svelte";
  import { tick, onMount, onDestroy, untrack, type Snippet } from 'svelte';
  import ArtworkImage from './ArtworkImage.svelte';
  import type { ArtworkLookup } from './lib/visible-artwork';
  import ArtistBanner from './ArtistBanner.svelte';
  import CollectionActions from './CollectionActions.svelte';
  import { musicBrainzCover } from './lib/catalog-artwork';
  import TrackList from './TrackList.svelte';
  import InfoPopover from './InfoPopover.svelte';
  import LibrarySourcePicker from './LibrarySourcePicker.svelte';
  import ListHeader from './ListHeader.svelte';
  import AlbumDetailView from './AlbumDetailView.svelte';
  import LibraryComposers from './LibraryComposers.svelte';
  import type { ComposerArtistTarget } from './lib/classical-library';
  import LibraryBookmarks from './LibraryBookmarks.svelte';
  import LibraryNotes from './LibraryNotes.svelte';
  import AlbumNoteBadge from './AlbumNoteBadge.svelte';
  import type { SeekBookmarkMarker, TrackBookmark } from './lib/track-bookmarks';
  import LocalAlbumMatch from './LocalAlbumMatch.svelte';
  import { parseDurationBound } from './lib/track-sort';
  import { serverLibraryEntityId, subsonicArtworkDataUrl, subsonicTrackArtworkKey } from './lib/subsonic';
  import { groupLibraryEntities, initialLibraryBrowserState, LIBRARY_ORIGIN_OPTIONS, libraryOriginLabel, saveLibraryArtistGrouping, saveLibraryEntityLayouts, type LibraryArtistGrouping, type LibraryBrowserState, type LibraryEntity, type LibraryEntityGroup, type LibraryEntityPage } from './lib/library';
  import type { Track } from './lib/types';
  import type { LoudnessResourceIdentity } from './lib/loudness-normalization';
  let { browserState, mobileListActions, libraryServers = { jellyfin: false, subsonic: false }, showCatalogProviderFilter = false, call, onNavigate, onStateChange, onBrowse, onPlay, onQueue, onDownload, onFavorite, onPlaylist, onArtist, onAlbum, onContext, onAddSelectedToPlaylist, onDownloadAlbum, onSearchAlbumSoulseek, onSearchAlbumYouTube, soulseekSearchAvailable = false, onAddAlbumToPlaylist, onAnalyzeLoudness, playingTrack, bufferingTrack, bufferingTrackId = '', playbackFailed = false, paused = false, showProviderCounts = true, onPlayBookmark, onSaveBookmark, onOpenComposerArtist, onOpenAlbumArtist }: {
    mobileListActions?: Snippet;
    onPlayBookmark?: (bookmark: TrackBookmark) => void | Promise<void>;
    onSaveBookmark?: (bookmark: SeekBookmarkMarker, name: string, note: string) => Promise<unknown>;
    onOpenAlbumArtist?: (name: string, tracks: readonly Track[]) => void | Promise<void>;
    onOpenComposerArtist?: (name: string, target: ComposerArtistTarget, ids: { musicbrainz?: string | null; spotify?: string | null }) => void | Promise<void>;
    browserState: LibraryBrowserState;
    libraryServers?: { jellyfin: boolean; subsonic: boolean };
    showCatalogProviderFilter?: boolean;
    call: <T = unknown>(command: string, args?: Record<string, unknown>) => Promise<T>;
    onNavigate: (next: LibraryBrowserState) => void;
    onStateChange: (next: LibraryBrowserState) => void;
    onBrowse: (entry: LibraryEntity, familyProvider?: string | null) => void;
    onPlay: (track: Track, tracks: Track[], index: number, resource?: LoudnessResourceIdentity | null) => void | Promise<void>;
    onQueue: (tracks: Track[], mode: 'append' | 'next', resource?: LoudnessResourceIdentity | null) => void;
    onDownload: (track: Track) => void; onFavorite: (track: Track) => void; onPlaylist: (track: Track) => void;
    onArtist: (track: Track) => void; onAlbum: (track: Track) => void;
    onContext: (track: Track, event: MouseEvent) => void;
    onAddSelectedToPlaylist: (tracks: Track[]) => void;
    onDownloadAlbum?: (tracks: Track[]) => void | Promise<void>;
    onSearchAlbumYouTube?: (entry: LibraryEntity) => void;
    onSearchAlbumSoulseek?: (entry: LibraryEntity) => void | Promise<void>;
    soulseekSearchAvailable?: boolean;
    onAddAlbumToPlaylist?: (tracks: Track[], title: string) => void | Promise<void>;
    onAnalyzeLoudness?: (tracks: Track[], gapSeconds: number) => Promise<{ jobId: string; playbackTracks: Track[] }>;
    playingTrack?: Track | null; bufferingTrack?: Track | null; bufferingTrackId?: string; playbackFailed?: boolean; paused?: boolean; showProviderCounts?: boolean;
  } = $props();
  let items = $state<LibraryEntity[]>([]), tracks = $state<Track[]>([]), total = $state(0), loading = $state(false), error = $state(''), notice = $state('');
  let trackActionPending = $state(''), trackActionError = $state('');
  let scopeRevision = $state(0);
  let scrollElement: HTMLElement;
  let generation = 0;
  let trackActionGeneration = 0;
  const actionTrackLimit = 10000;
  let showLocalMatch=$state(false);
  const entityGroups = $derived(groupLibraryEntities(items));
  let albumChoices = $state<Record<string, string>>({});
  let listedSavedCounts = $state<Partial<Record<string, number>>>({});
  let expandedAlbum = $state<{ groupKey: string; editionId: string; tracks: Track[]; savedOnly: boolean; loading: boolean; error: string } | null>(null);
  let listedAlbumAction = $state<{ groupKey: string; busy: boolean; error: string } | null>(null);
  let albumDisclosureRequest = 0;
  let albumActionRequest = 0;
  let albumArtistRequest = 0;
  onDestroy(() => { albumArtistRequest++; });

  async function openAlbumArtist(
    entry: LibraryEntity,
    load: (isCurrent: () => boolean) => Promise<readonly Track[] | null | undefined>,
  ) {
    if (!onOpenAlbumArtist || !entry.artist.trim()) return;
    const request = ++albumArtistRequest;
    const key = queryKey;
    const isCurrent = () => request === albumArtistRequest && key === queryKey;
    const candidates = await load(isCurrent).catch(() => undefined);
    if (isCurrent()) await onOpenAlbumArtist(entry.artist, candidates ?? []);
  }

  function listedAlbumEdition(group: LibraryEntityGroup) {
    return group.entries.find(edition => edition.id === albumChoices[group.key]) ?? group.entries[0];
  }

  function showsServerAlbum(entry: LibraryEntity) {
    return (entry.provider === 'subsonic' || entry.provider === 'jellyfin') && browserState.entitySource !== '__saved__';
  }

  function knownSavedCount(entry: LibraryEntity) {
    return listedSavedCounts[entry.id] ?? (
      showsServerAlbum(entry) ? null : entry.trackCount
    );
  }

  const listedOwnership = albumOwnershipCounts(() => {
    if (!expandedAlbum?.tracks.length) return [];
    const entry = items.find(item => item.id === expandedAlbum?.editionId);
    return [{ key: expandedAlbum.editionId, tracks: expandedAlbum.tracks, total: entry?.totalTracks }];
  });

  function listedAlbumCount(entry: LibraryEntity) {
    const saved = knownSavedCount(entry);
    if (saved === null) return countLabel(entry.trackCount, 'server track');
    if (entry.totalTracks != null && entry.totalTracks > saved) {
      return `${saved} of ${countLabel(entry.totalTracks, 'track')} saved`;
    }
    return countLabel(saved, 'saved track');
  }

  function readListedEditionTracks(entry: LibraryEntity, isCurrent: () => boolean, savedOnly = true) {
    return readAllMatchingTracks({
      ...browserState, entity: entry, familyListingId: null, entitySource: savedOnly ? '__saved__' : '',
      query: '', sort: 'sourceOrder', descending: false, availability: 'all', minDuration: '', maxDuration: '',
    }, isCurrent);
  }

  async function showListedAlbumTracks(group: LibraryEntityGroup, entry: LibraryEntity) {
    const request = ++albumDisclosureRequest;
    const isCurrent = () => request === albumDisclosureRequest && expandedAlbum?.editionId === entry.id;
    const savedOnly = !showsServerAlbum(entry);
    expandedAlbum = { groupKey: group.key, editionId: entry.id, tracks: [], savedOnly, loading: true, error: '' };
    try {
      const tracks = await readListedEditionTracks(entry, isCurrent, savedOnly);
      if (tracks && isCurrent()) {
        if (savedOnly) listedSavedCounts = { ...listedSavedCounts, [entry.id]: tracks.length };
        expandedAlbum = { groupKey: group.key, editionId: entry.id, tracks, savedOnly, loading: false, error: '' };
      }
    } catch (cause) {
      if (isCurrent()) expandedAlbum = { groupKey: group.key, editionId: entry.id, tracks: [], savedOnly, loading: false, error: albumError(cause) };
    }
  }

  function toggleListedAlbum(group: LibraryEntityGroup, entry: LibraryEntity) {
    if (expandedAlbum?.groupKey !== group.key) void showListedAlbumTracks(group, entry);
    else { albumDisclosureRequest++; expandedAlbum = null; }
  }

  function chooseListedAlbum(group: LibraryEntityGroup, id: string) {
    const entry = group.entries.find(edition => edition.id === id);
    if (!entry) return;
    albumChoices = { ...albumChoices, [group.key]: id };
    if (listedAlbumAction?.groupKey === group.key) {
      albumActionRequest++;
      listedAlbumAction = null;
    }
    if (expandedAlbum?.groupKey === group.key) void showListedAlbumTracks(group, entry);
  }

  function albumError(cause: unknown) {
    return cause instanceof Error ? cause.message : String(cause);
  }

  async function runListedAlbumAction(group: LibraryEntityGroup, entry: LibraryEntity, action: (items: Track[]) => void | Promise<void>) {
    if (listedAlbumAction?.busy) return;
    const request = ++albumActionRequest;
    const isCurrent = () => request === albumActionRequest && listedAlbumEdition(group).id === entry.id;
    listedAlbumAction = { groupKey: group.key, busy: true, error: '' };
    try {
      const openAlbum = expandedAlbum;
      const visible = openAlbum?.editionId === entry.id && openAlbum.savedOnly && !openAlbum.loading && !openAlbum.error ? openAlbum.tracks : null;
      const resolved = visible ?? await readListedEditionTracks(entry, isCurrent);
      if (!isCurrent() || !resolved) return;
      listedSavedCounts = { ...listedSavedCounts, [entry.id]: resolved.length };
      if (!resolved.length) throw new Error('There are no saved tracks for this edition.');
      await action(resolved);
    } catch (cause) {
      if (isCurrent()) listedAlbumAction = { groupKey: group.key, busy: false, error: albumError(cause) };
    } finally {
      if (isCurrent() && listedAlbumAction?.busy) listedAlbumAction = null;
    }
  }

  function resetListedAlbums() {
    albumDisclosureRequest++;
    albumActionRequest++;
    expandedAlbum = null;
    listedAlbumAction = null;
    listedSavedCounts = {};
  }
  const localAlbumIds=$derived(browserState.entity?.kind==='album'?[...new Set([browserState.entity.id,...(browserState.entity.aliases??[])].filter(id=>id.startsWith('album:ref:local:')))]:[]);
  const trackView = $derived(Boolean(browserState.entity && (browserState.entity.kind === 'album' || browserState.section === 'tracks')));
  const albumDetailView = $derived(browserState.entity?.kind === 'album');
  const serverAlbumArtwork = $derived.by(() => {
    const album = browserState.entity;
    if (album?.kind !== 'album' || (album.provider !== 'subsonic' && album.provider !== 'jellyfin')) return undefined;
    const track = tracks.find(track => serverLibraryEntityId(track, 'album') === album.id);
    return track ? serverTrackArtworkLookup(track) : undefined;
  });
  function serverTrackArtworkLookup(track: Track): ArtworkLookup {
    return {
      key: subsonicTrackArtworkKey(track),
      load: () => call<string | null>(`get_${track.provider}_track_artwork`, { trackId: track.id }),
      validate: subsonicArtworkDataUrl,
    };
  }
  const worksView = $derived(browserState.tab === 'works' && !browserState.entity);
  const bookmarksView = $derived(browserState.tab === 'bookmarks' && !browserState.entity);
  const notesView = $derived(browserState.tab === 'notes' && !browserState.entity);
  const familyProvider = $derived.by(() => {
    if (!browserState.familyListingId || !tracks.length) return null;
    const provider = tracks[0]?.provider;
    return provider && tracks.every(track => track.provider === provider) ? provider : null;
  });
  const artistListView = $derived(browserState.tab === 'artists' && !browserState.entity);
  const combinationListView = $derived(artistListView && browserState.artistGrouping === 'credited');
  const entityLayout = $derived(artistListView ? browserState.artistLayout : browserState.albumLayout);
  const layoutLabel = $derived(artistListView ? 'artists' : 'albums');
  const letterIndexOn = $derived(!trackView && showLetterIndex(entityGroups.length, browserState.entitySort, entityLayout, phone));
  const letterSections = $derived(letterIndexOn ? groupByLetter(entityGroups, group => group.entries[0].name) : []);
  const letterStarts = $derived(new Map(letterSections.map(section => [section.items[0].key, section.letter])));
  const letterList = $derived(letterSections.map(section => section.letter));
  function jumpToLetter(letter: string) {
    const target = [...(scrollElement?.querySelectorAll<HTMLElement>('[data-letter]') ?? [])].find(el => el.dataset.letter === letter);
    if (target && scrollElement) scrollElement.scrollTop = target.offsetTop - scrollElement.offsetTop;
  }
  const albumSecondary = (edition: LibraryEntity) => phone && entityLayout === 'list' ? [edition.artist, edition.releaseDate?.slice(0, 4)].filter(Boolean).join(' · ') : edition.artist;
  const artistSecondary = (entry: LibraryEntity) => `${countLabel(entry.albumCount, 'album')} · ${countLabel(entry.trackCount, 'track')}`;
  function entityArtworkLookup(entry: LibraryEntity): ArtworkLookup | undefined {
    const provider = entry.provider;
    const id = entry.providerId;
    if (entry.artworkUrl || !id || !provider) return undefined;
    if (provider === 'subsonic' || provider === 'jellyfin') {
      const account = /^([a-f0-9]{64})\./.exec(id)?.[1];
      if (!account || entry.id !== `${entry.kind}:ref:${provider}:${id}`) return undefined;
      return {
        key: `server-entity-cover:${entry.id}`,
        load: async () => {
          // A provider portrait is unavailable through the server adapter.
          // Use album artwork only from this exact version or artist profile.
          const page = await call<{ tracks: Track[] }>('list_library_entity_tracks', {
            id: entry.id, familyListingId: null, query: '', sort: 'sourceOrder', descending: false,
            availability: 'all', minDuration: null, maxDuration: null, limit: entry.kind === 'album' ? 1 : 8, offset: 0,
          });
          const key = (value: string) => value.trim().normalize('NFC').toLowerCase();
          const track = page.tracks.find(track => {
            if (track.provider !== provider || !track.providerId.startsWith(`${account}.`)) return false;
            if (entry.kind === 'album') return serverLibraryEntityId(track, 'album') === entry.id;
            if (!id.includes('.metadata.') && serverLibraryEntityId(track, 'artist') !== entry.id) return false;
            return Boolean(track.album?.trim()) && key(track.albumArtist?.trim() || track.artist) === key(entry.name);
          });
          return track ? call<string | null>(`get_${provider}_track_artwork`, { trackId: track.id }) : null;
        },
        validate: subsonicArtworkDataUrl,
      };
    }
    if (entry.kind !== 'artist') return undefined;
    const providerIds: Record<string, RegExp> = {
      spotify: /^[A-Za-z0-9]{22}$/,
      discogs: /^[0-9]{1,20}$/,
      musicbrainz: /^[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}$/i,
    };
    if (!providerIds[provider]?.test(id)) return undefined;
    return {
      key: `artist:${provider}:${id}`,
      load: async () => (await call<{ imageUrl?: string | null }>('get_artist_artwork', { artist: { provider, id } }))?.imageUrl ?? null,
    };
  }
  function countLabel(count: number, singular: string, plural = `${singular}s`) {
    return `${count} ${count === 1 ? singular : plural}`;
  }
  function artistSourceLabel(provider: string | null | undefined) {
    return provider === 'local' ? 'Local library' : libraryOriginLabel(provider, 'Local library');
  }
  function setEntityLayout(layout: 'grid' | 'list') {
    const next = artistListView ? { ...browserState, artistLayout: layout } : { ...browserState, albumLayout: layout };
    saveLibraryEntityLayouts({ artistLayout: next.artistLayout, albumLayout: next.albumLayout });
    onStateChange(next);
  }
  function change(patch: Partial<LibraryBrowserState>) {
    const next = { ...browserState, ...patch, scroll: 0, loadedCount: 200 };
    if (patch.section && patch.section !== browserState.section) onNavigate(next);
    else onStateChange(next);
  }
  function setArtistGrouping(artistGrouping: LibraryArtistGrouping) {
    saveLibraryArtistGrouping(artistGrouping);
    change({ artistGrouping });
  }
  function open(entry: LibraryEntity) { onNavigate({ ...initialLibraryBrowserState(), tab: browserState.tab, entity: entry, section: 'albums', entitySource: browserState.entitySource === '__saved__' ? '__saved__' : '' }); }

  function handleArtistProfileChooser(event: MouseEvent | KeyboardEvent) {
    if (event.defaultPrevented) return;
    const close = event instanceof KeyboardEvent && event.key === 'Escape';
    if (event instanceof KeyboardEvent && !close && event.key !== 'ContextMenu' && !(event.shiftKey && event.key === 'F10')) return;

    const target = event.currentTarget as HTMLElement;
    const chooser = target instanceof HTMLDetailsElement ? target : target.querySelector<HTMLDetailsElement>(':scope > details');
    if (!chooser || (close && !chooser.open)) return;
    event.preventDefault();
    event.stopPropagation();
    if (!close && chooser.open) return;
    chooser.open = !close;
    chooser.querySelector('summary')?.focus({ preventScroll: true });
  }
  function trackQueryArgs(snapshot: LibraryBrowserState, limit: number, offset: number) {
    return { id: snapshot.entity!.id, familyListingId: snapshot.familyListingId, query: snapshot.query, sort: snapshot.sort, descending: snapshot.descending, availability: snapshot.availability, minDuration: parseDurationBound(snapshot.minDuration), maxDuration: parseDurationBound(snapshot.maxDuration), limit, offset,
      ...(snapshot.entitySource === '__saved__' && { savedOnly: true }) };
  }
  function filteredEntitySource(source: string): string | null {
    if (!source) return null;
    if (source === '__saved__' || source === 'none' || source.split(',').every(id => ['saved', 'jellyfin', 'subsonic'].includes(id))) return source;
    return null;
  }
  async function load(snapshot: LibraryBrowserState, append = false, key = queryKey) {
    const request = ++generation;
    const isCurrent = () => request === generation && key === queryKey;
    if (!isCurrent()) return;
    loading = true; error = '';
    if (!append) { items = []; tracks = []; total = 0; }
    try {
      const offset = append ? (trackView ? tracks.length : items.length) : 0;
      const limit = 200;
      const wanted = append ? offset + limit : Math.max(limit, snapshot.loadedCount);
      const nextItems: LibraryEntity[] = append ? [...items] : [];
      const nextTracks: Track[] = append ? [...tracks] : [];
      let nextTotal = 0;
      const readPage = async (start: number): Promise<{ items?: LibraryEntity[]; tracks?: Track[]; total: number }> => {
        if (snapshot.entity && (snapshot.entity.kind === 'album' || snapshot.section === 'tracks')) {
          return call<{ tracks: Track[]; total: number }>('list_library_entity_tracks', trackQueryArgs(snapshot, limit, start));
        }
        const kind = !snapshot.entity && snapshot.tab === 'artists' ? 'artist' : 'album';
        return call<LibraryEntityPage>('list_library_entities', {
          kind, artistId: snapshot.entity?.id ?? null, query: snapshot.query,
          source: filteredEntitySource(snapshot.entitySource), ...(showCatalogProviderFilter && snapshot.entityAddedFrom ? { addedFrom: snapshot.entityAddedFrom } : {}), year: snapshot.entityYear || null,
          sort: snapshot.entitySort, descending: snapshot.entityDescending, limit, offset: start,
          ...(kind === 'artist' ? { artistGrouping: snapshot.artistGrouping } : {}),
        });
      };
      const take = (page: { items?: LibraryEntity[]; tracks?: Track[]; total: number }) => {
        if (page.items) nextItems.push(...page.items); else nextTracks.push(...(page.tracks ?? []));
        nextTotal = page.total;
      };
      // The first page tells the total; when a longer list is being restored, the pages after it are
      // requested side by side (each sequential page is a full round trip on a slow link).
      take(await readPage(offset));
      if (!isCurrent()) return;
      const starts: number[] = [];
      for (let start = offset + limit; start < wanted && start < nextTotal; start += limit) starts.push(start);
      for (let i = 0; i < starts.length; i += 6) {
        const pages = await Promise.all(starts.slice(i, i + 6).map(readPage));
        if (!isCurrent()) return;
        for (const page of pages) take(page);
      }
      if (!isCurrent()) return;
      items = nextItems; tracks = nextTracks; total = nextTotal;
      await tick();
      if (!append && isCurrent() && scrollElement) scrollElement.scrollTop = snapshot.scroll;
    } catch (reason) { if (isCurrent()) error = reason instanceof Error ? reason.message : String(reason); }
    finally { if (isCurrent()) loading = false; }
  }
  async function readAllMatchingTracks(snapshot: LibraryBrowserState, isCurrent: () => boolean): Promise<Track[] | null> {
    if (!snapshot.entity || (snapshot.entity.kind !== 'album' && snapshot.section !== 'tracks')) {
      throw new Error('Open a saved album or artist track view before using these actions.');
    }
    const limit = 200;
    const all: Track[] = [];
    let expectedTotal: number | null = null;
    let expectedRevision: string | null = null;
    const isServer = snapshot.entity.provider === 'subsonic' || snapshot.entity.provider === 'jellyfin';
    const serverTrackIds = new Set<string>();
    for (let offset = 0; expectedTotal === null || offset < expectedTotal; offset += limit) {
      if (!isCurrent()) return null;
      const page = await call<{ tracks: Track[]; total: number; snapshotId?: string }>('list_library_entity_tracks', trackQueryArgs(snapshot, limit, offset));
      if (!isCurrent()) return null;
      if (expectedTotal === null) {
        expectedTotal = page.total;
        expectedRevision = page.snapshotId ?? null;
        if (expectedTotal > actionTrackLimit) {
          throw new Error(`This action supports up to ${actionTrackLimit.toLocaleString()} matching tracks. Narrow the filters and try again.`);
        }
      } else if (page.total !== expectedTotal || (page.snapshotId ?? null) !== expectedRevision) {
        throw new Error('The track list changed while loading. Try again.');
      }
      if (isServer) {
        for (const track of page.tracks) {
          if (serverTrackIds.has(track.id)) throw new Error('The server track list changed while loading. Try again.');
          serverTrackIds.add(track.id);
        }
      }
      const expectedPageLength = Math.min(limit, Math.max(0, expectedTotal - offset));
      if (page.tracks.length !== expectedPageLength) {
        throw new Error('Could not load every matching saved track. Nothing was queued or played; try again.');
      }
      all.push(...page.tracks);
    }
    return all;
  }
  async function resolveAlbumTracks(): Promise<Track[]> {
    const request = trackActionGeneration;
    const snapshotKey = queryKey;
    const isCurrent = () => request === trackActionGeneration && snapshotKey === queryKey;
    const entry = browserState.entity;
    if (!entry || entry.kind !== 'album') throw new Error('Open a saved album before using album-wide actions.');
    const canonicalSnapshot = { ...browserState, query: '', sort: 'sourceOrder', descending: false, availability: 'all', minDuration: '', maxDuration: '' };
    const all = await readAllMatchingTracks(canonicalSnapshot, isCurrent);
    if (!isCurrent() || !all) throw new Error('The saved album view changed while loading. Try again.');
    if (!all.length) throw new Error('There are no saved tracks in this album scope.');
    return all;
  }
  async function analyzeCompleteSavedAlbum(items: Track[], gapSeconds: number) {
    const entry = browserState.entity;
    if (items.length < 2) throw new Error('At least two saved album tracks are required for analysis.');
    if (!entry || entry.kind !== 'album' || entry.totalTracks == null || items.length !== entry.totalTracks) {
      throw new Error('The complete album tracklist is no longer saved. Refresh the Library after saving the missing tracks, then retry analysis.');
    }
    if (!onAnalyzeLoudness) throw new Error('Album loudness analysis is unavailable.');
    return await onAnalyzeLoudness(items, gapSeconds);
  }
  async function runTrackAction(action: 'play' | 'shuffle' | 'queue') {
    const request = ++trackActionGeneration;
    const snapshot = { ...browserState };
    const snapshotKey = queryKey;
    const isCurrent = () => request === trackActionGeneration && snapshotKey === queryKey;
    trackActionPending = action;
    trackActionError = '';
    try {
      const all = await readAllMatchingTracks(snapshot, isCurrent);
      if (!isCurrent() || !all?.length) return;
      if (action === 'shuffle') {
        const order = [...all];
        for (let i = order.length - 1; i > 0; i--) { const j = Math.floor(Math.random() * (i + 1)); [order[i], order[j]] = [order[j]!, order[i]!]; }
        await onPlay(order[0]!, order, 0);
      } else if (action === 'play') await onPlay(all[0]!, all, 0);
      else onQueue(all, 'append');
    } catch (reason) {
      if (isCurrent()) trackActionError = reason instanceof Error ? reason.message : String(reason);
    } finally {
      if (request === trackActionGeneration) trackActionPending = '';
    }
  }
  const headerListName = $derived(trackView ? 'saved tracks' : browserState.entity ? 'albums' : browserState.tab === 'artists' ? 'artists' : 'albums');
  // Scroll, pagination progress, and transient actions do not change the query.
  const queryKey = $derived(JSON.stringify([
    browserState.tab, browserState.entity?.id, browserState.entity?.kind, browserState.section,
    browserState.query, browserState.sort, browserState.descending, browserState.availability,
    browserState.minDuration, browserState.maxDuration, browserState.familyListingId,
    filteredEntitySource(browserState.entitySource), showCatalogProviderFilter ? browserState.entityAddedFrom : null,
    browserState.entityYear, browserState.entitySort, browserState.entityDescending,
    artistListView ? browserState.artistGrouping : null,
  ]));
  // A text-only change is applied after a short pause so typing does not run one backend scan per keystroke.
  let lastLoadedQuery: string | null = null;
  $effect(() => {
    const key = queryKey;
    return untrack(() => {
      trackActionGeneration++;
      trackActionPending = '';
      trackActionError = '';
      resetListedAlbums();
      let timer: ReturnType<typeof setTimeout> | undefined;
      if (!worksView && !bookmarksView && !notesView) {
        const snapshot = { ...browserState };
        const typed = lastLoadedQuery !== null && snapshot.query !== lastLoadedQuery && snapshot.query.trim() !== '';
        lastLoadedQuery = snapshot.query;
        if (snapshot.scroll === 0 && scrollElement) scrollElement.scrollTop = 0;
        if (typed && import.meta.env.MODE !== 'test') {
          items = []; tracks = []; total = 0; loading = true; error = '';
          timer = setTimeout(() => {
            if (key === queryKey) void load(snapshot, false, key);
          }, 220);
        } else void load(snapshot, false, key);
      }
      return () => {
        if (timer) clearTimeout(timer);
        generation++;
        trackActionGeneration++;
      };
    });
  });
  onMount(() => {
    const refresh = () => { if (worksView || bookmarksView || notesView) return; scopeRevision++; trackActionGeneration++; trackActionPending = ''; trackActionError = ''; resetListedAlbums(); void load({ ...browserState }); };
    window.addEventListener('library-changed', refresh);
    // The backend rebuilt stale artists/albums in the background; show the new projection.
    window.addEventListener('library-entities-refreshed', refresh);
    return () => { generation++; trackActionGeneration++; window.removeEventListener('library-changed', refresh); window.removeEventListener('library-entities-refreshed', refresh); };
  });
  async function removeSave() {
    const entry = browserState.entity;
    if (!entry) return;
    try {
      await call('remove_library_entity_save', { id: entry.id });
      notice = 'Save removed. Saved tracks are kept, so this entry remains while it contains saved music.';
      onNavigate({ ...initialLibraryBrowserState(), tab: browserState.tab });
      window.dispatchEvent(new Event('library-changed'));
    } catch (reason) { error = String(reason); }
  }
</script>

<section class="library-browser" aria-label="Saved library" bind:this={scrollElement} onscroll={() => onStateChange({ ...browserState, scroll: scrollElement.scrollTop })}>
  {#if notesView}
    <LibraryNotes query={browserState.query} onQuery={query => change({ query })} {mobileListActions} />
  {:else if bookmarksView}
    <LibraryBookmarks {call} {libraryServers} entitySource={browserState.entitySource} onEntitySource={entitySource => change({ entitySource })} query={browserState.query} onQuery={query => change({ query })} onPlayBookmark={bookmark => onPlayBookmark?.(bookmark)} {onSaveBookmark} {mobileListActions} />
  {:else if worksView}
    <LibraryComposers {call} {browserState} {libraryServers} {showCatalogProviderFilter} {onOpenComposerArtist} {mobileListActions} onStateChange={onStateChange}
      onQueueRecordings={onQueue} onDownloadTracks={items => onDownloadAlbum?.(items)}
      onNavigate={next => { scrollElement.scrollTop = 0; onNavigate(next); }}
      trackActions={{ onPlay, onDownload, onFavorite, onPlaylist, onArtist, onAlbum, onContext, onAddSelectedToPlaylist, onQueue: track => onQueue([track], 'append'),
        onNext: track => onQueue([track], 'next'), playingTrack, bufferingTrack, bufferingTrackId, playbackFailed, paused, showProviderCounts }} />
  {:else}
  {#if browserState.entity?.kind === 'artist'}
    {@const isCombination = browserState.entity.id.startsWith('artist:combination:')}
    {@const entry = browserState.entity}
    <ArtistBanner class="entity-header" name={entry.name} label={isCombination ? 'Credited combination' : 'Library artist'} artworkUrl={entry.artworkUrl} artworkLookup={entityArtworkLookup(entry)}>
      {#snippet actions()}
        {#if !isCombination}<button onclick={() => onBrowse(browserState.entity!)}>Browse catalog</button>{/if}
        {#if browserState.entity?.explicitlySaved}<button class="danger" onclick={() => void removeSave()}>Remove artist save</button>{/if}
      {/snippet}
    </ArtistBanner>
  {/if}
  {#snippet controlsBar()}<div class="controls">
    {#if artistListView}
      <select aria-label="Artist grouping" value={browserState.artistGrouping} onchange={event => setArtistGrouping(event.currentTarget.value === 'credited' ? 'credited' : 'individual')}>
        <option value="individual">Individual artists</option>
        <option value="credited">Credited combinations</option>
      </select>
    {/if}
    {#if trackView}<select aria-label="Sort saved tracks" value={browserState.sort} onchange={event => change({ sort: event.currentTarget.value })}><option value="sourceOrder">Disc / track order</option><option value="title">Title</option><option value="artist">Artist</option><option value="album">Album</option><option value="releaseDate">Release date</option><option value="duration">Duration</option></select><button aria-label="Toggle saved track sort direction" onclick={() => change({ descending: !browserState.descending })}>{browserState.descending ? 'Descending' : 'Ascending'}</button><select aria-label="Saved track availability" value={browserState.availability} onchange={event => change({ availability: event.currentTarget.value })}><option value="all">All recordings</option><option value="local">On this device</option><option value="not-local">Not on this device</option></select><input aria-label="Minimum saved track duration" placeholder="From mm:ss" value={browserState.minDuration} oninput={event => change({ minDuration: event.currentTarget.value })} /><input aria-label="Maximum saved track duration" placeholder="To mm:ss" value={browserState.maxDuration} oninput={event => change({ maxDuration: event.currentTarget.value })} />{:else}<LibrarySourcePicker entity value={browserState.entitySource} servers={libraryServers} onchange={entitySource => change({ entitySource })} />{#if showCatalogProviderFilter}<label class="library-source-filter">Added from<select aria-label={browserState.tab === 'artists' && !browserState.entity ? 'Filter artists by source' : 'Filter albums by source'} value={browserState.entityAddedFrom ?? ""} onchange={event => change({ entityAddedFrom: event.currentTarget.value })}><option value="">All origins</option>{#each LIBRARY_ORIGIN_OPTIONS as origin (origin.id)}<option value={origin.id}>{origin.label}</option>{/each}</select></label>{/if}{#if browserState.tab !== 'artists' || browserState.entity}<input aria-label="Filter albums by year" inputmode="numeric" maxlength="4" placeholder="Year (YYYY)" value={browserState.entityYear} oninput={event => change({ entityYear: event.currentTarget.value.replace(/\D/g, '').slice(0, 4) })} />{/if}<select aria-label="Sort saved albums and artists" value={browserState.entitySort} onchange={event => change({ entitySort: event.currentTarget.value as LibraryBrowserState['entitySort'] })}><option value="name">Name</option><option value="artist">Artist</option><option value="year">Year</option><option value="source">Source</option><option value="tracks">Saved tracks</option></select><button aria-label="Toggle album and artist sort direction" onclick={() => change({ entityDescending: !browserState.entityDescending })}>{browserState.entityDescending ? 'Descending' : 'Ascending'}</button>{/if}
    {#if phone && !trackView}<ListGridToggle value={entityLayout} itemLabel={layoutLabel} groupLabel="Library layout" onchange={setEntityLayout} />{/if}
  </div>{/snippet}
  {#snippet rowTrailing()}{@render mobileListActions?.()}{#if !phone && !trackView}<ListGridToggle value={entityLayout} itemLabel={layoutLabel} groupLabel="Library layout" onchange={setEntityLayout} />{/if}{/snippet}
  {#if !albumDetailView}
    <div class="library-filter-bar">
      <ListHeader dock bind:value={() => browserState.query, value => change({ query: value })} listName={headerListName} ariaLabel={trackView ? 'Filter saved tracks' : browserState.entity ? 'Filter saved albums' : browserState.tab === 'artists' ? 'Filter saved artists' : 'Filter saved albums'} options={controlsBar} trailing={rowTrailing}
      activeCount={trackView
        ? Number(browserState.availability !== "all") + Number(parseDurationBound(browserState.minDuration) !== null || parseDurationBound(browserState.maxDuration) !== null)
        : Number(Boolean(browserState.entitySource)) + Number(Boolean(showCatalogProviderFilter && browserState.entityAddedFrom)) + Number(Boolean(!artistListView && browserState.entityYear))}
      onClear={() => trackView
        ? change({ availability: "all", minDuration: "", maxDuration: "" })
        : change({ entitySource: "", entityAddedFrom: "", entityYear: "" })} />
    </div>
    {#if browserState.entity?.kind === 'artist'}
    <nav class="section-switcher" aria-label="Library artist sections"><button aria-pressed={browserState.section === 'albums'} onclick={() => change({ section: 'albums' })}>Albums</button><button aria-pressed={browserState.section === 'tracks'} onclick={() => change({ section: 'tracks' })}>All tracks</button></nav>
    {/if}
    {#if phone}<span class="phone-list-count">{total} {total === 1 ? 'item' : 'items'}</span>{/if}
  {/if}
  {#if !albumDetailView}
    {#if notice}<p role="status">{notice}</p>{/if}
    {#if error}<p role="alert">{error}</p><button onclick={() => void load({ ...browserState })}>Retry</button>{/if}
    {#if trackActionError}<p role="alert">{trackActionError}</p>{/if}
    {#if trackActionPending}<p role="status">Loading all matching saved tracks before {trackActionPending === 'play' ? 'playback' : 'queueing'}…</p>{/if}
    {#if loading}<p role="status">Loading saved music…</p>{/if}
    {#if !loading && !error && !total}<p>{combinationListView ? 'No credited combinations match this view.' : 'No saved music here yet.'}{#if browserState.entity && !browserState.entity.id.startsWith('artist:combination:')} Browse the catalog to find music to save.{/if}</p>{/if}
  {/if}
  {#if albumDetailView}
    {@const album = browserState.entity!}
    {@const serverAlbum = album.provider === 'subsonic' || album.provider === 'jellyfin'}
    {@const completeServerView = serverAlbum && browserState.entitySource !== '__saved__'}
    {@const albumArtistTrack = serverAlbum ? tracks.find(track => track.artist.trim() === album.artist.trim()) : undefined}
    {@const fullySaved = album.totalTracks != null && album.trackCount === album.totalTracks}
    {@const albumProvider = album.provider || familyProvider}
    {@const providerLabel = albumProvider ? `${albumProvider[0]!.toUpperCase()}${albumProvider.slice(1)}` : 'Saved library'}
    {@const hasSpotifyAlbumId = album.provider === 'spotify' && typeof album.providerId === 'string' && /^[A-Za-z0-9]{22}$/.test(album.providerId)}
    {@const inferredSpotifyFamily = browserState.familyListingId && familyProvider === 'spotify'}
    {#snippet removeAlbumAction()}
      <button class="danger" onclick={() => void removeSave()}>Remove album save</button>
    {/snippet}
    <AlbumDetailView
      {mobileListActions}
      moreActions={album.explicitlySaved ? removeAlbumAction : undefined}
      metadata={{ title: album.name, artist: album.artist, year: album.releaseDate?.slice(0, 4), artworkUrl: album.artworkUrl, sourceLabel: providerLabel, sourceUrl: album.sourceUrl, scopeLabel: serverAlbum ? null : album.explicitlySaved ? 'Saved album' : inferredSpotifyFamily && !hasSpotifyAlbumId ? 'Saved tracks · Spotify album identity not linked' : 'Saved tracks from catalog album', trackCountLabel: `${countLabel(album.trackCount, serverAlbum ? 'track' : 'saved track')}${total !== album.trackCount ? ` · ${tracks.length} of ${total} matching tracks loaded` : ` · ${tracks.length} loaded`}${album.totalTracks != null && album.trackCount < album.totalTracks ? ` · ${album.trackCount} of ${countLabel(album.totalTracks, 'catalog track')} saved` : ''}` }}
      artworkLookup={serverAlbumArtwork}
      onArtistClick={serverAlbum
        ? albumArtistTrack ? () => onArtist(albumArtistTrack) : undefined
        : onOpenAlbumArtist ? () => void openAlbumArtist(album, () => resolveAlbumTracks()) : undefined}
      albumTracks={tracks} actionTrackCount={album.trackCount} resolveAlbumTracks={resolveAlbumTracks} analysisScopeComplete={fullySaved} analysisIdentity={`${album.id}:${album.trackCount}:${album.totalTracks ?? 'unknown'}:${scopeRevision}`}
      ownsScroll={false} loading={loading} visibleTrackCount={total} loadingMessage="Loading saved tracks…" emptyMessage="No saved tracks match this filter. Album actions still use the full saved scope."
      playAlbumLabel={fullySaved || completeServerView ? '▶ Play album' : '▶ Play saved tracks'} queueAlbumLabel={fullySaved || completeServerView ? '＋ Queue album' : '＋ Queue saved tracks'} downloadAlbumLabel={fullySaved || completeServerView ? 'Download album' : 'Download saved tracks'}
      onPlayAlbum={(items, resource) => onPlay(items[0]!, items, 0, resource)} onQueueAlbum={(items, resource) => onQueue(items, 'append', resource)}
      onDownloadAlbum={onDownloadAlbum} onSearchAlbumYouTube={onSearchAlbumYouTube ? () => onSearchAlbumYouTube?.(album) : undefined} onSearchAlbumSoulseek={() => onSearchAlbumSoulseek?.(album)} soulseekSearchAvailable={soulseekSearchAvailable}
      onAddAlbumToPlaylist={onAddAlbumToPlaylist} onAnalyzeLoudness={fullySaved && album.trackCount >= 2 && onAnalyzeLoudness ? analyzeCompleteSavedAlbum : undefined}
      filterValue={browserState.query} onFilterChange={query => change({ query })} sortValue={browserState.sort} sortOptions={[{ value: 'sourceOrder', label: 'Disc / track order' }, { value: 'title', label: 'Title' }, { value: 'artist', label: 'Artist' }, { value: 'album', label: 'Album' }, { value: 'releaseDate', label: 'Release date' }, { value: 'duration', label: 'Duration' }]} onSortChange={sort => change({ sort })}
      sortDirection={browserState.descending ? 'desc' : 'asc'} onDirectionChange={direction => change({ descending: direction === 'desc' })} availabilityValue={browserState.availability} availabilityOptions={[{ value: 'all', label: 'All recordings' }, { value: 'local', label: 'On this device' }, { value: 'not-local', label: 'Not on this device' }]} onAvailabilityChange={availability => change({ availability })}
      minDuration={browserState.minDuration} maxDuration={browserState.maxDuration} onDurationChange={(minDuration, maxDuration) => change({ minDuration, maxDuration })}
      trackListProps={{ tracks, position: (_, index) => index + 1, onPlay, onDownload, onFavorite, onPlaylist, onArtist, onAlbum, onContext, onAddSelectedToPlaylist, onQueue: track => onQueue([track], 'append'), onQueueSelected: items => onQueue(items, 'append'), onNext: track => onQueue([track], 'next'), playingTrack, bufferingTrack, bufferingTrackId, playbackFailed, paused, listLabel: 'Saved album tracks', selectionContext: `library:${album.id}` }}
    >
      {#snippet headerActions()}{#if !serverAlbum}<button onclick={() => onBrowse(album, familyProvider)}>{inferredSpotifyFamily && !hasSpotifyAlbumId ? 'Find complete album' : 'Browse catalog'}</button>{/if}{#if localAlbumIds.length}<button onclick={() => showLocalMatch = true}>Match local files</button>{/if}{/snippet}
      {#snippet scopeHelp()}
        <InfoPopover label="About saved album tracks">
          <p>Album actions include all saved tracks in disc and track order, even when the list is filtered.</p>
          {#if !fullySaved}<p>Album loudness analysis requires the complete album. {album.totalTracks == null ? 'The catalog track count is unknown.' : `${album.trackCount} of ${album.totalTracks} catalog tracks are saved.`}</p>{/if}
        </InfoPopover>
      {/snippet}
      {#snippet notices()}{#if notice}<p role="status">{notice}</p>{/if}{#if error}<p role="alert">{error}</p><button onclick={() => void load({ ...browserState })}>Retry</button>{/if}{#if trackActionError}<p role="alert">{trackActionError}</p>{/if}{#if loading}<p role="status">Loading saved music…</p>{/if}{/snippet}
    </AlbumDetailView>
  {:else if trackView}
    <div class="controls"><CollectionActions name={browserState.entity?.name ?? 'saved tracks'} playTitle="Play saved tracks" disabled={!total || Boolean(trackActionPending)} busy={trackActionPending === 'play'} onPlay={() => void runTrackAction('play')} onShuffle={() => void runTrackAction('shuffle')} /><button disabled={!total || Boolean(trackActionPending)} onclick={() => void runTrackAction('queue')}>Queue saved tracks</button><small>{tracks.length} of {total} saved tracks loaded</small></div>
    <TrackList showProviderCounts={showProviderCounts && browserState.entity?.kind === "artist"} presentation="playlist" position={(_, index) => index + 1} {tracks} {onPlay} {onDownload} {onFavorite} {onPlaylist} {onArtist} {onAlbum} {onContext} {onAddSelectedToPlaylist} onQueue={track => onQueue([track], 'append')} onQueueSelected={items => onQueue(items, 'append')} onNext={track => onQueue([track], 'next')} {playingTrack} {bufferingTrack} {bufferingTrackId} {playbackFailed} {paused} listLabel="Saved tracks" selectionContext={`library:${browserState.entity?.id}`} />
  {:else}
    <!-- TODO(W7): this count moves into the Sort & filter status line; kept for screen readers only. -->
    <small class="sr-only">{items.length} of {total} {combinationListView ? 'credited combinations' : artistListView ? 'artists' : 'albums'} · {countLabel(entityGroups.length, 'card')}</small>
    <div class="entity-grid" style:--grid-card-min={`${gridCardPrefs.minWidth}px`} class:album-grid={!artistListView && entityLayout === 'grid'} class:entity-list={entityLayout === 'list'}>{#each entityGroups as group (group.key)}
      {@const entry = group.entries[0]}
      {#if letterStarts.get(group.key)}<h3 class="phone-letter-head" data-letter={letterStarts.get(group.key)}>{letterStarts.get(group.key)}</h3>{/if}
      {#if entry.kind === 'album'}
        {@const edition = listedAlbumEdition(group)}
        {@const sourceCount = new Set(group.entries.map(version => version.provider ?? '')).size}
        {@const openAlbum = expandedAlbum?.groupKey === group.key && expandedAlbum.editionId === edition.id ? expandedAlbum : null}
        {@const action = listedAlbumAction?.groupKey === group.key ? listedAlbumAction : null}
        {@const cannotAct = (knownSavedCount(edition) ?? 0) === 0 || Boolean(listedAlbumAction?.busy)}
        <CompactAlbumCard class={group.entries.length > 1 ? 'entity-card album-family' : 'entity-card'} layout={entityLayout} quietMeta={edition.releaseDate?.slice(0, 4) ?? ''} sourceBadge={edition.provider && edition.provider !== 'local' ? artistSourceLabel(edition.provider) : ''}
          actions={{
            play: { run: () => void runListedAlbumAction(group, edition, rows => onPlay(rows[0], rows, 0)), disabled: cannotAct },
            next: { run: () => void runListedAlbumAction(group, edition, rows => onQueue(rows, 'next')), disabled: cannotAct },
            queue: { run: () => void runListedAlbumAction(group, edition, rows => onQueue(rows, 'append')), disabled: cannotAct },
            playlist: onAddAlbumToPlaylist ? { run: () => void runListedAlbumAction(group, edition, rows => onAddAlbumToPlaylist?.(rows, edition.name)), disabled: cannotAct } : undefined,
            open: () => open(edition),
            artist: onOpenAlbumArtist && edition.provider !== 'jellyfin' && edition.provider !== 'subsonic' ? () => void openAlbumArtist(edition, isCurrent => readListedEditionTracks(edition, isCurrent)) : undefined,
            source: edition.sourceUrl ? () => { window.open(edition.sourceUrl!, '_blank', 'noopener,noreferrer'); } : undefined,
            download: onDownloadAlbum ? { run: () => void runListedAlbumAction(group, edition, rows => onDownloadAlbum?.(rows)), disabled: cannotAct } : undefined,
            soulseek: onSearchAlbumSoulseek && soulseekSearchAvailable ? () => void onSearchAlbumSoulseek?.(edition) : undefined,
            searchYouTube: onSearchAlbumYouTube ? () => onSearchAlbumYouTube?.(edition) : undefined,
          }}
          title={edition.name} artist={albumSecondary(edition)} expanded={Boolean(openAlbum)} loading={Boolean(openAlbum?.loading || action?.busy)}
          artwork={[edition, ...group.entries.filter(item => item.id !== edition.id)].flatMap(item => [item.artworkUrl, musicBrainzCover(item.sourceUrl)])}
          artworkLookup={entityArtworkLookup(edition) ?? group.entries.map(entityArtworkLookup).find(Boolean)}
          playDisabled={cannotAct} playLabel="Play" playAccessibleName={`Play saved tracks for ${edition.name}`} onPlay={() => void runListedAlbumAction(group, edition, rows => onPlay(rows[0], rows, 0))}
          onTitle={() => open(edition)} onTracks={() => toggleListedAlbum(group, edition)}
          onArtist={onOpenAlbumArtist && edition.provider !== 'jellyfin' && edition.provider !== 'subsonic'
            ? () => void openAlbumArtist(edition, isCurrent => readListedEditionTracks(edition, isCurrent)) : undefined}>
          {#snippet metadata()}
            <small class="album-card-meta">{[
              artistSourceLabel(edition.provider), edition.releaseDate?.slice(0, 4),
              listedAlbumCount(edition), listedOwnership.label(edition.id), edition.explicitlySaved ? 'Saved album' : null,
              group.entries.length > 1 ? `${countLabel(group.entries.length, 'version')} · ${countLabel(sourceCount, 'source')}` : null,
            ].filter(Boolean).join(' · ')}</small>
            {#if phone && entityLayout === 'list' && listedOwnership.label(edition.id)}<span class="phone-own" role="img" aria-label={listedOwnership.label(edition.id)} title={listedOwnership.label(edition.id)}>⇩</span>{/if}
            {#if edition.artist && edition.name}<AlbumNoteBadge artist={edition.artist} album={edition.name} />{/if}
          {/snippet}
          {#snippet menuExtra()}
            {#if group.entries.length > 1}
              <label class="album-edition-select">Choose a version
                <select value={edition.id} aria-label={`Edition of ${entry.name}`} onchange={event => chooseListedAlbum(group, event.currentTarget.value)}>
                  {#each group.entries as version (version.id)}
                    <option value={version.id} title={version.providerId ?? undefined}>{[artistSourceLabel(version.provider), version.releaseDate, listedAlbumCount(version)].filter(Boolean).join(' · ')}</option>
                  {/each}
                </select>
              </label>
            {/if}
          {/snippet}
          {#snippet status()}
            {#if action?.busy}<p class="album-status" role="status">Loading saved tracks…</p>{/if}
            {#if action?.error}<p class="album-status" role="alert">{action.error}</p>{/if}
          {/snippet}
          {#snippet tracks()}
            {#if openAlbum?.loading}<p class="album-status" role="status">Loading saved tracks…</p>
            {:else if openAlbum?.error}<p class="album-status" role="alert">{openAlbum.error}</p><button onclick={() => void showListedAlbumTracks(group, edition)}>Retry</button>
            {:else if openAlbum?.tracks.length}
              <TrackList showLibraryStatus libraryMembership={listedOwnership.ids(edition.id)} presentation="playlist" tracks={openAlbum.tracks} position={(_, index) => index + 1}
                {onPlay} {onDownload} {onFavorite} {onPlaylist} {onArtist} {onAlbum} {onContext} {onAddSelectedToPlaylist}
                onNext={track => onQueue([track], 'next')} onQueue={track => onQueue([track], 'append')} onQueueSelected={rows => onQueue(rows, 'append')}
                {playingTrack} {bufferingTrack} {bufferingTrackId} {playbackFailed} {paused}
                listLabel={`Saved tracks for ${edition.name}`} selectionContext={`library-listed-album:${edition.id}`} />
            {:else if openAlbum}<p class="album-status">{openAlbum.savedOnly ? 'There are no saved tracks for this edition.' : 'There are no server tracks for this edition.'}</p>{/if}
          {/snippet}
        </CompactAlbumCard>
      {:else if entry.kind === 'artist' && group.entries.length > 1}
      <article class="entity-card artist-family" oncontextmenu={handleArtistProfileChooser}>
        <!-- Tapping the card opens the best profile (explicitly saved first, then the one with most tracks); the other profiles stay in the chooser below. -->
        <button type="button" class="family-open" aria-label={`Open ${entry.name}`} onclick={() => open(bestArtistProfile(group.entries))}>
          <div class="card-art"><ArtworkImage urls={group.entries.map(profile => profile.artworkUrl)} artworkLookup={group.entries.map(entityArtworkLookup).find(Boolean)} /></div>
          <strong>{entry.name}</strong>
          <small>{countLabel(group.entries.length, 'profile')} · {countLabel(new Set(group.entries.map(profile => artistSourceLabel(profile.provider))).size, 'source')}</small>
        </button>
        <!-- svelte-ignore a11y_no_noninteractive_element_interactions (Keyboard shortcuts delegate from the summary and source profile buttons.) -->
        <details onkeydown={handleArtistProfileChooser}>
          <summary aria-keyshortcuts="Shift+F10 ContextMenu">Choose a source profile</summary>
          <div class="family-versions">
            {#each group.entries as profile (profile.id)}
              {@const label = artistSourceLabel(profile.provider)}
              {@const trackCount = countLabel(profile.trackCount, profile.provider === 'subsonic' || profile.provider === 'jellyfin' ? 'track' : 'saved track')}
              {@const albumCount = countLabel(profile.albumCount, 'album')}
              <button class="version-choice" aria-label={`Open ${profile.name}, ${label}, ${trackCount}, ${albumCount}`} onclick={() => open(profile)}>
                <strong>{label}{profile.providerId === '0' ? ' · identity unresolved' : ''}</strong>
                <small>{trackCount} · {albumCount}</small>
                {#if profile.aliases && profile.aliases.length > 1}<small>{countLabel(profile.aliases.length, 'linked catalog reference')}</small>{/if}
                {#if profile.explicitlySaved}<small>Saved artist</small>{/if}
              </button>
            {/each}
          </div>
        </details>
      </article>
    {:else}<button class="entity-card" onclick={() => open(entry)}><div class="card-art"><ArtworkImage artworkLookup={entityArtworkLookup(entry)} urls={[entry.artworkUrl]} /></div><strong>{entry.name}</strong>{#if phone && entityLayout === 'list'}<small>{artistSecondary(entry)}</small>{:else}<small>{countLabel(entry.trackCount, entry.provider === 'subsonic' || entry.provider === 'jellyfin' ? 'track' : 'saved track')} · {countLabel(entry.albumCount, 'album')}</small>{/if}{#if entry.explicitlySaved}<small>Saved artist</small>{/if}<small>{artistSourceLabel(entry.provider)}</small></button>{/if}{/each}</div>{/if}
  {#if letterIndexOn && letterList.length > 1}<LetterScrubber letters={letterList} onJump={jumpToLetter} />{/if}
  {#if (trackView ? tracks.length : items.length) < total}<button disabled={loading} onclick={() => { onStateChange({ ...browserState, loadedCount: (trackView ? tracks.length : items.length) + 200 }); void load({ ...browserState }, true); }}>Load more</button>{/if}
  {/if}
</section>
{#if showLocalMatch && localAlbumIds.length}<LocalAlbumMatch {localAlbumIds} {call} onClose={()=>showLocalMatch=false} onChanged={entry=>{showLocalMatch=false;onNavigate({...browserState,entity:entry,scroll:0,loadedCount:200});}} />{/if}

<style>
  .library-browser { --library-inline-inset: 1rem; }
  :global(.app-shell.phone) .library-browser { --library-inline-inset: var(--phone-grid-inset, 8px); }
  .library-filter-bar,
  .library-browser > :global(:is(.library-composers, .library-notes, .library-bookmarks) > .controls:has(> .list-header)) {
    position: sticky;
    top: 0;
    z-index: 5;
    flex: none;
    margin-inline: calc(-1 * var(--library-inline-inset));
    padding-inline: var(--library-inline-inset);
    background: var(--panel, var(--surface));
  }
  .library-filter-bar { display: flex; gap: .25rem; align-items: center; }
  .library-filter-bar > :global(.list-header),
  .library-browser > :global(:is(.library-composers, .library-notes, .library-bookmarks) > .controls > .list-header) {
    position: static;
    min-width: 0;
  }
  .library-filter-bar :global(.layout-toggle button) { min-width: 44px; min-height: 44px; }
  .entity-grid.album-grid { grid-template-columns:repeat(auto-fill,minmax(min(var(--grid-card-min,190px),100%),1fr)); }
  .album-card-meta,.album-status { color:var(--muted); }
  .family-open { all:unset; box-sizing:border-box; display:grid; gap:inherit; width:100%; cursor:pointer; }
  .family-open>strong,.family-open>small { min-width:0; overflow-wrap:anywhere; }
  .family-open:focus-visible { outline:2px solid var(--accent, currentColor); outline-offset:2px; }
  .album-status { margin:0; }
  .album-status[role="alert"] { color:var(--danger); }
  .album-edition-select { display:grid; gap:.2rem; min-width:0; }
  .album-edition-select select { max-width:100%; min-width:0; }
  .library-browser{min-height:0;flex:1;overflow:auto;padding:0 var(--library-inline-inset) 1rem;display:flex;flex-direction:column;gap:1rem}.controls,nav{display:flex;flex-wrap:wrap;align-items:center;gap:.5rem}.controls :global(.list-filter input){min-width:160px}.entity-grid{display:grid;grid-template-columns:repeat(auto-fill,minmax(min(155px,100%),1fr));gap:1rem}.entity-card{display:flex;flex-direction:column;gap:.4rem;padding:.7rem;text-align:left;min-width:0;max-width:100%;box-sizing:border-box;white-space:normal}.entity-grid .entity-card>strong,.entity-grid .entity-card>small{display:block;width:100%;min-width:0;max-width:100%;white-space:normal;overflow-wrap:anywhere;line-height:1.4}.entity-grid .card-art{flex:none}.entity-grid .entity-card>details{min-width:0;max-width:100%;box-sizing:border-box}.entity-grid .entity-card>details>summary{white-space:normal;overflow-wrap:anywhere}.artist-family{border:1px solid var(--border);border-radius:8px}.card-art{width:100%;aspect-ratio:1;overflow:hidden;border-radius:6px}.entity-card small{color:var(--muted);overflow-wrap:anywhere}.family-versions{display:flex;flex-direction:column;gap:.4rem;width:100%;min-width:0;max-width:100%;box-sizing:border-box;margin-top:.5rem}.version-choice{display:flex;flex-direction:column;gap:.25rem;width:100%;min-width:0;max-width:100%;box-sizing:border-box;text-align:left;white-space:normal;overflow-wrap:anywhere}.entity-list{display:flex;flex-direction:column;gap:.4rem}.entity-list .entity-card{width:100%;min-height:4.25rem;flex-direction:row;align-items:center;gap:.75rem;padding:.45rem .65rem}.entity-list .card-art{width:3.25rem;height:3.25rem;aspect-ratio:1;flex:none}.entity-list .entity-card>strong{min-width:9rem;flex:1 1 12rem}.entity-list .entity-card>small{flex:0 1 auto}.entity-list .artist-family{flex-wrap:wrap}.entity-list .family-versions{flex:1 1 calc(100% - 4rem);width:calc(100% - 4rem);min-width:0;max-width:100%;box-sizing:border-box;margin:.2rem 0 0 4rem}.entity-list .version-choice{max-width:100%}
  .entity-list .entity-card{box-sizing:border-box;flex-wrap:wrap}
  .entity-list .entity-card>strong,.entity-list .entity-card>small{width:auto}
  .entity-list .entity-card>strong{min-width:0;flex-basis:9rem;white-space:normal;overflow-wrap:anywhere}
  .entity-list .entity-card>small{min-width:0;white-space:normal}
  /* Grid cards: nothing leaves the card; titles clamp to 2 lines, artist and meta lines to 1. */
  .entity-grid:not(.entity-list) .entity-card{overflow:hidden}
  .entity-grid:not(.entity-list) .entity-card>strong{display:-webkit-box;-webkit-box-orient:vertical;-webkit-line-clamp:2;line-clamp:2;overflow:hidden}
  .entity-grid:not(.entity-list) .entity-card>small,.entity-grid:not(.entity-list) .album-card-meta{display:block;overflow:hidden;text-overflow:ellipsis;white-space:nowrap}
</style>
