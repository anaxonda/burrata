<script module lang="ts">
  /** The library artist whose concert list a concert was opened from, so Back finds it again. */
  let leftForConcert: { id: string; state?: import("./lib/live-concerts").LiveConcertsState } | null = null;
</script>

<script lang="ts">
  import { relistenHas } from "./lib/live-concert-artist";
  import type { LiveArtist, LiveConcertsState, LiveShow } from "./lib/live-concerts";
  import PageError from "./PageError.svelte";
  import { autoPage } from "./lib/auto-page";
  import { releaseArguments } from "./lib/release-window";
  import ActionSheet from "./ActionSheet.svelte";
  import { buildActionGroups, ZIP_LABEL, type ActionHandlers, leadWith, type ActionGroup } from "./lib/track-actions";
  import { webDevice } from "./lib/web-device.svelte";
  import { onPageScroll, setOffsetWithin, setScrollTop } from "./lib/page-scroll";
  import { heroRow } from './lib/hero-row';
  import { releaseYear } from "./lib/release-year";
  import EmptyState from "./EmptyState.svelte";
  import Tabs from "./Tabs.svelte";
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
  import EntityCard from "./EntityCard.svelte";
  import { tick, onMount, onDestroy, untrack, type Snippet } from 'svelte';
  import ArtworkImage from './ArtworkImage.svelte';
  import type { ArtworkLookup } from './lib/visible-artwork';
  import ArtistBanner from './ArtistBanner.svelte';
  import CollectionActions from './CollectionActions.svelte';
  import { musicBrainzCover, trackArtworkSources } from './lib/catalog-artwork';
  import TrackList from './TrackList.svelte';
  import InfoPopover from './InfoPopover.svelte';
  import LibrarySourcePicker from './LibrarySourcePicker.svelte';
  import ListStatusLine from './ListStatusLine.svelte';
  import { defaultState, type ListFilterSpec, type ExtraFilter, chosenValues, type ListFilterState, lengthState, lengthValues, durationRange } from './lib/list-filters';
  import { restoreSavedOnce, trackListSpec } from './lib/list-filter-bridge';
  import { isListeningSort, LISTENING_SORTS } from './lib/listening-sort';
  import ListHeader from './ListHeader.svelte';
  import { countryCodes, countryFilter, type CountryCount } from './lib/country-filter';
  import ListCount from './ListCount.svelte';
  import AlbumDetailView from './AlbumDetailView.svelte';
  import LibraryComposers from './LibraryComposers.svelte';
  import type { ComposerArtistTarget } from './lib/classical-library';
  import LibraryBookmarks from './LibraryBookmarks.svelte';
  import LibraryNotes from './LibraryNotes.svelte';
  import AlbumNoteBadge from './AlbumNoteBadge.svelte';
  import type { SeekBookmarkMarker, TrackBookmark } from './lib/track-bookmarks';
  import LocalAlbumMatch from './LocalAlbumMatch.svelte';
  import { serverLibraryEntityId, subsonicArtworkDataUrl, subsonicTrackArtworkKey } from './lib/subsonic';
  import { groupLibraryEntities, initialLibraryBrowserState, LIBRARY_ORIGIN_OPTIONS, libraryOriginLabel, saveLibraryArtistGrouping, saveLibraryEntityLayouts, type LibraryArtistGrouping, type LibraryBrowserState, type LibraryEntity, type LibraryEntityGroup, type LibraryEntityPage } from './lib/library';
  import type { Track } from './lib/types';
  import type { PageCapabilities } from './lib/page-capabilities';
  import type { LoudnessResourceIdentity } from './lib/loudness-normalization';
  let { browserState, mobileListActions, mobileBack, libraryServers = { jellyfin: false, subsonic: false }, showCatalogProviderFilter = false, call, onNavigate, onStateChange, onBrowse, onPlay, onQueue, onDownload, onFavorite, onPlaylist, onArtist, onAlbum, onContext, onAddSelectedToPlaylist, onDownloadAlbum, onSearchAlbumSoulseek, onSearchAlbumYouTube, soulseekSearchAvailable = false, onAddAlbumToPlaylist, playingTrack, bufferingTrack, bufferingTrackId = '', playbackFailed = false, paused = false, showProviderCounts = true, onPlayBookmark, onSaveBookmark, onOpenComposerArtist, onOpenAlbumArtist, onBrowseByPlace, onOpenConcerts, listeningSorts = false, page }: {
    /** Given only where Concerts may be used. */
    onOpenConcerts?: (open: { artist: LiveArtist; show: LiveShow }) => void;
    /** What a guest is offered; absent means everything. */
    page?: PageCapabilities;
    /** Offer "Last played" and "My plays": the host's own views only, never a guest. */
    listeningSorts?: boolean;
    mobileListActions?: Snippet;
    /** Phone: Back alone, for pages that open with a hero. */
    mobileBack?: Snippet;
    onBrowseByPlace?: () => void;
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
    playingTrack?: Track | null; bufferingTrack?: Track | null; bufferingTrackId?: string; playbackFailed?: boolean; paused?: boolean; showProviderCounts?: boolean;
  } = $props();
  let items = $state<LibraryEntity[]>([]), tracks = $state<Track[]>([]), total = $state(0), loading = $state(false), error = $state(''), notice = $state('');
  let trackActionPending = $state(''), trackActionError = $state('');
  let scopeRevision = $state(0);
  let scrollElement: HTMLElement;
  /** On phones a long song list scrolls with its page: a scroll box of its own has no room under the header there. */
  let phoneScroller = $state<HTMLElement>();
  $effect(() => { phoneScroller = phone ? scrollElement : undefined; });
  let generation = 0;
  let trackActionGeneration = 0;
  const actionTrackLimit = 10000;
  let showLocalMatch=$state(false);
  const entityGroups = $derived(groupLibraryEntities(items));
  /** Artists per stored country, as the last first page told it. */
  let countryCounts = $state.raw<CountryCount[]>([]);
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
    // A web guest's albums are made of the shared tracks themselves: there is no separate server view to read.
    return (page?.hostTools ?? true) && (entry.provider === 'subsonic' || entry.provider === 'jellyfin') && browserState.entitySource !== '__saved__';
  }

  // A guest sees a shared library, not copies saved from a catalog.
  const savedNoun = $derived((page?.hostTools ?? true) ? 'saved track' : 'track');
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
    if (!(page?.hostTools ?? true)) return countLabel(saved ?? entry.trackCount, 'track');
    if (saved === null) return countLabel(entry.trackCount, 'server track');
    if (entry.totalTracks != null && entry.totalTracks > saved) {
      return `${saved} of ${countLabel(entry.totalTracks, 'track')} saved`;
    }
    return countLabel(saved, 'saved track');
  }

  function readListedEditionTracks(entry: LibraryEntity, isCurrent: () => boolean, savedOnly = true) {
    return readAllMatchingTracks({
      ...browserState, entity: entry, section: 'tracks', familyListingId: null, entitySource: savedOnly ? '__saved__' : '',
      query: '', sort: 'sourceOrder', descending: false, availability: 'all', minDuration: '', maxDuration: '', releaseFrom: '', releaseTo: '',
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
      if (!resolved.length) throw new Error(entry.kind === 'artist' ? 'No tracks for this artist.' : 'There are no saved tracks for this edition.');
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
  const localAlbumIds=$derived(webDevice.hostTool('set_local_album_match') && browserState.entity?.kind==='album'?[...new Set([browserState.entity.id,...(browserState.entity.aliases??[])].filter(id=>id.startsWith('album:ref:local:')))]:[]);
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
    if (target && scrollElement) setOffsetWithin(scrollElement, target.offsetTop - scrollElement.offsetTop);
  }
  const albumSecondary = (edition: LibraryEntity) => phone && entityLayout === 'list' ? [edition.artist, releaseYear(edition.releaseDate)].filter(Boolean).join(' · ') : edition.artist;
  function entityArtworkLookup(entry: LibraryEntity): ArtworkLookup | undefined {
    // Shared entities have no provider ID. Use the same first-track cover as the album page.
    if (!host && !entry.artworkUrl && entry.trackCount > 0) {
      return {
        key: `library-cover:${entry.id}`,
        load: async () => {
          const result = await call<{ tracks: Track[] }>('list_library_entity_tracks', { id: entry.id, limit: 1, offset: 0 });
          return result.tracks.flatMap(trackArtworkSources).find(Boolean) ?? null;
        },
      };
    }
    const provider = entry.provider;
    const id = entry.providerId;
    if ((entry.artworkUrl && entry.kind !== 'album') || !id || !provider) return undefined;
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
  /** Concerts, after All tracks: for a saved artist with a MusicBrainz identity whose recordings Relisten lists.
   *  A name alone could be a namesake. Asked after the page is there. */
  let concerts = $state.raw<{ id: string; artist: LiveArtist } | null>(null);
  let concertsOpenFor = $state<string | null>(null);
  let concertsState: LiveConcertsState | undefined;
  const loadConcertList = () => import("./LiveConcerts.svelte");
  const concertsShown = $derived(Boolean(concerts && concerts.id === browserState.entity?.id && concertsOpenFor === concerts.id));
  $effect(() => {
    const entry = browserState.entity;
    if (!onOpenConcerts || entry?.kind !== 'artist') return;
    const id = entry.id;
    const mbid = entry.provider === 'musicbrainz' ? entry.providerId : id.match(/^artist:ref:musicbrainz:(.+)$/)?.[1];
    if (!mbid) return;
    let current = true;
    void relistenHas(mbid, call).then(artist => {
      if (!current || !artist) return;
      concerts = { id, artist };
      if (leftForConcert?.id !== id) return;
      concertsState = leftForConcert.state;
      leftForConcert = null;
      concertsOpenFor = id;
    }).catch(() => {});
    return () => { current = false; };
  });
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
    const chooser = target instanceof HTMLDetailsElement ? target : target.querySelector<HTMLDetailsElement>('details');
    if (!chooser || (close && !chooser.open)) return;
    event.preventDefault();
    event.stopPropagation();
    if (!close && chooser.open) return;
    chooser.open = !close;
    chooser.querySelector('summary')?.focus({ preventScroll: true });
  }
  function trackQueryArgs(snapshot: LibraryBrowserState, limit: number, offset: number) {
    return { id: snapshot.entity!.id, familyListingId: snapshot.familyListingId, query: snapshot.query, sort: snapshot.sort, descending: snapshot.descending, availability: snapshot.availability, minDuration: durationRange(snapshot.minDuration, snapshot.maxDuration).minDurationSeconds ?? null, maxDuration: durationRange(snapshot.minDuration, snapshot.maxDuration).maxDurationSeconds ?? null, ...releaseArguments(snapshot), limit, offset,
      ...(snapshot.entitySource === '__saved__' && { savedOnly: true }) };
  }
  function filteredEntitySource(source: string): string | null {
    if (!source) return null;
    if (source === '__saved__' || source === 'none' || source.split(',').every(id => ['saved', 'jellyfin', 'subsonic'].includes(id))) return source;
    return null;
  }
  /** A quiet reading was overtaken by "load more" before its rows were shown. */
  let staleRows = false;
  /** `quiet` reads the loaded rows again and keeps them, and the scroll position, until the new ones are here. */
  async function load(snapshot: LibraryBrowserState, append = false, key = queryKey, quiet = false, untilFree?: (isCurrent: () => boolean) => Promise<void>) {
    const request = ++generation;
    const isCurrent = () => request === generation && key === queryKey;
    if (!isCurrent()) return;
    if (quiet) staleRows = true; else loading = true;
    error = '';
    if (!append && !quiet) { items = []; tracks = []; total = 0; }
    try {
      const offset = append ? (trackView ? tracks.length : items.length) : 0;
      const limit = 200;
      const wanted = append ? offset + limit : Math.max(limit, snapshot.loadedCount, quiet ? items.length + tracks.length : 0);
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
          ...(kind === 'artist' ? { artistGrouping: snapshot.artistGrouping, countries: countryCodes(snapshot.entityCountries ?? []) } : {}),
        });
      };
      const take = (result: { items?: LibraryEntity[]; tracks?: Track[]; total: number }) => {
        if (result.items) nextItems.push(...result.items); else nextTracks.push(...(result.tracks ?? []));
        nextTotal = Number.isFinite(result.total) ? result.total : nextItems.length + nextTracks.length;
      };
      // The first page tells the total; when a longer list is being restored, the pages after it are
      // requested side by side (each sequential page is a full round trip on a slow link).
      const first = await readPage(offset);
      take(first);
      if (!isCurrent()) return;
      if (!append) countryCounts = (first as Partial<LibraryEntityPage>).countries ?? [];
      const starts: number[] = [];
      for (let start = offset + limit; start < wanted && start < nextTotal; start += limit) starts.push(start);
      for (let i = 0; i < starts.length; i += 6) {
        const pages = await Promise.all(starts.slice(i, i + 6).map(readPage));
        if (!isCurrent()) return;
        for (const page of pages) take(page);
      }
      if (!isCurrent()) return;
      if (quiet && untilFree) { await untilFree(isCurrent); if (!isCurrent()) return; }
      items = nextItems; tracks = nextTracks; total = nextTotal;
      if (!append) staleRows = false;
      await tick();
      if (!append && !quiet && isCurrent() && scrollElement) setScrollTop(scrollElement, snapshot.scroll);
    } catch (reason) { if (isCurrent()) error = reason instanceof Error ? reason.message : String(reason); }
    finally { if (isCurrent()) { loading = false; if (append && staleRows) void load({ ...browserState }, false, queryKey, true); } }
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
    type Page = { tracks: Track[]; total: number; snapshotId?: string };
    const accept = (page: Page, offset: number) => {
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
    };
    // The first page validates the total and revision; the rest load in bounded parallel waves (in order).
    const fetchPage = (offset: number) => call<Page>('list_library_entity_tracks', trackQueryArgs(snapshot, limit, offset));
    const first = await fetchPage(0);
    if (!isCurrent()) return null;
    accept(first, 0);
    all.push(...first.tracks);
    const total = expectedTotal ?? 0;
    const concurrency = 5;
    for (let wave = limit; wave < total; wave += limit * concurrency) {
      const offsets: number[] = [];
      for (let offset = wave; offset < total && offsets.length < concurrency; offset += limit) offsets.push(offset);
      const pages = await Promise.all(offsets.map(fetchPage));
      if (!isCurrent()) return null;
      pages.forEach((page, i) => { accept(page, offsets[i]!); all.push(...page.tracks); });
    }
    return all;
  }
  async function resolveAlbumTracks(): Promise<Track[]> {
    const request = trackActionGeneration;
    const snapshotKey = queryKey;
    const isCurrent = () => request === trackActionGeneration && snapshotKey === queryKey;
    const entry = browserState.entity;
    if (!entry || entry.kind !== 'album') throw new Error('Open a saved album before using album-wide actions.');
    const canonicalSnapshot = { ...browserState, query: '', sort: 'sourceOrder', descending: false, availability: 'all', minDuration: '', maxDuration: '', releaseFrom: '', releaseTo: '' };
    const all = await readAllMatchingTracks(canonicalSnapshot, isCurrent);
    if (!isCurrent() || !all) throw new Error('The saved album view changed while loading. Try again.');
    if (!all.length) throw new Error('There are no saved tracks in this album scope.');
    return all;
  }
  async function shuffleTracks(rows: Track[]) {
    const order = [...rows];
    for (let i = order.length - 1; i > 0; i--) { const j = Math.floor(Math.random() * (i + 1)); [order[i], order[j]] = [order[j]!, order[i]!]; }
    await onPlay(order[0]!, order, 0);
  }
  /** The artist header's Play and Shuffle: the filtered track list while it is open, otherwise every saved track. */
  async function runTrackAction(action: 'play' | 'shuffle' | 'queue') {
    const request = ++trackActionGeneration;
    const snapshot: LibraryBrowserState = trackView ? { ...browserState } : { ...browserState, section: 'tracks', query: '', sort: 'sourceOrder', descending: false,
      availability: 'all', minDuration: '', maxDuration: '', releaseFrom: '', releaseTo: '' };
    const snapshotKey = queryKey;
    const isCurrent = () => request === trackActionGeneration && snapshotKey === queryKey;
    trackActionPending = action;
    trackActionError = '';
    try {
      const all = await readAllMatchingTracks(snapshot, isCurrent);
      if (!isCurrent() || !all?.length) return;
      if (action === 'shuffle') {
        await shuffleTracks(all);
      } else if (action === 'play') await onPlay(all[0]!, all, 0);
      else onQueue(all, 'append');
    } catch (reason) {
      if (isCurrent()) trackActionError = reason instanceof Error ? reason.message : String(reason);
    } finally {
      if (request === trackActionGeneration) trackActionPending = '';
    }
  }
  async function playSavedTrack(track: Track, shown: Track[], index: number) {
    if ((!browserState.releaseFrom && !browserState.releaseTo) || shown.length >= total
      || shown.length !== tracks.length || shown.some((item, position) => item !== tracks[position])) {
      return onPlay(track, shown, index);
    }
    const request = ++trackActionGeneration;
    const snapshotKey = queryKey;
    const snapshot = { ...browserState };
    const isCurrent = () => request === trackActionGeneration && snapshotKey === queryKey;
    trackActionPending = 'play';
    trackActionError = '';
    try {
      const all = await readAllMatchingTracks(snapshot, isCurrent);
      if (!all || !isCurrent()) return;
      if (all[index]?.id !== track.id || all[index]?.playlistEntryId !== track.playlistEntryId) {
        throw new Error('The selected occurrence changed. Refresh the list and try again.');
      }
      await onPlay(all[index]!, all, index);
    } catch (reason) {
      if (isCurrent()) trackActionError = reason instanceof Error ? reason.message : String(reason);
    } finally {
      if (request === trackActionGeneration) trackActionPending = '';
    }
  }
  const albumFilterActive = $derived(Boolean(browserState.query.trim()) || browserState.availability !== 'all' || Boolean(browserState.minDuration) || Boolean(browserState.maxDuration) || Boolean(browserState.releaseFrom || browserState.releaseTo));
  const headerListName = $derived(trackView ? 'saved tracks' : browserState.entity ? 'albums' : browserState.tab === 'artists' ? 'artists' : 'albums');
  // Sort & filter panel state. The page keeps its own variables (browserState); the panel reads and writes them here.
  const TRACK_SORTS = [{ id: 'sourceOrder', label: 'Disc / track order' }, { id: 'title' }, { id: 'artist' }, { id: 'album' }, { id: 'releaseDate', label: 'Release date' }, { id: 'duration' }];
  const playSorts = $derived(listeningSorts ? LISTENING_SORTS : []);
  const host = $derived(page?.hostTools ?? true);
  const catalog = $derived(host ? webDevice.hostTool('resolve_track_album') : webDevice.partyPage?.catalogPages ?? webDevice.allowed.search);
  const playlist = $derived(webDevice.canAddToPlaylist ? onAddAlbumToPlaylist : undefined);
  function canBrowseEntry(entry: LibraryEntity) {
    return catalog && !entry.id.startsWith('artist:combination:') &&
      (entry.kind === 'artist' || !['jellyfin', 'subsonic'].includes(entry.provider ?? ''));
  }
  function entityActions(group: LibraryEntityGroup, entry: LibraryEntity): ActionHandlers {
    const disabled = !knownSavedCount(entry) || Boolean(listedAlbumAction?.busy);
    const run = (action: (rows: Track[]) => void | Promise<void>) => ({
      disabled, run: () => void runListedAlbumAction(group, entry, action),
    });
    return {
      play: webDevice.party ? undefined : run(rows => onPlay(rows[0], rows, 0)),
      shuffle: webDevice.party ? undefined : run(shuffleTracks),
      next: webDevice.party ? undefined : run(rows => onQueue(rows, 'next')),
      queue: webDevice.party ? undefined : run(rows => onQueue(rows, 'append')),
      playlist: playlist ? run(rows => playlist?.(rows, entry.name)) : undefined,
      browse: canBrowseEntry(entry) ? () => onBrowse(entry) : undefined,
      download: onDownloadAlbum && webDevice.canDownloadAlbum
        ? { ...run(rows => onDownloadAlbum?.(rows)), label: !host && webDevice.canZip ? ZIP_LABEL : entry.kind === 'artist' ? 'Download tracks' : undefined }
        : undefined,
    };
  }
  let artistMenu = $state<{ entry: LibraryEntity; anchor: { x: number; y: number } | null; header?: boolean } | null>(null);
  function artistGroups(entry: LibraryEntity) {
    return buildActionGroups('artist', entityActions({ key: entry.id, entries: [entry] }, entry), { hideDisabled: true });
  }
  /** A phone's artist header has one button: its ••• leads with Browse catalog and ends with Remove from Library. */
  function headerArtistGroups(entry: LibraryEntity): ActionGroup[] {
    const groups = artistGroups(entry);
    const browse = groups.flatMap(group => group.entries).find(item => item.id === 'browse');
    const led = leadWith(groups, browse ? [browse] : []);
    return webDevice.hostTool('remove_library_entity_save') && entry.explicitlySaved
      ? [...led, { id: 'remove', title: 'Remove', entries: [{ id: 'remove-save', label: 'Remove from Library', icon: 'trash', destructive: true, primary: false, disabled: false, run: () => void removeSave() }] }]
      : led;
  }
  function artistTrigger(entry: LibraryEntity) {
    return artistGroups(entry).length ? (anchor: { x: number; y: number }) => artistMenu = { entry, anchor } : undefined;
  }
  const trackSpec: ListFilterSpec = $derived(trackListSpec({ id: 'library-saved-tracks', sorts: [...TRACK_SORTS.filter(sort => page?.trackSorts?.includes(sort.id === 'duration' ? 'durationSeconds' : sort.id) ?? true).map(sort => ({ id: sort.id, label: sort.label ?? sort.id[0]!.toUpperCase() + sort.id.slice(1) })), ...playSorts.map(sort => ({ id: sort.id, label: sort.label! }))], downloads: host, length: true, release: true, defaultSort: 'sourceOrder' }));
  const ENTITY_SORT_LABELS: Record<string, string> = { name: 'Name', artist: 'Artist', year: 'Year', source: 'Source', tracks: 'Saved tracks', dateAdded: 'Date added', lastPlayed: 'Last played', myPlays: 'My plays' };
  const entitySpec: ListFilterSpec = $derived({
    id: artistListView ? 'library-artists' : 'library-albums',
    sorts: [...(artistListView ? ['name', 'source', 'tracks'] : ['name', 'artist', 'year', 'source', 'tracks']), 'dateAdded', ...playSorts.map(sort => sort.id)].filter(id => page?.entitySorts?.includes(id) ?? true).map(id => ({ id, label: ENTITY_SORT_LABELS[id] })),
    defaultSort: 'name', defaultDir: 'asc', views: phone ? ['grid', 'list'] as const : undefined, defaultView: 'grid', gridCards: true,
    extras: [...(artistListView && (countryCounts.length || browserState.entityCountries?.length) ? [countryFilter(countryCounts, browserState.entityCountries ?? [])] : []), ...(!host ? [] : [
      ...(artistListView ? [] : [{ id: 'year', label: 'Year', section: 'show' as const, input: 'number' as const, maxLength: 4, placeholder: 'YYYY', ariaLabel: 'Filter albums by year', transient: true, choices: [] }]),
      ...(artistListView ? [{ id: 'grouping', label: 'Artists', section: 'type' as const, none: 'individual', choices: [{ id: 'individual', label: 'Individual artists' }, { id: 'credited', label: 'Credited combinations' }] }] : []),
      ...(showCatalogProviderFilter ? [{ id: 'addedFrom', label: 'Added from', section: 'source' as const, none: '', choices: [{ id: '', label: 'All origins' }, ...LIBRARY_ORIGIN_OPTIONS.map(origin => ({ id: origin.id, label: origin.label }))] }] : []),
    ] as ExtraFilter[])],
  });
  const panelSpec = $derived(trackView ? trackSpec : entitySpec);
  const AVAIL_TO_SHOW: Record<string, 'downloaded' | 'not-downloaded' | undefined> = { local: 'downloaded', 'not-local': 'not-downloaded' };
  const panelView: ListFilterState = $derived(trackView
    ? { ...defaultState(trackSpec), sort: browserState.sort, dir: browserState.descending ? 'desc' : 'asc', show: AVAIL_TO_SHOW[browserState.availability] ? [AVAIL_TO_SHOW[browserState.availability]!] : [], ...lengthState(browserState.minDuration, browserState.maxDuration), ...releaseArguments(browserState) }
    : { ...defaultState(entitySpec), sort: browserState.entitySort, dir: browserState.entityDescending ? 'desc' : 'asc', view: entityLayout,
        extras: { ...(artistListView ? { country: (browserState.entityCountries ?? []).join(','), grouping: browserState.artistGrouping } : { year: browserState.entityYear }), ...(showCatalogProviderFilter ? { addedFrom: browserState.entityAddedFrom ?? '' } : {}) } });
  function setPanelView(next: ListFilterState) {
    if (trackView) {
      const bounds = lengthValues(next);
      change({ sort: next.sort, descending: next.dir === 'desc', availability: next.show.includes('downloaded') ? 'local' : next.show.includes('not-downloaded') ? 'not-local' : 'all', minDuration: bounds.min, maxDuration: bounds.max, releaseFrom: next.releaseFrom ?? "", releaseTo: next.releaseTo ?? "" });
      return;
    }
    change({ ...(artistListView && 'country' in next.extras ? { entityCountries: chosenValues(next, 'country') } : {}), entitySort: next.sort as LibraryBrowserState['entitySort'], entityDescending: next.dir === 'desc', ...('year' in next.extras ? { entityYear: next.extras.year } : {}), ...(showCatalogProviderFilter ? { entityAddedFrom: next.extras.addedFrom ?? '' } : {}) });
    if (artistListView && next.extras.grouping && next.extras.grouping !== browserState.artistGrouping) setArtistGrouping(next.extras.grouping === 'credited' ? 'credited' : 'individual');
    if (next.view && next.view !== entityLayout) setEntityLayout(next.view === 'list' ? 'list' : 'grid');
  }
  // Saved panel state is applied once per session (the page's own variables are the source of truth afterwards).
  $effect(() => { const spec = panelSpec; untrack(() => restoreSavedOnce(spec, setPanelView)); });
  // Scroll, pagination progress, and transient actions do not change the query.
  const queryKey = $derived(JSON.stringify([
    browserState.tab, browserState.entity?.id, browserState.entity?.kind, browserState.section,
    browserState.query, browserState.sort, browserState.descending, browserState.availability,
    browserState.minDuration, browserState.maxDuration, browserState.releaseFrom ?? "", browserState.releaseTo ?? "", browserState.familyListingId,
    filteredEntitySource(browserState.entitySource), showCatalogProviderFilter ? browserState.entityAddedFrom : null,
    browserState.entityYear, browserState.entitySort, browserState.entityDescending,
    artistListView ? browserState.artistGrouping : null,
    artistListView ? browserState.entityCountries ?? [] : null,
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
        if (snapshot.scroll === 0 && scrollElement) setScrollTop(scrollElement, 0);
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
    const refresh = (event: Event) => {
      if (worksView || bookmarksView || notesView) return;
      // Another device's change: the page stays as it is until the new rows are here.
      const sync = (event as CustomEvent<{ quiet?: boolean; untilFree?: (isCurrent: () => boolean) => Promise<void> } | null>).detail;
      if (sync?.quiet && (items.length || tracks.length)) { scopeRevision++; listedSavedCounts = {}; void load({ ...browserState }, false, queryKey, true, sync.untilFree); return; }
      scopeRevision++; trackActionGeneration++; trackActionPending = ''; trackActionError = ''; resetListedAlbums(); void load({ ...browserState });
    };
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

<section class="library-browser" aria-label="Saved library" bind:this={scrollElement} use:onPageScroll={(top) => onStateChange({ ...browserState, scroll: top })} onscroll={() => onStateChange({ ...browserState, scroll: scrollElement.scrollTop })}>
  {#if notesView}
    <LibraryNotes query={browserState.query} onQuery={query => change({ query })} {mobileListActions} />
  {:else if bookmarksView}
    <LibraryBookmarks {call} {libraryServers} entitySource={browserState.entitySource} onEntitySource={entitySource => change({ entitySource })} query={browserState.query} onQuery={query => change({ query })} onPlayBookmark={bookmark => onPlayBookmark?.(bookmark)} {onSaveBookmark} {mobileListActions} />
  {:else if worksView}
    <LibraryComposers {call} {browserState} {libraryServers} {showCatalogProviderFilter} {onOpenComposerArtist} {mobileListActions} {mobileBack} onStateChange={onStateChange}
      onQueueRecordings={onQueue} onDownloadTracks={items => onDownloadAlbum?.(items)}
      onNavigate={next => { setScrollTop(scrollElement, 0); onNavigate(next); }}
      trackActions={{ onPlay, onDownload, onFavorite, onPlaylist, onArtist, onAlbum, onContext, onAddSelectedToPlaylist, onQueue: track => onQueue([track], 'append'),
        onNext: track => onQueue([track], 'next'), playingTrack, bufferingTrack, bufferingTrackId, playbackFailed, paused, showProviderCounts }} />
  {:else}
  {#if browserState.entity?.kind === 'artist'}
    {@const entry = browserState.entity}
    <ArtistBanner class="entity-header" name={entry.name} label={entry.id.startsWith('artist:combination:') ? 'Credited combination' : 'Library artist'} artworkUrl={entry.artworkUrl} artworkLookup={entityArtworkLookup(entry)} back={mobileBack}>
      {#snippet actions()}
        {#snippet more()}{#if phone && headerArtistGroups(entry).length}<button type="button" class="icon-button entity-more" aria-label={`More actions for ${entry.name}`} aria-haspopup="dialog" onclick={() => artistMenu = { entry, anchor: null, header: true }}><MenuIcon name="more" /></button>{/if}{/snippet}
        {#if entry.trackCount > 0}
          <CollectionActions name={entry.name} playTitle="Play saved tracks" disabled={trackView && !total || Boolean(trackActionPending)} busy={trackActionPending === 'play'} onPlay={() => void runTrackAction('play')} onShuffle={phone ? undefined : () => void runTrackAction('shuffle')}>{@render more()}</CollectionActions>
        {:else}{@render more()}{/if}
        {#if !phone}
          {#if canBrowseEntry(entry)}<button onclick={() => onBrowse(entry)}>Browse catalog</button>{/if}
          {#if webDevice.hostTool('remove_library_entity_save') && browserState.entity?.explicitlySaved}<button class="danger" onclick={() => void removeSave()}>Remove from Library</button>{/if}
        {/if}
      {/snippet}
    </ArtistBanner>
  {/if}
  {#snippet artistSections()}
    {#if browserState.entity?.kind === 'artist'}
      <Tabs class="entity-sections" label="Library artist sections" value={concertsShown ? 'concerts' : browserState.section}
        items={[{ id: 'albums', label: 'Albums' }, { id: 'tracks', label: 'All tracks' }, ...(concerts && concerts.id === browserState.entity.id ? [{ id: 'concerts', label: 'Concerts' }] : [])]}
        onchange={section => { concertsOpenFor = section === 'concerts' ? browserState.entity!.id : null; if (section !== 'concerts') change({ section: section as 'albums' | 'tracks' }); }} />
    {/if}
  {/snippet}
  {#if concertsShown && concerts}
    {@const shown = concerts}
    {@render artistSections()}
    {#await loadConcertList() then list}
      {#key shown.id}
        <list.default embedded={shown.artist} allowed initialState={concertsState}
          onStateChange={(state: LiveConcertsState) => concertsState = state}
          onOpenShow={(artist: LiveArtist, show: LiveShow) => { leftForConcert = { id: shown.id, state: concertsState }; onOpenConcerts?.({ artist, show }); }} />
      {/key}
    {/await}
  {:else}
  {#snippet entitySourceControls()}
    <LibrarySourcePicker inline entity value={browserState.entitySource} servers={libraryServers} onchange={entitySource => change({ entitySource })} />
  {/snippet}
  {#snippet rowTrailing()}{@render mobileListActions?.()}{#if artistListView && onBrowseByPlace}{#if phone}<button type="button" class="icon-button by-place" aria-label="By place" title="By place" onclick={onBrowseByPlace}><MenuIcon name="place" /></button>{:else}<button type="button" onclick={onBrowseByPlace}>By place</button>{/if}{/if}{#if !phone && !trackView}<ListGridToggle value={entityLayout} itemLabel={layoutLabel} groupLabel="Library layout" onchange={setEntityLayout} />{/if}{/snippet}
  {#if !albumDetailView}
    <div class="library-filter-bar sticky-bar" use:heroRow={Boolean(mobileBack) && browserState.entity?.kind === 'artist'}>
      <ListHeader dock bind:value={() => browserState.query, value => change({ query: value })} listName={headerListName} ariaLabel={trackView ? 'Filter saved tracks' : browserState.entity ? 'Filter saved albums' : browserState.tab === 'artists' ? 'Filter saved artists' : 'Filter saved albums'}
        spec={panelSpec} bind:filter={() => panelView, setPanelView} sourceControls={host && !trackView ? entitySourceControls : undefined} trailing={rowTrailing}
        resultCount={error && !total ? undefined : total} noun={trackView ? 'track' : artistListView ? 'artist' : 'album'}
        activeCount={Number(!trackView && Boolean(browserState.entitySource))} onClear={() => change({ entitySource: '', entityYear: '', entityCountries: [] })} />
    </div>
    <ListStatusLine spec={panelSpec} filter={panelView} shown={trackView ? tracks.length : entityGroups.length} onReset={setPanelView} hideCount />
    {@render artistSections()}
    <!-- A phone's filter field already names the count until something is typed. -->
    {#if (!phone || browserState.query) && ((!loading && !error) || items.length || tracks.length)}<ListCount shown={trackView ? tracks.length : items.length} total={total} noun={trackView ? 'track' : artistListView ? 'artist' : 'album'} />{/if}
  {/if}
  {#if !albumDetailView}
    {#if notice}<p role="status">{notice}</p>{/if}
    {#if error}<PageError message={error} onRetry={() => void load({ ...browserState })} />{/if}
    {#if trackActionError}<p role="alert">{trackActionError}</p>{/if}
    {#if trackActionPending}<p role="status">Loading all matching saved tracks before {trackActionPending === 'play' ? 'playback' : 'queueing'}…</p>{/if}
    {#if loading}<p role="status">Loading saved music…</p>{/if}
    {#if !loading && !error && !total}<EmptyState icon="music" title={combinationListView ? 'No credited combinations match this view' : 'No saved music here yet'} hint={browserState.entity && !browserState.entity.id.startsWith('artist:combination:') ? 'Browse the catalog to find music to save.' : ''} />{/if}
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
    {@const canBrowse = canBrowseEntry(album)}
    {@const browseLabel = (!host || inferredSpotifyFamily && !hasSpotifyAlbumId) ? 'Find complete album' : 'Browse catalog'}
    <!-- A phone has no room for these under the title: they lead the ••• menu there. -->
    {@const albumMenuFirst = phone ? [
      ...(canBrowse ? [{ id: 'browse', label: browseLabel, icon: 'search' as const, destructive: false, primary: false, disabled: false, run: () => onBrowse(album, familyProvider) }] : []),
      ...(localAlbumIds.length ? [{ id: 'match-local', label: 'Match local files', icon: 'folder' as const, destructive: false, primary: false, disabled: false, run: () => { showLocalMatch = true; } }] : []),
    ] : []}
    <!-- What the ⓘ beside the count explains; a phone reads it at the end of the ••• menu. -->
    {@const scopeNotes = [
      'Album actions include all saved tracks in disc and track order, even when the list is filtered.',
      ...(fullySaved ? [] : [`Album loudness needs every track of the album. ${album.totalTracks == null ? 'The catalog track count is unknown.' : `${album.trackCount} of ${album.totalTracks} catalog tracks are saved.`}`]),
    ]}
    {#snippet albumMenuRows(close: () => void)}
      {#if album.explicitlySaved && webDevice.hostTool('remove_library_entity_save')}<button class="danger" onclick={() => void removeSave()}>Remove from Library</button>{/if}
    {/snippet}
    <AlbumDetailView
      {mobileListActions} {mobileBack}
      moreActions={album.explicitlySaved ? albumMenuRows : undefined}
      menuFirst={albumMenuFirst} {scopeNotes}
      metadata={{ title: album.name, artist: album.artist, year: releaseYear(album.releaseDate), artworkUrl: album.artworkUrl, sourceLabel: providerLabel, sourceUrl: album.sourceUrl, scopeLabel: serverAlbum || !(page?.hostTools ?? true) ? null : album.explicitlySaved ? 'Saved album' : inferredSpotifyFamily && !hasSpotifyAlbumId ? 'Saved tracks · Spotify album identity not linked' : phone ? null : 'Saved tracks from catalog album', trackCountLabel: `${countLabel(album.trackCount, serverAlbum ? 'track' : savedNoun)}${tracks.length < total ? ` · ${tracks.length} of ${total} ${total !== album.trackCount ? 'matching ' : ''}tracks loaded` : albumFilterActive && total !== album.trackCount ? ` · ${total} matching` : ''}${(page?.hostTools ?? true) && album.totalTracks != null && album.trackCount < album.totalTracks ? ` · ${album.trackCount} of ${countLabel(album.totalTracks, 'catalog track')} saved` : ''}` }}
      artworkLookup={serverAlbumArtwork}
      onArtistClick={serverAlbum
        ? albumArtistTrack ? () => onArtist(albumArtistTrack) : undefined
        : onOpenAlbumArtist ? () => void openAlbumArtist(album, () => resolveAlbumTracks()) : undefined}
      albumTracks={tracks} actionTrackCount={album.trackCount} resolveAlbumTracks={resolveAlbumTracks} analysisIdentity={`${album.id}:${album.trackCount}:${album.totalTracks ?? 'unknown'}:${scopeRevision}`}
      ownsScroll={false} loading={loading} visibleTrackCount={total} loadingMessage="Loading saved tracks…" emptyMessage={albumFilterActive ? "No saved tracks match this filter. Album actions still use the full saved scope." : "No saved tracks in this album yet."}
      playAlbumLabel={fullySaved || completeServerView ? '▶︎ Play album' : '▶︎ Play saved tracks'} queueAlbumLabel={fullySaved || completeServerView ? '＋ Queue album' : '＋ Queue saved tracks'} downloadAlbumLabel={fullySaved || completeServerView ? 'Download album' : 'Download saved tracks'}
      onPlayAlbum={(items, resource) => onPlay(items[0]!, items, 0, resource)} onQueueAlbum={(items, resource) => onQueue(items, 'append', resource)}
      onDownloadAlbum={webDevice.canDownloadAlbum ? onDownloadAlbum : undefined} onSearchAlbumYouTube={onSearchAlbumYouTube ? () => onSearchAlbumYouTube?.(album) : undefined} onSearchAlbumSoulseek={() => onSearchAlbumSoulseek?.(album)} soulseekSearchAvailable={soulseekSearchAvailable}
      onAddAlbumToPlaylist={playlist}
      filterValue={browserState.query} onFilterChange={query => change({ query })} sortValue={browserState.sort} sortOptions={[{ value: 'sourceOrder', label: 'Disc / track order' }, { value: 'title', label: 'Title' }, { value: 'artist', label: 'Artist' }, { value: 'album', label: 'Album' }, { value: 'releaseDate', label: 'Release date' }, { value: 'duration', label: 'Duration' }, ...playSorts.map(sort => ({ value: sort.id, label: sort.label! }))]} onSortChange={sort => change({ sort, ...(isListeningSort(sort) ? { descending: true } : {}) })}
      sortDirection={browserState.descending ? 'desc' : 'asc'} onDirectionChange={direction => change({ descending: direction === 'desc' })} availabilityValue={browserState.availability} availabilityOptions={[{ value: 'all', label: 'All recordings' }, { value: 'local', label: 'On this device' }, { value: 'not-local', label: 'Not on this device' }]} onAvailabilityChange={availability => change({ availability })}
      minDuration={browserState.minDuration} maxDuration={browserState.maxDuration} onDurationChange={(minDuration, maxDuration) => change({ minDuration, maxDuration })}
      releaseFrom={browserState.releaseFrom} releaseTo={browserState.releaseTo} onReleaseChange={(releaseFrom, releaseTo) => change({ releaseFrom, releaseTo })}
      trackListProps={{ tracks, scrollContainer: phoneScroller, position: (_, index) => index + 1, onPlay: playSavedTrack, onDownload, onFavorite, onPlaylist, onArtist, onAlbum, onContext, onAddSelectedToPlaylist, onQueue: track => onQueue([track], 'append'), onQueueSelected: items => onQueue(items, 'append'), onNext: track => onQueue([track], 'next'), playingTrack, bufferingTrack, bufferingTrackId, playbackFailed, paused, listLabel: 'Saved album tracks', selectionContext: `library:${album.id}` }}
    >
      {#snippet headerActions()}{#if !phone}<span class="album-header-links">{#if canBrowse}<button onclick={() => onBrowse(album, familyProvider)}>{browseLabel}</button>{/if}{#if localAlbumIds.length}<button onclick={() => showLocalMatch = true}>Match local files</button>{/if}</span>{/if}{/snippet}
      {#snippet scopeHelp()}
        <InfoPopover label="About saved album tracks">
          {#each scopeNotes as note (note)}<p>{note}</p>{/each}
        </InfoPopover>
      {/snippet}
      {#snippet notices()}{#if notice}<p role="status">{notice}</p>{/if}{#if error}<PageError message={error} onRetry={() => void load({ ...browserState })} />{/if}{#if trackActionError}<p role="alert">{trackActionError}</p>{/if}{#if loading}<p role="status">Loading saved music…</p>{/if}{/snippet}
    </AlbumDetailView>
  {:else if trackView}
    <div class="controls"><button disabled={!total || Boolean(trackActionPending)} onclick={() => void runTrackAction('queue')}>Queue saved tracks</button><small class="loaded-count">{tracks.length} of {total} saved tracks loaded</small></div>
    <TrackList showProviderCounts={showProviderCounts && browserState.entity?.kind === "artist"} presentation="playlist" scrollContainer={phoneScroller} position={(_, index) => index + 1} {tracks} onPlay={playSavedTrack} {onDownload} {onFavorite} {onPlaylist} {onArtist} {onAlbum} {onContext} {onAddSelectedToPlaylist} onQueue={track => onQueue([track], 'append')} onQueueSelected={items => onQueue(items, 'append')} onNext={track => onQueue([track], 'next')} {playingTrack} {bufferingTrack} {bufferingTrackId} {playbackFailed} {paused} listLabel="Saved tracks" selectionContext={`library:${browserState.entity?.id}`} />
  {:else}
    <!-- TODO(W7): this count moves into the Sort & filter status line; kept for screen readers only. -->
    {#if items.length || !(loading || error)}<small class="sr-only">{items.length} of {total} {combinationListView ? 'credited combinations' : artistListView ? 'artists' : 'albums'} · {countLabel(entityGroups.length, 'card')}</small>{/if}
    <div class="entity-grid" style:--grid-card-min={`${gridCardPrefs.minWidth}px`} class:album-grid={!artistListView && entityLayout === 'grid'} class:entity-list={entityLayout === 'list'}>{#each entityGroups as group (group.key)}
      {@const entry = group.entries[0]}
      {#if letterStarts.get(group.key)}<h3 class="phone-letter-head" data-letter={letterStarts.get(group.key)}>{letterStarts.get(group.key)}</h3>{/if}
      {#if entry.kind === 'album'}
        {@const edition = listedAlbumEdition(group)}
        {@const sourceCount = new Set(group.entries.map(version => version.provider ?? '')).size}
        {@const openAlbum = expandedAlbum?.groupKey === group.key && expandedAlbum.editionId === edition.id ? expandedAlbum : null}
        {@const action = listedAlbumAction?.groupKey === group.key ? listedAlbumAction : null}
        {@const cannotAct = !knownSavedCount(edition) || Boolean(listedAlbumAction?.busy)}
        {@const goToArtist = onOpenAlbumArtist && edition.artist.trim() && (!host || edition.provider !== 'jellyfin' && edition.provider !== 'subsonic')
          ? () => void openAlbumArtist(edition, isCurrent => readListedEditionTracks(edition, isCurrent)) : undefined}
        <CompactAlbumCard class={group.entries.length > 1 ? 'entity-card album-family' : 'entity-card'} layout={entityLayout} quietMeta={releaseYear(edition.releaseDate)} sourceBadge={edition.provider && edition.provider !== 'local' ? artistSourceLabel(edition.provider) : ''}
          actions={{
            ...entityActions(group, edition),
            open: () => open(edition),
            artist: goToArtist,
            source: host && edition.sourceUrl ? () => { window.open(edition.sourceUrl!, '_blank', 'noopener,noreferrer'); } : undefined,
            soulseek: onSearchAlbumSoulseek && soulseekSearchAvailable ? () => void onSearchAlbumSoulseek?.(edition) : undefined,
            searchYouTube: onSearchAlbumYouTube ? () => onSearchAlbumYouTube?.(edition) : undefined,
          }}
          title={edition.name} artist={albumSecondary(edition)} expanded={Boolean(openAlbum)} loading={Boolean(openAlbum?.loading || action?.busy)}
          artwork={[edition, ...group.entries.filter(item => item.id !== edition.id)].flatMap(item => [item.artworkUrl, musicBrainzCover(item.sourceUrl)])}
          artworkLookup={entityArtworkLookup(edition) ?? group.entries.map(entityArtworkLookup).find(Boolean)}
          playDisabled={cannotAct} playLabel="Play" playAccessibleName={`Play saved tracks for ${edition.name}`} onPlay={() => void runListedAlbumAction(group, edition, rows => onPlay(rows[0], rows, 0))}
          onTitle={() => open(edition)} onTracks={() => toggleListedAlbum(group, edition)}
          onArtist={goToArtist}>
          {#snippet metadata()}
            <small class="album-card-meta">{[
              artistSourceLabel(edition.provider), releaseYear(edition.releaseDate),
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
            {:else if openAlbum?.error}<PageError class="album-status" message={openAlbum.error} onRetry={() => void showListedAlbumTracks(group, edition)} />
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
      <div class="artist-family-host" oncontextmenucapture={handleArtistProfileChooser}>
        <!-- Tapping the card opens the best profile (explicitly saved first, then the one with most tracks); the other profiles stay in the chooser below. -->
        <EntityCard class="artist-family" layout={entityLayout} round title={entry.name} label={`Open ${entry.name}`}
          meta={`${countLabel(group.entries.length, 'profile')} · ${countLabel(new Set(group.entries.map(profile => artistSourceLabel(profile.provider))).size, 'source')}`}
          menuLabel={`More actions for ${entry.name}`} onmenu={artistTrigger(bestArtistProfile(group.entries))} onOpen={() => open(bestArtistProfile(group.entries))}>
          {#snippet art()}<ArtworkImage urls={group.entries.map(profile => profile.artworkUrl)} artworkLookup={group.entries.map(entityArtworkLookup).find(Boolean)} />{/snippet}
          {#snippet extra()}
        <!-- svelte-ignore a11y_no_noninteractive_element_interactions (Keyboard shortcuts delegate from the summary and source profile buttons.) -->
        <details onkeydown={handleArtistProfileChooser}>
          <summary aria-keyshortcuts="Shift+F10 ContextMenu">Choose a source profile</summary>
          <div class="family-versions">
            {#each group.entries as profile (profile.id)}
              {@const label = artistSourceLabel(profile.provider)}
              {@const trackCount = countLabel(profile.trackCount, profile.provider === 'subsonic' || profile.provider === 'jellyfin' ? 'track' : savedNoun)}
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
          {/snippet}
        </EntityCard>
      </div>
    {:else}
      <EntityCard layout={entityLayout} round title={entry.name} menuLabel={`More actions for ${entry.name}`} onmenu={artistTrigger(entry)}
        meta={`${countLabel(entry.trackCount, entry.provider === 'subsonic' || entry.provider === 'jellyfin' ? 'track' : savedNoun)} · ${countLabel(entry.albumCount, 'album')}`}
        detail={[entry.explicitlySaved ? 'Saved artist' : '', artistSourceLabel(entry.provider)].filter(Boolean).join(' · ')}
        sourceBadge={entry.provider && entry.provider !== 'local' ? artistSourceLabel(entry.provider) : ''} onOpen={() => open(entry)}>
        {#snippet art()}<ArtworkImage artworkLookup={entityArtworkLookup(entry)} urls={[entry.artworkUrl]} />{/snippet}
      </EntityCard>
    {/if}{/each}</div>{/if}
  {#if letterIndexOn && letterList.length > 1}<LetterScrubber letters={letterList} onJump={jumpToLetter} />{/if}
  {#if (trackView ? tracks.length : items.length) < total}<button use:autoPage={{ key: `${browserState.tab}:${trackView ? tracks.length : items.length}:${total}`, enabled: !loading && !error, onMore: () => { onStateChange({ ...browserState, loadedCount: (trackView ? tracks.length : items.length) + 200 }); return load({ ...browserState }, true); } }} disabled={loading} onclick={() => { onStateChange({ ...browserState, loadedCount: (trackView ? tracks.length : items.length) + 200 }); void load({ ...browserState }, true); }}>Load more</button>{/if}
  {/if}
  {/if}
</section>
{#if artistMenu}
  <ActionSheet label={`Artist actions for ${artistMenu.entry.name}`} title={artistMenu.entry.name}
    groups={artistMenu.header ? headerArtistGroups(artistMenu.entry) : artistGroups(artistMenu.entry)} anchor={artistMenu.anchor} onClose={() => artistMenu = null} />
{/if}
{#if listedAlbumAction?.error && (artistListView || browserState.entity?.id === listedAlbumAction.groupKey)}<p role="alert">{listedAlbumAction.error}</p>{/if}
{#if showLocalMatch && localAlbumIds.length}<LocalAlbumMatch {localAlbumIds} {call} onClose={()=>showLocalMatch=false} onChanged={entry=>{showLocalMatch=false;onNavigate({...browserState,entity:entry,scroll:0,loadedCount:200});}} />{/if}

<style>
  @media (hover: none) {
    .library-browser :global(.entity-card :is(.cover-more, .ec-more)) { opacity: 1; pointer-events: auto; }
  }
  .library-browser { --library-inline-inset: 1rem; }
  :global(.app-shell.phone) .library-browser { --library-inline-inset: var(--phone-grid-inset, 8px); }
  .library-browser { --sticky-inset: var(--library-inline-inset); }
  .library-filter-bar { display: flex; gap: .25rem; align-items: center; }
  .library-filter-bar > :global(.list-header),
  .library-browser > :global(:is(.library-composers, .library-notes, .library-bookmarks) > .controls > .list-header) {
    position: static;
    min-width: 0;
  }
  .library-filter-bar :global(.layout-toggle button) { min-width: 44px; min-height: 44px; }
  .library-filter-bar :global(.by-place) { flex: none; width: 44px; height: 44px; }
  .entity-grid.album-grid { grid-template-columns:repeat(auto-fill,minmax(min(var(--grid-card-min,190px),100%),1fr)); }
  .album-card-meta,.album-status { color:var(--muted); }
  .album-status { margin:0; }
  .album-status[role="alert"] { color:var(--danger); }
  .album-edition-select { display:grid; gap:.2rem; min-width:0; }
  .album-edition-select select { max-width:100%; min-width:0; }
  .library-browser{min-height:0;flex:1;overflow:auto;padding:0 var(--library-inline-inset) 1rem;display:flex;flex-direction:column;gap:1rem}.controls,nav{display:flex;flex-wrap:wrap;align-items:center;gap:.5rem}.controls :global(.list-filter input){min-width:160px}
  .entity-grid{display:grid;grid-template-columns:repeat(auto-fill,minmax(min(var(--grid-card-min,155px),100%),1fr));gap:1rem}
  .entity-list{display:flex;flex-direction:column;gap:.1rem}
  .artist-family-host{min-width:0}
  .artist-family-host :global(.ec-grid){overflow:hidden}
  .entity-list .artist-family-host{display:grid}
  .family-versions{display:flex;flex-direction:column;gap:.4rem;width:100%;min-width:0;max-width:100%;box-sizing:border-box;margin-top:.5rem}
  .version-choice{display:flex;flex-direction:column;gap:.25rem;width:100%;min-width:0;max-width:100%;box-sizing:border-box;text-align:left;white-space:normal;overflow-wrap:anywhere}
  .artist-family-host :global(details){min-width:0;max-width:100%;box-sizing:border-box}
  .artist-family-host :global(summary){white-space:normal;overflow-wrap:anywhere}
  .album-header-links { display: flex; flex-wrap: wrap; gap: 8px; }
</style>
