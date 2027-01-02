<script lang="ts">
  import ConcertYoutubeLinks from "./ConcertYoutubeLinks.svelte";
  import { swappedDate } from "./lib/concert-youtube";
  import type { ConcertYoutubeRead } from "./lib/concert-youtube";
  import { onDestroy, onMount, tick, untrack, type Snippet } from "svelte";
  import { getScrollTop, onPageScroll, setScrollTop } from "./lib/page-scroll";
  import FilterPanel from "./FilterPanel.svelte";
  import ListHeader from "./ListHeader.svelte";
  import ListRow, { type RowMenuPoint } from "./ListRow.svelte";
  import ArtistRow from "./ArtistRow.svelte";
  import { artistPictures, linkedArtistPicture } from "./lib/artist-pictures.svelte";
  import { transport } from "./lib/api";
  import { chosenValues, defaultState, type ListFilterSpec, type ListFilterState } from "./lib/list-filters";
  import ListStatusLine from "./ListStatusLine.svelte";
  import Tabs from "./Tabs.svelte";
  import InfoPopover from "./InfoPopover.svelte";
  import ActionSheet from "./ActionSheet.svelte";
  import AlbumHeader from "./AlbumHeader.svelte";
  import MenuIcon from "./MenuIcon.svelte";
  import TrackList from "./TrackList.svelte";
  import { scrollPage } from "./lib/auto-page";
  import { isPhone, isPhoneLandscape, isSmallPhone } from "./lib/phone.svelte";
  import PhoneSheet from "./PhoneSheet.svelte";
  import { buildActionGroups, ZIP_LABEL } from "./lib/track-actions";
  import type { Track } from "./lib/types";
  import { matchesListFilter } from "./lib/list-filter";
  import PhoneSearchHeader, { type PhoneSearchNav } from "./PhoneSearchHeader.svelte";
  import {
    initialLiveConcertsState, liveConcertCall, liveDuration, liveQueryFits, MAX_LIVE_QUERY_LENGTH, relistenLink,
    collectionPage, rememberViewedShow, concertDate, shortConcertDate, setlistLink, verifiedLiveArtist, viewedShowsForArtist, withoutConcertYoutube,
    type ConcertTrackActions, type LiveArtist, type LiveCollection, type LiveCollectionShow, type LiveConcertCall, type LiveConcertsEntry, type LiveConcertsState,
    type LivePage, type LiveShow, type LiveVenue, type ShowList, type ShowQuery,
  } from "./lib/live-concerts";

  let { phoneNav, entry = {}, allowed, youtubeAllowed = false, youtubeRequest, initialState, onStateChange, onNavigate, request = liveConcertCall, tracks = {}, mobileBack, guest = false, embedded, onOpenShow }: {
    /** Phone: this page draws the one top row, with the field of the shown list in it. */
    phoneNav?: PhoneSearchNav;
    entry?: LiveConcertsEntry;
    allowed: boolean;
    youtubeAllowed?: boolean;
    youtubeRequest?: ConcertYoutubeRead;
    initialState?: LiveConcertsState;
    onStateChange?: (state: LiveConcertsState) => void;
    onNavigate?: () => void;
    request?: LiveConcertCall;
    tracks?: ConcertTrackActions;
    /** Phone: the Back button of the album-style header of one concert. */
    mobileBack?: Snippet;
    guest?: boolean;
    /** Inside an artist's page: that artist's concert list, without the page around it. */
    embedded?: LiveArtist;
    onOpenShow?: (artist: LiveArtist, show: LiveShow) => void;
  } = $props();
  const artworkCall = <T,>(command: string, args: Record<string, unknown>) => transport().call(command, args) as Promise<T>;

  const pageSize = 20;
  const maxRows = 100;
  const maxVenues = 500;
  const historyLimit = 12;
  const artistShows = (artist: LiveArtist, venue?: LiveVenue): ShowsPage =>
    ({ kind: "shows", artist, venues: venue ? [venue] : [], from: "", to: "", song: "", find: "", years: [], results: null });
  const firstState = (): LiveConcertsState => embedded
    ? { ...initialLiveConcertsState(entry), current: { page: artistShows(embedded), scroll: 0 } }
    : initialLiveConcertsState(entry);
  let navigation = $state.raw<LiveConcertsState>(untrack(() => allowed && initialState ? initialState : firstState()));
  let page = $derived(navigation.current.page);
  let heading = $state<HTMLElement>();
  let element = $state<HTMLElement>();
  let controller: AbortController | null = null;
  let loading = $state("");
  let error = $state("");
  let retry = $state.raw<(() => void) | null>(null);
  let filtersOpen = $state(false);
  type ShowsPage = Extract<LivePage, { kind: "shows" }>;
  /** Every venue of one artist, read when the filter window is first opened. */
  let allVenues = $state.raw<{ artistId: string; venues: LiveVenue[] } | null>(null);
  let venueController: AbortController | null = null;
  let songTimer: ReturnType<typeof setTimeout> | undefined;
  type CollectionView = Extract<LivePage, { kind: "collection" }>;
  /** Read when the filter window is first opened. */
  let collections = $state.raw<LiveCollection[] | null>(null);
  let collectionsAsked = false;
  // A new list starts paging afresh.
  let pagingScope = $state(0);
  let namesController: AbortController | null = null;
  // Narrows the loaded rows of the current page; it never asks Relisten again.
  let loadedFilter = $state("");
  const listed = (current: ShowsPage) => (current.results?.shows ?? []).filter(show =>
    matchesListFilter(current.find, show.date, show.venue?.name, show.venue?.location));
  const loaded = $derived.by(() => {
    const current = navigation.current.page;
    if (current.kind === "show" || !current.results) return { total: 0, shown: 0, more: false, noun: "concert" };
    // A collection is narrowed where it is kept, so every loaded row is shown.
    if (current.kind === "collection") return { total: current.results.total, shown: current.results.total, more: false, noun: "recording" };
    if (current.kind === "shows") return { total: current.results.shows.length, shown: listed(current).length, more: current.results.truncated || current.results.next.length > 0, noun: "concert" };
    switch (current.kind) {
      case "artists": return { total: current.results.artists.length, shown: current.results.artists.filter(row => matchesListFilter(loadedFilter, row.name)).length, more: current.results.truncated, noun: "artist" };
      case "venues": return { total: current.results.venues.length, shown: current.results.venues.filter(row => matchesListFilter(loadedFilter, row.name, row.location)).length, more: current.results.truncated || current.results.nextOffset !== null, noun: "venue" };
      case "songs": return { total: current.results.songs.length, shown: current.results.songs.filter(row => matchesListFilter(loadedFilter, row.title)).length, more: Boolean(current.results.truncated), noun: "song" };
    }
  });
  let viewport: HTMLElement | null = null;
  let positionRevision = 0;

  function save(next: LiveConcertsState) {
    navigation = next;
    onStateChange?.(next);
  }

  function updatePage(next: LivePage) {
    save({ ...navigation, current: { ...navigation.current, page: next } });
  }

  function stop() {
    namesController?.abort();
    namesController = null;
    clearTimeout(songTimer);
    controller?.abort();
    controller = null;
    loading = "";
    error = "";
    retry = null;
  }

  $effect(() => {
    if (allowed) return;
    untrack(() => {
      stop();
      save(firstState());
    });
  });

  $effect(() => {
    if (youtubeAllowed || !allowed) return;
    untrack(() => {
      const clean = withoutConcertYoutube(navigation);
      if (clean !== navigation) save(clean);
    });
  });

  onMount(() => {
    // Inside another page that page scrolls, not this list.
    viewport = embedded ? null : element ?? null;
    const shown = navigation.current.page;
    if (shown.kind === "show" && !shown.details) loadShow(shown);
    if (embedded && shown.kind === "shows" && !shown.results) searchShows(shown);
    if (!viewport) return;
    const scrollOwner = viewport;
    setScrollTop(scrollOwner, navigation.current.scroll);
    heading?.focus({ preventScroll: true });
    function recordScroll() {
      const scroll = getScrollTop(scrollOwner);
      if (scroll !== navigation.current.scroll) save({ ...navigation, current: { ...navigation.current, scroll } });
    }
    const pageScroll = onPageScroll(scrollOwner, recordScroll);
    // Opened for a named artist (artist page, "Find live versions"): search at once. A page returned to by Back
    // already holds its results, so it is not read again and keeps its place.
    const first = navigation.current.page;
    if (first.kind === "collection" && !first.results) searchCollection(first);
    if (entry.artist && !navigation.history.length && first.kind === "artists" && !first.results && first.query === entry.artist.name.trim()) searchArtists(first);
    scrollOwner.addEventListener("scroll", recordScroll, { passive: true });
    return () => {
      pageScroll.destroy();
      scrollOwner.removeEventListener("scroll", recordScroll);
    };
  });

  onDestroy(() => { positionRevision++; clearTimeout(songTimer); controller?.abort(); namesController?.abort(); venueController?.abort(); });

  $effect(() => {
    if (filtersOpen) untrack(() => { void loadVenues(); void loadCollections(); });
  });

  /** Only for a date like 8 May that could be read as 5 August: whether the artist played then too. Asked when a
   *  song is looked up on YouTube, so that opening a concert reads nothing more. */
  const swappedKnown = new Map<string, boolean>();
  async function swappedListed(artistId: string, date: string): Promise<boolean | undefined> {
    const other = swappedDate(date), key = `${artistId} ${date}`;
    if (!other || swappedKnown.has(key)) return swappedKnown.get(key);
    const signal = new AbortController().signal;
    let offset: number | undefined, cursor: string | undefined;
    for (let read = 0; read < 10; read++) {
      const result = await request("list_live_shows", { artistId, year: Number(other.slice(0, 4)), limit: 100, ...(cursor ? { cursor } : offset ? { offset } : {}) }, signal);
      const listed = result.shows.some(show => show.date === other);
      cursor = result.nextCursor ?? undefined;
      offset = forwardOffset(result.nextOffset, offset) ?? undefined;
      // "Not listed" is only said of a year read whole.
      if (listed || (!cursor && !offset && !result.truncated)) { swappedKnown.set(key, listed); return listed; }
      if (!cursor && !offset) break;
    }
    return undefined;
  }

  // A concert that comes back before its song names arrived asks again.
  $effect(() => {
    if (allowed && page.kind === "show" && page.details?.setlistAvailable) untrack(() => { if (!namesController) void fillNames(); });
  });

  /** The second, quiet step: setlist.fm answers later than the tape, and its names replace the blank ones in place. */
  async function fillNames() {
    const current = page;
    if (current.kind !== "show") return;
    const active = namesController = new AbortController();
    try {
      const result = await request("get_live_show", {
        artistId: current.artist.id, date: current.show.date, showId: current.show.id, setlist: true,
      }, active.signal);
      const shown = page;
      if (!allowed || active.signal.aborted || shown.kind !== "show" || shown.show.id !== current.show.id || result.show.id !== current.show.id) return;
      updatePage({ ...shown, details: result });
    } catch {
      // The tape plays without these names.
    } finally {
      if (namesController === active) namesController = null;
    }
  }

  async function restorePosition(scroll: number) {
    const revision = ++positionRevision;
    await tick();
    if (revision !== positionRevision || !allowed) return;
    if (!embedded) heading?.focus({ preventScroll: true });
    if (viewport) setScrollTop(viewport, scroll);
  }

  /** `step` is a page Back returns from. Switching a tab or a filter replaces the page instead. */
  const filterable = $derived(["artists", "collection", "shows"].includes(navigation.current.page.kind) || Boolean(loaded.total));
  const serverFilters = (current: ShowsPage) => Number(current.venues.length > 0) + Number(Boolean(current.from || current.to)) + Number(Boolean(current.song.trim()));
  const collectionFilters = (current: CollectionView) => Number(Boolean(current.query.trim())) + Number(current.venues.length > 0) + Number(Boolean(current.from || current.to));
  const activeFilters = $derived(navigation.current.page.kind === "collection" ? collectionFilters(navigation.current.page) : navigation.current.page.kind === "shows"
    ? serverFilters(navigation.current.page) + Number(Boolean(navigation.current.page.find.trim()))
    : Number(Boolean(loadedFilter.trim())));
  let rowMenu = $state.raw<{ title: string; url: string; point: RowMenuPoint } | null>(null);
  const resettable = $derived(activeFilters > 0);
  function resetFilters() {
    loadedFilter = "";
    const current = navigation.current.page;
    if (current.kind === "collection") applyCollection(collectionPage(current.collection));
    if (current.kind !== "shows") return;
    if (serverFilters(current)) applyShows({ ...current, venues: [], from: "", to: "", song: "", find: "" });
    else updatePage({ ...current, find: "" });
  }

  async function loadCollections() {
    if (collectionsAsked || !allowed) return;
    collectionsAsked = true;
    try { collections = (await request("list_live_collections", {}, new AbortController().signal)).collections; }
    catch { collectionsAsked = false; }
  }

  function openCollection(collection: { id: string; name: string }, step = true) {
    const next = collectionPage(collection);
    navigate(next, step);
    searchCollection(next);
  }

  function searchCollection(current: CollectionView, more = false) {
    if (more && (loading || page !== current)) return;
    if (!more) pagingScope++;
    const offset = more ? current.results?.nextOffset : null;
    const prior = more ? current.results?.shows ?? [] : [];
    const limit = Math.min(pageSize, maxRows - prior.length);
    if (limit <= 0 || (more && offset == null)) return;
    const [from, to] = current.from && current.to && current.from > current.to ? [current.to, current.from] : [current.from, current.to];
    void load("Recordings", signal => request("list_live_collection_shows", {
      collectionId: current.collection.id, limit,
      ...(current.query.trim() ? { query: current.query.trim() } : {}),
      ...(current.venues.length ? { venues: current.venues } : {}),
      ...(from ? { yearFrom: Number(from) } : {}), ...(to ? { yearTo: Number(to) } : {}),
      ...(offset == null ? {} : { offset }),
    }, signal), result => updatePage({ ...current, results: { ...result, shows: [...prior, ...result.shows].slice(0, maxRows), nextOffset: forwardOffset(result.nextOffset, offset) } }));
  }

  function applyCollection(changed: CollectionView) {
    stop();
    // Keep what the filter window offers while the new rows are on their way.
    const next = { ...changed, results: changed.results ? { ...changed.results, shows: [], total: 0, nextOffset: null } : null };
    updatePage(next);
    searchCollection(next);
  }

  function collectionSpec(current: CollectionView): ListFilterSpec {
    const halls = new Map<string, string>();
    for (const venue of current.results?.venues ?? []) halls.set(venue.name.replaceAll(",", " "), `${venue.name} (${venue.showCount ?? 0})`);
    for (const name of current.venues) if (!halls.has(name)) halls.set(name, name);
    const years = [{ id: "", label: "Any" }, ...(current.results?.years ?? []).map(year => ({ id: String(year.year), label: String(year.year) }))];
    const known = collections ?? [];
    return {
      id: "concert-collection",
      extras: [
        { id: "collection", label: "Collection", section: "source", none: "", select: true, transient: true,
          choices: [{ id: "", label: "All" }, ...(known.some(row => row.id === current.collection.id) ? [] : [current.collection]), ...known].map(row => ({ id: row.id, label: "name" in row ? row.name : row.label })) },
        { id: "artist", label: "Artist or event", section: "source", none: "", input: "text", maxLength: MAX_LIVE_QUERY_LENGTH, transient: true, choices: [] },
        { id: "venue", label: "Venue", section: "source", none: "", multi: {}, placeholder: "Add a venue…", transient: true, choices: [...halls].map(([id, label]) => ({ id, label })) },
        { id: "from", label: "Years from", section: "source", none: "", select: true, half: true, transient: true, choices: years },
        { id: "to", label: "to", ariaLabel: "Years to", section: "source", none: "", select: true, half: true, transient: true, choices: years },
      ],
    };
  }

  function collectionFilter(current: CollectionView, spec: ListFilterSpec): ListFilterState {
    return { ...defaultState(spec), extras: { collection: current.collection.id, artist: current.query, venue: current.venues.join(","), from: current.from, to: current.to } };
  }

  function chooseCollection(id: string) {
    const chosen = collections?.find(row => row.id === id);
    if (chosen) openCollection({ id: chosen.id, name: chosen.name }, navigation.current.page.kind !== "collection");
    else if (!id) { stop(); navigate({ kind: "artists", query: "", results: null }, false); }
  }

  function changeCollection(next: ListFilterState) {
    const current = page;
    if (current.kind !== "collection") return;
    const id = next.extras.collection ?? "";
    // Reset gives back every field's default, the collection's included: that stays.
    if (id && id !== current.collection.id) { chooseCollection(id); return; }
    if (next.extras.collection === "") { chooseCollection(""); return; }
    const changed: CollectionView = { ...current, query: next.extras.artist ?? "", venues: chosenValues(next, "venue"), from: next.extras.from ?? "", to: next.extras.to ?? "" };
    if (changed.query !== current.query) {
      stop();
      updatePage(changed);
      songTimer = setTimeout(() => applyCollection(changed), 500);
    } else applyCollection(changed);
  }

  function showsSpec(current: ShowsPage): ListFilterSpec {
    const venues = new Map<string, string>();
    // A hall's number counts concerts under the other filters. With a year, song or typed filter that is only
    // known once every concert is here and no hall narrows them; until then no number is shown.
    const narrowed = Boolean(current.from || current.to || current.song.trim() || current.find.trim());
    const results = current.results;
    const whole = results && !current.venues.length && results.nextCursor === null && results.nextOffset === null;
    const tally = new Map<string, number>();
    if (narrowed && whole) for (const show of listed(current)) if (show.venue?.id) tally.set(show.venue.id, (tally.get(show.venue.id) ?? 0) + 1);
    for (const venue of [...(allVenues?.artistId === current.artist.id ? allVenues.venues : []), ...(current.results?.shows ?? []).flatMap(show => show.venue ? [show.venue] : []), ...current.venues]) {
      if (!venue.id) continue;
      const count = !narrowed ? venue.showCount ?? null : whole ? tally.get(venue.id) ?? 0 : null;
      if (count !== null || !venues.has(venue.id)) venues.set(venue.id, count === null ? venue.name : `${venue.name} (${count})`);
    }
    const years = [{ id: "", label: "Any" }, ...current.years.map(year => ({ id: String(year.year), label: String(year.year) }))];
    return {
      id: "concert-shows",
      sorts: [{ id: "releaseDate", label: "Date" }],
      defaultSort: "releaseDate",
      defaultDir: "desc",
      extras: [
        { id: "venue", label: "Venue", section: "source", none: "", multi: {}, placeholder: "Add a venue…", transient: true,
          choices: [...venues].map(([id, label]) => ({ id, label })).sort((a, b) => a.label.localeCompare(b.label)) },
        { id: "from", label: "Years from", section: "source", none: "", select: true, half: true, transient: true, choices: years },
        { id: "to", label: "to", ariaLabel: "Years to", section: "source", none: "", select: true, half: true, transient: true, choices: years },
        { id: "song", label: "Song", section: "source", none: "", input: "text", placeholder: "Song title", maxLength: MAX_LIVE_QUERY_LENGTH, transient: true, choices: [] },
      ],
    };
  }

  function showsFilter(current: ShowsPage, spec: ListFilterSpec): ListFilterState {
    return { ...defaultState(spec), sort: "releaseDate", dir: current.oldest ? "asc" : "desc", extras: { venue: current.venues.map(venue => venue.id).join(","), from: current.from, to: current.to, song: current.song } };
  }

  function changeShows(next: ListFilterState) {
    const current = page;
    if (current.kind !== "shows") return;
    const ids = chosenValues(next, "venue");
    const known = [...current.venues, ...(allVenues?.venues ?? []), ...(current.results?.shows ?? []).flatMap(show => show.venue ? [show.venue] : [])];
    const venues = ids.flatMap(id => known.find(venue => venue.id === id) ?? []);
    const changed: ShowsPage = { ...current, venues, from: next.extras.from ?? "", to: next.extras.to ?? "", song: next.extras.song ?? "", oldest: next.dir === "asc" };
    const asked = (value: ShowsPage) => JSON.stringify([value.venues.map(venue => venue.id), value.from, value.to, value.song.trim(), Boolean(value.oldest)]);
    if (asked(changed) === asked(current)) { updatePage(changed); return; }
    // A song title is typed: wait for the typing to stop.
    if (changed.song !== current.song) {
      stop();
      updatePage(changed);
      songTimer = setTimeout(() => applyShows(changed), 500);
    } else applyShows(changed);
  }

  function applyShows(changed: ShowsPage) {
    stop();
    const next = { ...changed, results: null };
    updatePage(next);
    searchShows(next);
  }

  async function loadVenues() {
    const current = page;
    if (current.kind !== "shows" || allVenues?.artistId === current.artist.id || venueController) return;
    const active = venueController = new AbortController();
    const venues: LiveVenue[] = [];
    try {
      for (let offset: number | null = 0; offset !== null && venues.length < maxVenues;) {
        const result: Awaited<ReturnType<typeof request<"list_live_venues">>> = await request("list_live_venues",
          { artistId: current.artist.id, limit: 50, ...(offset ? { offset } : {}) }, active.signal);
        venues.push(...result.venues);
        offset = forwardOffset(result.nextOffset, offset);
      }
      if (!active.signal.aborted) allVenues = { artistId: current.artist.id, venues };
    } catch {
      // The venues of the listed concerts remain to choose from.
    } finally {
      if (venueController === active) venueController = null;
    }
  }

  /** Shows, Venues and Live songs are pages of one artist: the phone chooses them in the type button. */
  const concertPages = $derived.by(() => {
    const current = navigation.current.page;
    if (current.kind === "artists" || current.kind === "collection") return undefined;
    return { title: "Concerts", value: current.kind === "show" ? "shows" : current.kind,
      items: [{ id: "shows", label: "Shows" }, { id: "venues", label: "Venues" }, { id: "songs", label: "Live songs" }],
      onPage: (id: string) => {
        if (id === "shows") openShows(current.artist, undefined, false);
        else if (id === "venues") openVenues(current.artist, false);
        else openSongs(current.artist, "", false);
      } };
  });

  function navigate(next: LivePage, step = true) {
    stop();
    pagingScope++;
    loadedFilter = "";
    const current = { ...navigation.current, scroll: viewport ? getScrollTop(viewport) : navigation.current.scroll };
    if (onNavigate && step) {
      save({ ...navigation, current });
      onNavigate();
    }
    save({
      ...navigation,
      current: { page: next, scroll: 0 },
      history: onNavigate ? [] : step ? [...navigation.history, current].slice(-historyLimit) : navigation.history,
      future: [],
    });
    void restorePosition(0);
  }

  export function back(): boolean {
    const previous = navigation.history[navigation.history.length - 1];
    if (!allowed || !previous) return false;
    stop();
    pagingScope++;
    save({ ...navigation, current: previous, history: navigation.history.slice(0, -1), future: [navigation.current, ...navigation.future] });
    void restorePosition(previous.scroll);
    return true;
  }

  export function forward(): boolean {
    const next = navigation.future[0];
    if (!allowed || !next) return false;
    stop();
    pagingScope++;
    save({ ...navigation, current: next, history: [...navigation.history, navigation.current], future: navigation.future.slice(1) });
    void restorePosition(next.scroll);
    return true;
  }

  async function load<T>(label: string, read: (signal: AbortSignal) => Promise<T>, apply: (result: T) => void) {
    if (!allowed) return;
    stop();
    const active = controller = new AbortController();
    loading = label;
    try {
      const result = await read(active.signal);
      if (allowed && controller === active && !active.signal.aborted) apply(result);
    } catch {
      if (allowed && controller === active && !active.signal.aborted) {
        error = `Could not load ${label.toLowerCase()}.`;
        retry = () => void load(label, read, apply);
      }
    } finally {
      if (controller === active) {
        controller = null;
        loading = "";
      }
    }
  }

  function edit(next: LivePage) {
    stop();
    pagingScope++;
    updatePage(next);
  }

  function forwardOffset(next: number | null | undefined, current: number | null | undefined): number | null {
    return next != null && Number.isSafeInteger(next) && next > (current ?? 0) ? next : null;
  }

  function searchArtists(current: Extract<LivePage, { kind: "artists" }>, more = false) {
    if (more && (loading || page !== current)) return;
    if (!more) pagingScope++;
    const query = current.query.trim();
    const offset = more ? current.results?.nextOffset : null;
    const prior = more ? current.results?.artists ?? [] : [];
    if (!query || !liveQueryFits(query) || (more && offset == null)) return;
    void load("Artists", signal => request("search_live_artists", { query, limit: pageSize, ...(offset == null ? {} : { offset }) }, signal), result => {
      updatePage({ ...current, results: {
        ...result,
        artists: [...new Map([...prior, ...result.artists].map(artist => [artist.id, artist])).values()].slice(0, maxRows),
        nextOffset: forwardOffset(result.nextOffset, offset),
      } });
      if (!more && query === entry.artist?.name.trim()) {
        const verified = verifiedLiveArtist(result.artists, entry.artist.musicbrainzId);
        if (verified) selectArtist(verified);
      }
    });
  }

  function selectArtist(artist: LiveArtist) {
    if (entry.mode === "venues") {
      openVenues(artist);
    } else if (entry.song?.trim()) {
      openSongs(artist, entry.song.trim());
    } else {
      openShows(artist);
    }
  }

  const pageLabels = { shows: "Shows", venues: "Venues", songs: "Live songs" };
  const narrowEmbed = $derived(Boolean(embedded) && isPhone());
  let pagesOpen = $state(false);
  function openPage(artist: LiveArtist, id: string) {
    if (id === "shows") openShows(artist, undefined, false); else if (id === "venues") openVenues(artist, false); else openSongs(artist, "", false);
  }

  function openShows(artist: LiveArtist, venue?: LiveVenue, step = true) {
    const next = artistShows(artist, venue);
    navigate(next, step);
    searchShows(next);
  }

  /** The years asked for, newest first; either end may be open. */
  function yearSpan(current: ShowsPage): number[] {
    const [low, high] = [Number(current.from) || 0, Number(current.to) || 9999].sort((a, b) => a - b);
    return current.years.map(row => row.year).filter(year => year >= low! && year <= high!).sort((a, b) => current.oldest ? a - b : b - a);
  }

  /** The first requests for what is chosen. Relisten takes one venue or one year at a time. */
  function showQueries(current: ShowsPage): ShowQuery[] {
    if (current.venues.length) return current.venues.flatMap(venue => venue.id ? [{ venueId: venue.id }] : []);
    // Relisten lists newest first, so the oldest are read year by year, each year whole.
    if (!current.from && !current.to && !(current.oldest && current.years.length)) return [{}];
    const year = yearSpan(current)[0];
    return year === undefined ? [] : [{ year }];
  }

  async function readShows(current: ShowsPage, queries: ShowQuery[], signal: AbortSignal) {
    const inSpan = (show: LiveShow) => {
      const year = Number(show.date.slice(0, 4));
      const [low, high] = [Number(current.from) || 0, Number(current.to) || 9999].sort((a, b) => a - b);
      return year >= low! && year <= high!;
    };
    const shows: LiveShow[] = [], next: ShowQuery[] = [];
    let years = current.years, truncated = false;
    if (current.song.trim()) {
      const viewedShows = viewedShowsForArtist(navigation.viewed, current.artist.id);
      const offset = queries[0]?.offset;
      const result = await request("search_live_songs", { artistId: current.artist.id, query: current.song.trim(),
        ...(viewedShows.length ? { viewedShows } : {}), ...(offset ? { offset } : {}) }, signal);
      const chosen = new Set(current.venues.map(venue => venue.id));
      shows.push(...result.songs.flatMap(song => song.shows).filter(show => inSpan(show) && (!chosen.size || chosen.has(show.venue?.id ?? null))));
      const more = forwardOffset(result.nextOffset, offset);
      if (more !== null) next.push({ offset: more });
      truncated = result.coverage !== "catalog" || Boolean(result.truncated) && more === null;
    } else {
      const pending = [...queries];
      let whole = 0;
      for (const query of pending) {
        const result = await request("list_live_shows", { artistId: current.artist.id, ...query, limit: pageSize }, signal);
        if (result.years.length) years = result.years;
        shows.push(...result.shows.filter(inSpan));
        const offset = forwardOffset(result.nextOffset, query.offset);
        // Oldest first: the rest of this year or venue is read now, before anything is put in order.
        const later = current.oldest && whole < maxRows / pageSize ? pending : next;
        if (current.oldest) whole++;
        if (result.nextCursor && result.nextCursor !== query.cursor) later.push({ ...query, cursor: result.nextCursor });
        else if (offset !== null) later.push({ ...query, offset });
        else if (query.year !== undefined) {
          const span = yearSpan({ ...current, years });
          const following = span[span.indexOf(query.year) + 1];
          if (span.includes(query.year) && following !== undefined) next.push({ year: following });
        } else truncated ||= result.truncated;
      }
    }
    return { shows, next, truncated, years };
  }

  function searchShows(current: ShowsPage, more = false) {
    if (more && (loading || page !== current)) return;
    if (!more) pagingScope++;
    const prior = more ? current.results?.shows ?? [] : [];
    const queries = more ? current.results?.next ?? [] : showQueries(current);
    if (prior.length >= maxRows || (more && !queries.length)) return;
    // Years are only known once the artist's list has been read.
    if (!queries.length && !current.song.trim()) { updatePage({ ...current, results: { shows: [], next: [], truncated: false } }); return; }
    void load("Shows", signal => readShows(current, queries, signal), result => {
      const shows = [...new Map([...prior, ...result.shows].map(show => [`${show.id}:${show.date}`, show])).values()];
      // Every list is put in order here, whatever order the answers came in.
      shows.sort((a, b) => current.oldest ? a.date.localeCompare(b.date) : b.date.localeCompare(a.date));
      const results: ShowList = { shows: shows.slice(0, maxRows), next: result.next, truncated: result.truncated };
      updatePage({ ...current, years: result.years, results });
    });
  }

  function openVenues(artist: LiveArtist, step = true) {
    const next = { kind: "venues", artist, query: "", results: null } as const;
    navigate(next, step);
    searchVenues(next);
  }

  function searchVenues(current: Extract<LivePage, { kind: "venues" }>, more = false) {
    if (more && (loading || page !== current)) return;
    if (!more) pagingScope++;
    const offset = more ? current.results?.nextOffset : null;
    const prior = more ? current.results?.venues ?? [] : [];
    const limit = Math.min(pageSize, maxRows - prior.length);
    const query = current.query.trim();
    if (!liveQueryFits(query) || limit <= 0 || (more && offset == null)) return;
    void load("Venues", signal => request("list_live_venues", {
      artistId: current.artist.id, limit,
      ...(query ? { query } : {}),
      ...(offset == null ? {} : { offset }),
    }, signal), result => updatePage({
      ...current, results: { ...result, venues: [...new Map([...prior, ...result.venues].map(venue => [venueKey(venue), venue])).values()].slice(0, maxRows), nextOffset: forwardOffset(result.nextOffset, offset) },
    }));
  }

  function openSongs(artist: LiveArtist, query = "", step = true) {
    const next = { kind: "songs", artist, query, results: null } as const;
    navigate(next, step);
    if (query) searchSongs(next);
  }

  function searchSongs(current: Extract<LivePage, { kind: "songs" }>, more = false) {
    if (more && (loading || page !== current)) return;
    if (!more) pagingScope++;
    const query = current.query.trim();
    const offset = more ? current.results?.nextOffset : null;
    const prior = more ? current.results?.songs ?? [] : [];
    if (!query || !liveQueryFits(query) || (more && offset == null)) return;
    const viewedShows = viewedShowsForArtist(navigation.viewed, current.artist.id);
    void load("Live songs", signal => request("search_live_songs", {
      artistId: current.artist.id, query, ...(viewedShows.length ? { viewedShows } : {}), ...(offset == null ? {} : { offset }),
    }, signal), result => updatePage({ ...current, results: {
      ...result,
      songs: [...new Map([...prior, ...result.songs].map(song => [song.id, song])).values()].slice(0, maxRows),
      nextOffset: forwardOffset(result.nextOffset, offset),
    } }));
  }

  function venueKey(venue: LiveVenue): string {
    return venue.id ?? JSON.stringify([venue.name, venue.location]);
  }

  function openShow(artist: LiveArtist, show: LiveShow, song?: string) {
    if (onOpenShow) { onOpenShow(artist, show); return; }
    const listedNow = page.kind === "shows" ? page.results?.shows : page.kind === "collection" ? page.results?.shows.filter(row => row.artist.id === artist.id) : undefined;
    const sameDay = listedNow?.filter(row => row.date === show.date).length;
    const next = { kind: "show", artist, show, song, details: null, sourceId: null, ...(sameDay && sameDay > 1 ? { sameDay } : {}) } as const;
    navigate(next);
    loadShow(next);
  }

  function loadShow(current: Extract<LivePage, { kind: "show" }>) {
    void load("Concert", signal => request("get_live_show", {
      artistId: current.artist.id, date: current.show.date, showId: current.show.id,
    }, signal), result => {
      if (result.show.id !== current.show.id || result.show.date !== current.show.date) throw new Error("Show identity changed");
      const shown = page;
      if (shown.kind !== "show" || shown.artist.id !== current.artist.id || shown.show.id !== current.show.id ||
          shown.show.date !== current.show.date) return;
      const sourceId = result.sources.find(source => source.id === shown.sourceId)?.id ?? result.sources[0]?.id ?? null;
      save({
        ...navigation,
        current: { ...navigation.current, page: { ...shown, details: result, sourceId,
          youtube: sourceId === shown.sourceId ? shown.youtube : undefined } },
        viewed: rememberViewedShow(navigation.viewed, current.artist.id, current.show),
      });
      if (result.setlistAvailable) void fillNames();
    });
  }

  // One concert looks and behaves like an album page.
  const compact = $derived(Boolean(mobileBack) && isSmallPhone() && !isPhoneLandscape());
  const sources = $derived(page.kind === "show" ? page.details?.sources ?? [] : []);
  const tape = $derived(page.kind === "show" ? sources.find(source => source.id === page.sourceId) : undefined);
  const songs = $derived((tape?.tracks ?? []).flatMap(song => song.track ? [song.track] : []));
  /** Songs the tape has no audio for keep their place in the list. */
  const songRows = $derived.by(() => {
    if (!tape || songs.length === tape.tracks.length) return undefined;
    let trackIndex = 0;
    return tape.tracks.map(song => song.track
      ? { kind: "track" as const, key: song.id, trackIndex: trackIndex++ }
      : { kind: "status" as const, key: song.id, title: song.title, detail: "No audio on this recording" });
  });
  const songNumbers = $derived(new Map((tape?.tracks ?? []).flatMap((song, index) => song.track ? [[song.track.id, index + 1] as const] : [])));
  const fromSetlist = $derived(setlistLink(tape?.tracks.find(song => song.titleSource)?.titleSource?.url));
  let menuAnchor = $state.raw<{ left: number; top: number; right: number; bottom: number } | null>(null);
  let menuOpen = $state(false);
  let selectRequest = $state(0);
  let status = $state("");

  function chooseTape(id: string) {
    const current = page;
    if (current.kind === "show") updatePage({ ...current, sourceId: id, youtube: undefined });
  }
  function play(list: Track[]) {
    if (list.length) void tracks.onPlay?.(list[0]!, list, 0);
  }
  function shuffle() {
    const list = [...songs];
    for (let i = list.length - 1; i > 0; i--) { const j = Math.floor(Math.random() * (i + 1)); [list[i], list[j]] = [list[j]!, list[i]!]; }
    play(list);
  }
  async function act(failed: string, run: () => unknown, done = "") {
    status = "";
    try { await run(); status = done; }
    catch (failure) { status = `${failed}: ${failure instanceof Error ? failure.message : String(failure)}`; }
  }
  const saveConcert = $derived(tracks.onSaveAlbum ? () => void act("Could not save the concert", () => tracks.onSaveAlbum!(songs), "Saved to Library.") : undefined);
  function menuGroups(link: string | null) {
    const title = songs[0]?.album || "Concert";
    const off = !songs.length;
    return buildActionGroups("album", {
      shuffle: compact ? { run: shuffle, disabled: off } : undefined,
      next: tracks.onQueueTracks ? { run: () => void act("Could not queue the concert", () => tracks.onQueueTracks!(songs, "next")), disabled: off } : undefined,
      queue: tracks.onQueueTracks ? { run: () => void act("Could not queue the concert", () => tracks.onQueueTracks!(songs, "append")), disabled: off } : undefined,
      playlist: tracks.onAddSelectedToPlaylist ? { run: () => void act("Could not add the concert to a playlist", () => tracks.onAddSelectedToPlaylist!(songs)), disabled: off } : undefined,
      save: compact && saveConcert ? { run: saveConcert, disabled: off } : undefined,
      select: songs.length ? () => { selectRequest++; } : undefined,
      source: link ? { run: () => { window.open(link, "_blank", "noopener,noreferrer"); }, label: "Show on Relisten" } : undefined,
      download: tracks.onDownloadAlbum ? { run: () => void act("Could not download the concert", () => tracks.onDownloadAlbum!(songs)), label: "Download concert", disabled: off } : undefined,
      zip: tracks.onZipAlbum ? { run: () => void act("Could not download the concert", () => tracks.onZipAlbum!(songs, title)), label: ZIP_LABEL, disabled: off } : undefined,
    }, { hideDisabled: true });
  }
  function openMenu(button: HTMLElement) {
    const box = button.getBoundingClientRect();
    menuAnchor = { left: box.left, top: box.top, right: box.right, bottom: box.bottom };
    menuOpen = true;
  }
</script>

{#snippet showRows(artist: LiveArtist, shows: LiveShow[], song?: string)}
  <ul class="results rows">
    {#each shows as show (`${show.id}:${show.date}`)}
      {@const url = relistenLink(show.url, artist.slug, show.date)}
      {@const hall = show.venue?.name ?? "Venue unknown"}
      {@const menu = `${concertDate(show.date)} · ${hall}`}
      <ListRow as="li" class="concert-row" title={hall}
        subtitle={[shortConcertDate(show.date), show.venue?.location, (show.sourceCount ?? 0) > 1 ? `${show.sourceCount} recordings` : ""].filter(Boolean).join(" · ")}
        onclick={() => openShow(artist, show, song)} menuLabel={`More actions for ${menu}`} onmenu={url ? point => rowMenu = { title: menu, url, point } : undefined} />
    {/each}
  </ul>
{/snippet}

{#snippet phoneField()}
  {#if page.kind === "artists" || page.kind === "venues" || page.kind === "songs"}
    {@const current = page}
    {@const name = current.kind === "artists" ? "Artist name" : current.kind === "venues" ? "Venue or location" : "Song title"}
    <form class="phone-field" onsubmit={(event) => {
      event.preventDefault();
      if (current.kind === "artists") searchArtists(current); else if (current.kind === "venues") searchVenues(current); else searchSongs(current);
    }}>
      <input type="search" aria-label={name} placeholder={name} maxlength={MAX_LIVE_QUERY_LENGTH} value={current.query} oninput={(event) => edit({ ...current, query: event.currentTarget.value, results: null })} />
      <button type="submit" class="sr-only" disabled={current.kind !== "venues" && !current.query.trim() || !liveQueryFits(current.query) || Boolean(loading)}>{current.kind === "artists" ? "Find artists" : current.kind === "venues" ? "Find venues" : "Find live songs"}</button>
    </form>
  {:else}
    <span class="phone-title">{page.kind === "collection" ? page.collection.name : page.artist.name}</span>
  {/if}
{/snippet}

{#snippet sections(artist: LiveArtist)}
  <Tabs label="Concert discovery" value={page.kind === "show" ? "shows" : page.kind}
    items={Object.entries(pageLabels).map(([id, label]) => ({ id, label }))} onchange={id => openPage(artist, id)} />
{/snippet}

<!-- Inside an artist's page on a phone the pages are a drop-down in the filter row: a row of tabs of their own
     would be a second row under the artist's. -->
{#snippet pageButton()}
  {#if narrowEmbed && page.kind !== "show" && page.kind !== "artists" && page.kind !== "collection"}
    <button type="button" class="embedded-page" aria-haspopup="dialog" aria-expanded={pagesOpen} aria-label={`Concert pages: ${pageLabels[page.kind]}`}
      onclick={() => pagesOpen = true}><span>{pageLabels[page.kind]}</span><span aria-hidden="true">▾</span></button>
  {/if}
{/snippet}

{#snippet narrowLoaded()}
  {#if loaded.total}
    <ListHeader bind:value={loadedFilter} ariaLabel={`Filter loaded ${loaded.noun}s`} listName={`loaded ${loaded.noun}s`} resultCount={loaded.shown} totalCount={loaded.total} noun={loaded.noun} />
    {#if loaded.more}<p class="loaded-only">Covers only the {loaded.total} loaded; more exist.</p>{/if}
  {/if}
{/snippet}

<!-- Directly above the rows it narrows; the fields are in the filter window. No row while nothing is filtered. -->
{#snippet aboveRows()}
  {#if loaded.total}<ListStatusLine active={activeFilters} shown={loaded.shown} total={loaded.total} noun={loaded.noun} onClear={resetFilters} />{/if}
  {#if loaded.total && !loaded.shown}<p class="hint" role="status">No loaded {loaded.noun}s match.</p>{/if}
{/snippet}

{#snippet rowMore(title: string, url: string)}
  <button type="button" class="row-more" aria-label={`More actions for ${title}`} aria-haspopup="dialog" onclick={event => { const rect = event.currentTarget.getBoundingClientRect(); rowMenu = { title, url, point: { x: rect.right, y: rect.bottom, rect } }; }}>⋯</button>
{/snippet}

{#snippet collectionWindow()}
  {#if page.kind === "collection"}
    {@const spec = collectionSpec(page)}
    <FilterPanel noDefaults {spec} bind:filter={() => collectionFilter(page as CollectionView, spec), changeCollection} externalActive={resettable} onExternalReset={resetFilters} />
  {/if}
{/snippet}

{#snippet showsWindow()}
  {#if page.kind === "shows"}
    {@const spec = showsSpec(page)}
    <ListHeader bind:value={() => (page as ShowsPage).find, find => updatePage({ ...(page as ShowsPage), find })}
      ariaLabel="Filter concerts" listName="concerts" noun="concert" resultCount={listed(page).length} totalCount={page.results?.shows.length} />
    <FilterPanel noDefaults {spec} bind:filter={() => showsFilter(page as ShowsPage, spec), changeShows} count={page.results ? listed(page).length : undefined} noun="concert" externalActive={resettable} onExternalReset={resetFilters} />
  {/if}
{/snippet}

<!-- Wide layouts: the same filter window, behind one button beside the field or the section choice. -->
{#snippet filterButton()}
  {#if !phoneNav && filterable}
    {#if page.kind === "collection"}
      {@const spec = collectionSpec(page)}
      <ListHeader compact {spec} ariaLabel="Filters" listName="concerts" onOptionsOpen={() => void loadCollections()} bind:filter={() => collectionFilter(page as CollectionView, spec), changeCollection} />
    {:else}
      <ListHeader compact ariaLabel="Filters" listName="concerts" options={choices} activeCount={activeFilters} onOptionsOpen={() => void loadCollections()} onClear={resettable ? resetFilters : undefined} />
    {/if}
  {/if}
{/snippet}

{#snippet sourceInfo()}
  {#if !phoneNav}<InfoPopover label="About concert listings"><p>Concert listings from Relisten.</p></InfoPopover>{/if}
{/snippet}

<!-- The window's order: text filter, then filters. -->
{#snippet choices()}
  {@render narrowLoaded()}
  {#if page.kind === "artists"}
    <label class="collection-choice">Collection
      <select aria-label="Collection" value="" onchange={(event) => chooseCollection(event.currentTarget.value)}>
        <option value="">All</option>
        {#each collections ?? [] as collection (collection.id)}<option value={collection.id}>{collection.name}</option>{/each}
      </select>
    </label>
  {/if}
{/snippet}

<section class="concert-view" class:wide={navigation.current.page.kind !== "show"} class:embedded={Boolean(embedded)} bind:this={element} aria-labelledby={embedded ? undefined : "live-concerts-heading"} aria-label={embedded ? "Concerts" : undefined}>
  {#if allowed}
    {#if page.kind !== "show" && !embedded}
    {#if phoneNav}
      <PhoneSearchHeader {...phoneNav} field={phoneField} pages={concertPages} bind:filtersOpen onReset={resettable ? resetFilters : undefined}
        filterPanel={page.kind === "shows" || page.kind === "collection"}
        filters={filterable ? (page.kind === "shows" ? showsWindow : page.kind === "collection" ? collectionWindow : choices) : undefined} badge={activeFilters} />
    {/if}
    <header class="page-heading" class:repeats-title={page.kind === "artists" || Boolean(phoneNav)} class:empty={page.kind === "artists" && !navigation.history.length && !navigation.future.length}>
      <div class="heading-text">
        <h1 id="live-concerts-heading" tabindex="-1" bind:this={heading}>
          {page.kind === "artists" ? "Concerts" : page.kind === "collection" ? page.collection.name : page.artist.name}
        </h1>
      </div>
      {#if page.kind !== "artists"}{@render sourceInfo()}{/if}
      {#if navigation.history.length || navigation.future.length}
        <div class="actions">
          {#if navigation.history.length}<button type="button" onclick={() => back()}>Back</button>{/if}
          {#if navigation.future.length}<button type="button" onclick={() => forward()}>Forward</button>{/if}
        </div>
      {/if}
    </header>
    {/if}

    {#if page.kind === "collection" && !phoneNav}
      <div class="choice-row end">{@render filterButton()}</div>
    {:else if page.kind !== "artists" && page.kind !== "show" && page.kind !== "collection" && !phoneNav && !narrowEmbed}
      <div class="choice-row">{@render sections(page.artist)}</div>
    {/if}

    {#if page.kind === "shows" && !phoneNav}
      {@const spec = showsSpec(page)}
      <div class="list-row-bar">
        <ListHeader {spec} ariaLabel="Filter concerts" listName="concerts" noun="concert" resultCount={listed(page).length} totalCount={page.results?.shows.length}
          bind:value={() => (page as ShowsPage).find, find => updatePage({ ...(page as ShowsPage), find })}
          bind:filter={() => showsFilter(page as ShowsPage, spec), changeShows} onOptionsOpen={() => void loadVenues()} trailing={pageButton} />
      </div>
    {/if}

    {#if loading}<div class="feedback"><p role="status">Loading {loading.toLowerCase()}…</p><button type="button" onclick={stop}>Cancel</button></div>{/if}
    {#if error}<div class="feedback"><p role="alert">{error}</p>{#if retry}<button type="button" onclick={() => retry?.()}>Retry</button>{/if}</div>{/if}

    {#if page.kind === "artists"}
      {@const current = page}
      {#if !phoneNav}
      <div class="search-row">
      <form class="search-form" onsubmit={(event) => { event.preventDefault(); searchArtists(current); }}>
        <input type="search" aria-label="Artist name" placeholder="Artist name" maxlength={MAX_LIVE_QUERY_LENGTH} value={current.query} oninput={(event) => edit({ ...current, query: event.currentTarget.value, results: null })} />
        <button type="submit" class="primary" disabled={!current.query.trim() || !liveQueryFits(current.query) || Boolean(loading)}>Search</button>
      </form>
      {@render filterButton()}{@render sourceInfo()}
      </div>
      {/if}
      {#if !liveQueryFits(current.query)}<p class="hint" role="status">Enter up to {MAX_LIVE_QUERY_LENGTH} characters.</p>{/if}
      {#if current.results}
        {#if current.results.artists.length}
          {@render aboveRows()}
          {@const counted = current.results.artists.every(row => row.recordings)}
          <ul class="results rows concert-artists">
            {#each current.results.artists.filter(row => matchesListFilter(loadedFilter, row.name)) as artist (artist.id)}
              {@const url = relistenLink(artist.url, artist.slug)}
              {@const namesake = current.results.artists.some(other => other.id !== artist.id && other.name === artist.name)}
              <ArtistRow name={artist.name} facts={counted ? `${artist.recordings} ${artist.recordings === 1 ? "recording" : "recordings"}` : namesake ? `relisten.net/${artist.slug}` : ""}
                pictures={artistPictures.show} artworkLookup={artistPictures.show && artist.musicbrainzId ? linkedArtistPicture(artworkCall, { provider: "musicbrainz", id: artist.musicbrainzId }) : undefined}
                onclick={() => selectArtist(artist)} onmenu={url ? point => rowMenu = { title: artist.name, url, point: { rect: null, ...point } } : undefined} />
            {/each}
          </ul>
          {#if current.results.nextOffset != null && current.results.artists.length < maxRows}
            <button type="button" use:scrollPage={{ key: `${pagingScope}:${current.results.artists.length}`, enabled: allowed && !loading && !error, onMore: () => searchArtists(current, true) }}
              disabled={Boolean(loading)} onclick={() => searchArtists(current, true)}>Load more artists</button>
          {:else if current.results.truncated}<p class="hint" role="status">More artists may match. Enter a more specific name.</p>{/if}
        {:else}<p class="hint" role="status">Relisten has no matching artists.</p>{/if}
      {/if}
    {:else if page.kind === "collection"}
      {@const current = page}
      {#if current.results?.shows.length}
        <ListStatusLine active={activeFilters} shown={current.results.total} total={current.results.total} noun="recording" onClear={resetFilters} />
        <ul class="results rows">
          {#each current.results.shows as show (`${show.id}:${show.date}`)}
            {@const url = relistenLink(show.url, show.artist.slug, show.date)}
            {@const title = `${show.artist.name} · ${concertDate(show.date)}`}
            <ListRow as="li" class="concert-row" title={show.artist.name}
              subtitle={[shortConcertDate(show.date), show.venue?.name, show.venue?.location].filter(Boolean).join(" · ")}
              onclick={() => openShow(show.artist, show as LiveCollectionShow)} menuLabel={`More actions for ${title}`} onmenu={url ? point => rowMenu = { title, url, point } : undefined} />
          {/each}
        </ul>
        {#if current.results.nextOffset !== null}
          {#if current.results.shows.length < maxRows}<button type="button" use:scrollPage={{ key: `${pagingScope}:${current.results.shows.length}`, enabled: allowed && !loading && !error, onMore: () => searchCollection(current, true) }}
              disabled={Boolean(loading)} onclick={() => searchCollection(current, true)}>Load more recordings</button>
          {:else}<p class="hint" role="status">Showing the first {maxRows} recordings. Choose an artist, venue or year to narrow the list.</p>{/if}
        {/if}
      {:else if !loading && !error}
        {#if current.results}
          <p class="hint" role="status">No recordings match these filters.</p>
          {#if collectionFilters(current)}<button type="button" onclick={resetFilters}>Reset filters</button>{/if}
        {:else}<button type="button" class="primary" onclick={() => searchCollection(current)}>Load recordings</button>{/if}
      {/if}
    {:else if page.kind === "shows"}
      {@const current = page}
      {#if current.results?.shows.length}
        {@render aboveRows()}
        {@render showRows(current.artist, listed(current), current.song.trim() || undefined)}
        {#if current.results.next.length}
          {#if current.results.shows.length < maxRows}<button type="button" use:scrollPage={{ key: `${pagingScope}:${current.results.shows.length}`, enabled: allowed && !loading && !error && !loadedFilter.trim(), onMore: () => searchShows(current, true) }}
              disabled={Boolean(loading)} onclick={() => searchShows(current, true)}>Load more shows</button>
          {:else}<p class="hint" role="status">Showing the first {maxRows} concerts. Use a year or venue to narrow the list.</p>{/if}
        {:else if current.results.truncated}<p class="hint" role="status">Some shows may be missing from this list.</p>{/if}
      {:else if !loading && !error}
        {#if current.results}
          <p class="hint" role="status">{serverFilters(current) ? "No concerts match these filters." : "Relisten has no shows for this selection."}</p>
          {#if serverFilters(current)}<button type="button" onclick={resetFilters}>Reset filters</button>{/if}
          {#if current.results.next.length}<button type="button" onclick={() => searchShows(current, true)}>Look further</button>{/if}
        {:else if !current.song.trim()}<button type="button" class="primary" onclick={() => searchShows(current)}>Load shows</button>{/if}
      {/if}
    {:else if page.kind === "venues"}
      {@const current = page}
      {#if !phoneNav}
      <div class="search-row">
      <form class="search-form" onsubmit={(event) => { event.preventDefault(); searchVenues(current); }}>
        <input type="search" aria-label="Venue or location" placeholder="Venue or location" maxlength={MAX_LIVE_QUERY_LENGTH} value={current.query} oninput={(event) => edit({ ...current, query: event.currentTarget.value, results: null })} />
        <button type="submit" class="primary" disabled={!liveQueryFits(current.query) || Boolean(loading)}>Search</button>
      </form>
      {@render filterButton()}{@render pageButton()}
      </div>
      {/if}
      {#if !liveQueryFits(current.query)}<p class="hint" role="status">Enter up to {MAX_LIVE_QUERY_LENGTH} characters.</p>{/if}
      {#if current.results}
        {#if current.results.venues.length}
          {@render aboveRows()}
          <ul class="results">
            {#each current.results.venues.filter(row => matchesListFilter(loadedFilter, row.name, row.location)) as venue}
              <li>
                {#snippet venueLabel()}
                  <strong>{venue.name}</strong>
                  {#if venue.location}<span class="detail">{venue.location}</span>{/if}
                  {#if venue.showCount !== null}<span class="detail">{venue.showCount} {venue.showCount === 1 ? "show" : "shows"}</span>{/if}
                {/snippet}
                {#if venue.id}<button class="result" type="button" onclick={() => openShows(current.artist, venue)}>{@render venueLabel()}</button>
                {:else}<div class="result">{@render venueLabel()}<span class="detail">Show list unavailable</span></div>{/if}
              </li>
            {/each}
          </ul>
          {#if current.results.nextOffset !== null}
            {#if current.results.venues.length < maxRows}<button type="button" use:scrollPage={{ key: `${pagingScope}:${current.results.venues.length}`, enabled: allowed && !loading && !error && !loadedFilter.trim(), onMore: () => searchVenues(current, true) }}
              disabled={Boolean(loading)} onclick={() => searchVenues(current, true)}>Load more venues</button>
            {:else}<p class="hint" role="status">Showing the first {maxRows} venues. Enter a more specific venue or location.</p>{/if}
          {:else if current.results.truncated}<p class="hint" role="status">Some venues may be missing from this list.</p>{/if}
        {:else}<p class="hint" role="status">Relisten has no venues for this selection.</p>{/if}
      {/if}
    {:else if page.kind === "songs"}
      {@const current = page}
      {#if !phoneNav}
      <div class="search-row">
      <form class="search-form" onsubmit={(event) => { event.preventDefault(); searchSongs(current); }}>
        <input type="search" aria-label="Song title" placeholder="Song title" maxlength={MAX_LIVE_QUERY_LENGTH} value={current.query} oninput={(event) => edit({ ...current, query: event.currentTarget.value, results: null })} />
        <button type="submit" class="primary" disabled={!current.query.trim() || !liveQueryFits(current.query) || Boolean(loading)}>Search</button>
      </form>
      {@render filterButton()}{@render pageButton()}
      </div>
      {/if}
      {#if !liveQueryFits(current.query)}<p class="hint" role="status">Enter up to {MAX_LIVE_QUERY_LENGTH} characters.</p>{/if}
      {#if current.results}
        {#if current.results.coverage === "viewedShows"}<p class="hint" role="status">Partial results from the shows you’ve viewed here.</p>
        {:else if current.results.coverage === "unavailable"}<p class="hint" role="status">Relisten can’t search this artist’s songs. Open shows to search their tracklists here.</p>{/if}
        {#if current.results.songs.length}
          {@render aboveRows()}
          {#each current.results.songs.filter(row => matchesListFilter(loadedFilter, row.title)) as song (song.id)}
            <section class="song">
              <h2>{song.title}</h2>
              {#if song.performanceCount !== null}<p class="detail">{song.performanceCount} {song.performanceCount === 1 ? "performance" : "performances"}</p>{/if}
              {#if song.shows.length}{@render showRows(current.artist, song.shows, song.title)}
              {:else}<p class="hint">Performance details are unavailable.</p>{/if}
            </section>
          {/each}
          {#if current.results.nextOffset != null && current.results.songs.length < maxRows}
            <button type="button" use:scrollPage={{ key: `${pagingScope}:${current.results.songs.length}`, enabled: allowed && !loading && !error, onMore: () => searchSongs(current, true) }}
              disabled={Boolean(loading)} onclick={() => searchSongs(current, true)}>Load more songs</button>
          {:else if current.results.truncated}<p class="hint" role="status">Some song or performance matches may be missing.</p>{/if}
        {:else if current.results.coverage !== "unavailable"}<p class="hint" role="status">No matching songs in the available tracklists.</p>{/if}
      {/if}
    {:else}
      {@const current = page}
      {@const link = relistenLink(tape?.url ?? "", current.artist.slug, current.show.date, tape?.id) ?? relistenLink(current.show.url, current.artist.slug, current.show.date)}
      {@const tapeName = tape && tape.name !== "Recording" ? tape.name : ""}
      <h1 id="live-concerts-heading" class="sr-only" tabindex="-1" bind:this={heading}>{current.artist.name} · {concertDate(current.show.date)}</h1>
      <section class="album-detail concert-detail" aria-label={`${current.show.venue?.name ?? "Concert"} concert`}>
        <AlbumHeader {compact} back={mobileBack} class={songs[0]?.artworkUrl ? "" : "no-cover"} title={current.show.venue?.name ?? "Concert"} artists={[current.artist.name]}
          onArtist={tracks.onArtist && songs[0] ? () => void tracks.onArtist!(songs[0]!) : undefined}
          meta={mobileBack ? [shortConcertDate(current.show.date), current.show.venue?.location] : [concertDate(current.show.date), current.show.venue?.location, sources.length < 2 && tapeName]}
          artworkUrl={songs[0]?.artworkUrl} ariaLabel="Concert overview" disabled={!songs.length} onPlay={() => play(songs)} onShuffle={shuffle}
          onSave={saveConcert} moreLabel="More concert actions" moreExpanded={menuOpen} onMore={openMenu}>
          {#if !mobileBack && sources.length > 1}
            <select class="tape-choice" aria-label="Recording" value={current.sourceId ?? ""} onchange={event => chooseTape(event.currentTarget.value)}>
              {#each sources as source (source.id)}<option value={source.id}>{source.name}</option>{/each}
            </select>
          {/if}
          {#if status}<p class="album-action-status" role="status">{status}</p>{/if}
        </AlbumHeader>
        {#if menuOpen}
          <ActionSheet class="album-menu" label="Concert actions" title={current.show.venue?.name ?? "Concert"} subtitle={[current.artist.name, mobileBack && sources.length < 2 && tapeName].filter(Boolean).join(" · ")} closeLabel="Close concert actions"
            anchorRect={menuAnchor} groups={menuGroups(link)} onClose={() => menuOpen = false}>
            {#snippet extra()}
              {#if mobileBack && sources.length > 1}
                <div role="group" aria-label="Recording">
                  <span class="sheet-heading" aria-hidden="true">Recording</span>
                  {#each sources as source (source.id)}
                    <button type="button" class="sheet-row" aria-pressed={source.id === current.sourceId} onclick={() => { menuOpen = false; chooseTape(source.id); }}><MenuIcon name={source.id === current.sourceId ? "check" : "album"} /><span>{source.name}</span></button>
                  {/each}
                </div>
              {/if}
            {/snippet}
          </ActionSheet>
        {/if}
        {#if tape?.tracks.length}
          <TrackList tracks={songs} orderedRows={songRows} presentation="playlist" listLabel="Concert songs" {selectRequest} hideSelectStart={Boolean(mobileBack)}
            position={song => songNumbers.get(song.id)} playingTrack={tracks.playingTrack} bufferingTrack={tracks.bufferingTrack} paused={tracks.paused}
            onPlay={tracks.onPlay} onNext={tracks.onQueueTracks ? song => tracks.onQueueTracks!([song], "next") : undefined}
            onQueue={tracks.onQueueTracks ? song => tracks.onQueueTracks!([song], "append") : undefined} onQueueSelected={tracks.onQueueTracks ? list => tracks.onQueueTracks!(list, "append") : undefined}
            onDownload={tracks.onDownload} onFavorite={tracks.onFavorite} onPlaylist={tracks.onPlaylist} onAddSelectedToPlaylist={tracks.onAddSelectedToPlaylist}
            onArtist={tracks.onArtist} onInfo={tracks.onInfo} onContext={tracks.onContext} />
          {#if fromSetlist}<p class="detail">Song names from <a href={fromSetlist} target="_blank" rel="noopener noreferrer">setlist.fm ↗</a></p>
          {:else if current.details?.setlist?.error && !guest}<p class="detail">{current.details.setlist.error}</p>{/if}
          {#if current.details?.truncated}<p class="hint" role="status">Some recording or track details are unavailable.</p>{/if}
        {:else if tape}<p class="hint" role="status">This recording has no published tracklist.</p>
        {:else if !loading && !error}
          {#if current.details}<p class="hint" role="status">This concert has no published recordings.</p>
          {:else}<button type="button" class="primary" onclick={() => loadShow(current)}>Load recordings</button>{/if}
        {/if}
      </section>
      {#if youtubeAllowed}
        {#key `${current.artist.id}:${current.show.id}:${current.show.date}:${current.song ?? ""}:${current.sourceId ?? ""}`}
          <ConcertYoutubeLinks artist={current.artist.name} date={current.show.date} initialSong={current.song ?? entry.song}
            trackTitles={tape?.tracks.slice(0, 100).map(track => track.title)} request={youtubeRequest}
            venue={current.show.venue?.name} city={current.show.venue?.location ?? undefined} sameDay={current.sameDay}
            playedSwapped={() => swappedListed(current.artist.id, current.show.date)}
            initialState={current.youtube} onStateChange={(youtube) => updatePage({ ...current, youtube })} />
        {/key}
      {/if}
    {/if}
  {:else}
    <h1 id="live-concerts-heading">Concert discovery</h1>
    <p class="hint" role="status">Concert discovery is unavailable for this session.</p>
  {/if}
</section>

{#if pagesOpen && page.kind !== "show" && page.kind !== "artists" && page.kind !== "collection"}
  {@const shown = page}
  <PhoneSheet label="Concert pages" title="Concerts" closeX footer={false} onClose={() => pagesOpen = false}>
    {#each Object.entries(pageLabels) as [id, label] (id)}
      <button type="button" class="sheet-row" aria-pressed={id === shown.kind} onclick={() => { pagesOpen = false; if (id !== shown.kind) openPage(shown.artist, id); }}><span>{label}</span></button>
    {/each}
  </PhoneSheet>
{/if}
{#if rowMenu}
  <ActionSheet label="Show actions" title={rowMenu.title} closeLabel="Close show actions" anchorRect={rowMenu.point.rect} anchor={rowMenu.point.rect ? null : rowMenu.point} groups={[]} onClose={() => rowMenu = null}>
    {#snippet extra()}
      <a class="sheet-row" href={rowMenu!.url} target="_blank" rel="noopener noreferrer" onclick={() => rowMenu = null}>Show on Relisten ↗</a>
    {/snippet}
  </ActionSheet>
{/if}

<style>
  .embedded-page { display: flex; flex: none; align-items: center; gap: 4px; min-height: 44px; margin: 0; padding: 0 8px; font-weight: 600; color: var(--accent); }
  /* A phone keeps no place for a cover that is not there: the text starts beside Back. */
  :global(.app-shell.phone .artist-banner.album-hero.no-cover > .portrait) { display: none; }
  /* Only the title and artist step aside for Back; the date and buttons below it start at the edge. */
  :global(.app-shell.phone .artist-banner.album-hero.no-cover:not(.one-row):has(> .hero-back) .identity > :is(.artist-name, .artists)) { padding-inline-start: 44px; }
  :global(.app-shell.phone .artist-banner.album-hero.no-cover.one-row .identity > .artist-name) { grid-column: 2 / -1; }
  .sheet-heading { display: block; padding: 6px 12px 2px; color: var(--muted); font-size: .8rem; }
  :global(.concert-row .phone-row-art) { display: none; }
  :global(.concert-row.phone-row::after) { left: 0; }
  .loaded-only { margin: 0; color: var(--muted); font-size: 12px; }
  .phone-field { display: flex; flex: 1; min-width: 0; }
  .phone-title { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-weight: 700; }
  .sr-only { position: absolute; width: 1px; height: 1px; min-height: 0; overflow: hidden; clip-path: inset(50%); }
  .concert-view {
    display: grid;
    grid-template-columns: minmax(0, 1fr);
    /* Keep the controls at their natural height when the tracklist makes the page scroll. */
    grid-auto-rows: max-content;
    align-content: start;
    gap: 16px;
    flex: 1 1 auto;
    width: 100%;
    box-sizing: border-box;
    max-width: 72rem;
    min-width: 0;
    min-height: 0;
    margin: 0 auto;
    padding: clamp(12px, 3vw, 30px);
    overflow: auto;
    overflow-wrap: anywhere;
  }
  .page-heading, .actions, .feedback, .filter-label, .listing { display: flex; flex-wrap: wrap; align-items: center; gap: 8px 16px; }
  .page-heading { justify-content: space-between; padding: 0; }
  :global(.app-shell:not(.phone)) .page-heading { justify-content: flex-start; gap: 8px; }
  .page-heading h1, .page-heading p, h2, .hint, .detail, .feedback p, .filter-label { margin: 0; }
  .page-heading h1 { font-size: clamp(1.35rem, 4vw, 2rem); }
  /* On a phone the top bar already names the page and holds Back. */
  :global(.app-shell.phone) .page-heading.repeats-title { position: absolute; width: 1px; height: 1px; overflow: hidden; clip-path: inset(50%); }
  /* A wide page's header names it beside Back and Forward; this title stays for screen readers and focus. */
  .page-heading.repeats-title .heading-text, .page-heading.empty { position: absolute; width: 1px; height: 1px; overflow: hidden; clip-path: inset(50%); }
  .search-row, .choice-row { display: flex; align-items: center; gap: 8px; width: min(100%, 40rem); min-width: 0; }
  .search-row .search-form { flex: 1 1 auto; flex-wrap: nowrap; }
  .search-row .search-form input { flex: 1 1 auto; }
  .search-row .search-form button { flex: none; white-space: nowrap; }
  /* Wide layouts: the list starts where Search's does and takes the same width. */
  :global(.app-shell:not(.phone)) .concert-view.wide { max-width: none; padding: .8rem .75rem 1.5rem; }
  .concert-view.embedded.wide { max-width: none; padding: 0; overflow: visible; flex: none; }
  .choice-row.end { justify-content: flex-end; width: 100%; }
  .rows :global(.concert-row) { padding-inline: 10px 0; }
  .rows :global(.concert-row::after) { display: none; }
  /* As elsewhere: Reset shows only while something is set. */
  .concert-view :global(.fp-reset:disabled), .concert-view :global(.fp-footer:not(:has(.fp-link, .fp-reset:not(:disabled)))) { display: none; }
  .row-more { flex: none; min-width: 44px; border: 0; background: transparent; box-shadow: none; color: var(--muted); }
  h2 { font-size: 1rem; }
  .page-heading p, .detail, .hint { font-size: .85rem; color: var(--muted); }
  .search-form { display: flex; flex-wrap: wrap; gap: 8px; align-items: flex-end; width: min(100%, 35rem); }
  label { display: grid; grid-template-columns: minmax(0, 1fr); gap: 6px; margin: 0; color: var(--muted); font-size: .85rem; min-width: 0; }
  input, select { width: 100%; min-width: 0; box-sizing: border-box; border: 1px solid var(--line); border-radius: var(--preset-corner, 6px); background: var(--raised); color: var(--text); padding: 7px 10px; font: inherit; font-size: var(--concert-field-size, inherit); }
  select { text-overflow: ellipsis; }
  button, input, select { min-height: var(--concert-control-height, 34px); }
  button { max-width: 100%; white-space: normal; }
  a { display: inline-flex; align-items: center; width: fit-content; max-width: 100%; min-height: var(--concert-control-height, 24px); color: var(--text); text-underline-offset: .18em; }
  .tape-choice { width: auto; max-width: 100%; align-self: center; }
  .collection-choice { width: fit-content; max-width: 100%; }
  .results { margin: 0; border-block: 1px solid var(--line); }
  .results { list-style: none; padding: 0; }
  .results > li + li { border-top: 1px solid var(--line); }
  .result { width: 100%; display: grid; gap: 2px; text-align: left; padding: 8px 10px; color: var(--text); }
  button.result { border: 1px solid transparent; background: transparent; }
  button.result:hover, button.result:focus-visible { background: var(--raised); border-color: var(--line); }
  .listing { padding-inline-end: 10px; }
  .listing .result { flex: 1 1 10rem; min-width: 0; }
  .concert-detail, .song { display: grid; grid-template-columns: minmax(0, 1fr); gap: 8px; }
  .feedback { border-inline-start: 2px solid var(--line); padding-inline-start: 10px; }
  .feedback [role="alert"] { color: var(--danger); }
  :global(.app-shell.phone) .concert-view {
    --concert-control-height: 44px;
    --concert-field-size: 1rem;
  }
</style>
