<script module lang="ts">
  import musicBrainzCountries from "../crates/burrata-providers/src/artists/musicbrainz-countries.json";
  import type { ArtistArea } from "./lib/artist-places";

  function countryLookupKey(value: string): string {
    return value.normalize("NFD").replace(/\p{M}/gu, "").trim().replace(/\s+/g, " ").toLowerCase();
  }

  const countriesByName = [...musicBrainzCountries].sort((a, b) => a.name.localeCompare(b.name));
  const countryByNameOrCode = new Map<string, ArtistArea>();
  for (const area of musicBrainzCountries) {
    countryByNameOrCode.set(countryLookupKey(area.name), area);
    countryByNameOrCode.set(countryLookupKey(area.countryCode), area);
  }
</script>

<script lang="ts">
  import { onDestroy, onMount, tick, untrack } from "svelte";
  import PageError from "./PageError.svelte";
  import ListStatusLine from "./ListStatusLine.svelte";
  import ArtistRow from "./ArtistRow.svelte";
  import ActionMenu from "./ActionMenu.svelte";
  import MenuIcon from "./MenuIcon.svelte";
  import { artistPictures, linkedArtistPicture } from "./lib/artist-pictures.svelte";
  import ListHeader from "./ListHeader.svelte";
  import FilterPanel from "./FilterPanel.svelte";
  import { matchesListFilter } from "./lib/list-filter";
  import { defaultState, type ListFilterSpec, type ListFilterState } from "./lib/list-filters";
  import Tabs from "./Tabs.svelte";
  import RegionalSongChart from "./RegionalSongChart.svelte";
  import ChartInfo from "./ChartInfo.svelte";
  import { territoryLabel } from "./lib/territory-label";
  import { applyChartFilter, chartFilterSpec, chartFilterState, regionalChartCountries } from "./lib/regional-song-chart";
  import PopularAlbums, { type AlbumRows } from "./PopularAlbums.svelte";
  import InfoPopover from "./InfoPopover.svelte";
  import { defaultPopularFilters, periodId, periodLabel, periodYears, popularKey, FIRST_YEAR, thisYear, POPULAR_DECADES, POPULAR_TYPES, type PopularFilters, type PopularState, type PopularType } from "./lib/popular-albums";
  import SortMenu from "./SortMenu.svelte";
  import { roundRobinPages, scrollPage } from "./lib/auto-page";
  import PhoneSearchHeader, { type PhoneSearchNav } from "./PhoneSearchHeader.svelte";
  import { initialRegionalChart } from "./lib/regional-song-chart-types";
  import { getScrollTop, setScrollTop } from "./lib/page-scroll";
  import {
    areaQualifier, artistPlaceRows, confirmsArtistPlace, emptyPlaceBrowse, emptyPlacePage,
    initialArtistPlaces, isCountry, loadedArtistPlaceRows, placePage,
    MAX_COUNTRIES, PLACE_GENRE_LIMIT, PLACE_PAGE, PLACE_QUERY_LIMIT, PLACE_ROWS,
    type ArtistPlace, type ArtistPlacesEntry, type ArtistPlacesState,
    type CatalogArtistPlacePage, type LibraryArtistPlacePage, type LoadedPlaces, type PlaceBrowse, type PlacePage,
    type PlacePopularity, type PlaceRelationship, type PlaceSource, type PlaceSort,
    isBusyError, MUSICBRAINZ_BUSY, savedAgo,
  } from "./lib/artist-places";

  let { phoneNav, call, entry, initialState, allowLibrary, allowPopularity, allowChart = false, albumRows, onModeChange, onOpenArtist }: {
    /** Phone: this page draws the one top row, with the place field in it. */
    phoneNav?: PhoneSearchNav;
    call: <T>(command: string, args: Record<string, unknown>) => Promise<T>;
    entry?: ArtistPlacesEntry;
    initialState?: ArtistPlacesState;
    allowLibrary: boolean;
    allowPopularity: boolean;
    allowChart?: boolean;
    /** Given when popular albums may be asked for. */
    albumRows?: AlbumRows;
    /** The app's title names the page: "Popular albums" has its own. */
    onModeChange?: (mode: "artists" | "charts" | "popular") => void;
    onOpenArtist: (artist: ArtistPlace) => void;
  } = $props();

  type BrowseMode = "initial" | "more" | "retry";
  type SearchProgress = { kind: "places" | "popularity" } | { kind: "artists"; areaId: string };
  let browser = $state.raw(untrack(() => {
    if (!initialState || initialState.source === "library" && !allowLibrary) return initialArtistPlaces(entry, allowLibrary);
    return allowLibrary ? initialState : { ...initialState, places: initialState.places.map(place => ({
      ...emptyPlaceBrowse(place.area), catalog: place.catalog,
    })) };
  }));
  let regionalChart = $state.raw(untrack(() => browser.chart ?? initialRegionalChart()));
  const activeMode = $derived(allowChart && browser.mode === "charts" ? "charts" : albumRows && browser.mode === "popular" ? "popular" : "artists");
  const modes = $derived([{ id: "artists", label: "Artists" }, ...(albumRows ? [{ id: "popular", label: "Popular albums" }] : []), ...(allowChart ? [{ id: "charts", label: "Top songs" }] : [])]);
  const title = $derived(activeMode === "charts" ? "Top songs by place" : activeMode === "popular" ? "Popular albums" : "Artists by place");
  $effect(() => { const mode = activeMode; untrack(() => onModeChange?.(mode)); });
  const countryCodes = $derived(browser.places.flatMap(({ area }) => isCountry(area) && area.countryCode ? [area.countryCode.toUpperCase()] : []));
  let progress = $state.raw<SearchProgress | null>(null);
  let filtersOpen = $state(false);
  let section: HTMLElement | undefined = $state();
  let heading: HTMLElement | undefined = $state();
  let selectedHeading: HTMLElement | undefined = $state();
  let placeInput: HTMLInputElement | undefined = $state();
  let sequence = 0;
  let artistPageScope = $state(0);
  const trimmed = $derived(browser.draft.trim());
  const trimmedGenre = $derived(browser.genreDraft.trim());
  const validGenre = $derived(/[\p{L}\p{N}]/u.test(trimmedGenre) && Array.from(trimmedGenre).length <= PLACE_GENRE_LIMIT);
  const rows = $derived(artistPlaceRows(browser, allowLibrary));
  // Narrows what is loaded; it never asks the catalogs again.
  let loadedFilter = $state("");
  const shownRows = $derived(rows.filter(row => matchesListFilter(loadedFilter, row.item.name, ...(row.item.genres ?? []))));
  const filterable = $derived(activeMode === "artists" && Boolean(allowLibrary || browser.places.length || browser.genre));
  const activeFilters = $derived([loadedFilter.trim(), browser.source !== "all", browser.relationship !== "any", Boolean(browser.genre), browser.sort === "popular"].filter(Boolean).length);
  const GENRES = ["Folk", "Rock", "Pop", "Jazz", "Electronic", "Hip hop", "Metal", "Classical"];
  // Popular albums: no country needed; a single country chosen for artists is carried over the first time.
  const popular: PopularState = $derived(browser.popular ?? { filters: defaultPopularFilters() });
  const popularFilters = $derived(popular.filters);
  const popularCountry = $derived(countryByNameOrCode.get(countryLookupKey(popularFilters.countryCode))?.name ?? popularFilters.countryCode);
  const popularDefault = $derived(periodId(popularFilters) === "2020");
  // One country for all three choices: the places chosen for artists, else the one chosen for albums.
  const sharedCountries = $derived(countryCodes.length ? countryCodes : popularFilters.countryCode ? [popularFilters.countryCode] : []);
  // A phone has no row for the choice: its type button reads it. Chips already say the country, except for the song chart.
  const phoneTypeLabel = $derived(activeMode === "popular" ? "Popular albums" : activeMode !== "charts" ? "Artists"
    : regionalChart.countryCode ? `${territoryLabel(regionalChart.countryCode)} · Top songs` : "Top songs");
  const popularActive = $derived([!popularDefault, popularFilters.countryCode, popularFilters.genre, popularFilters.type !== "album", popularFilters.compilations].filter(Boolean).length);
  let genreDraft = $state(""), fromDraft = $state(""), toDraft = $state("");
  $effect(() => {
    const { fromYear, toYear, genre } = popularFilters;
    untrack(() => { fromDraft = String(fromYear); toDraft = String(Math.min(toYear, thisYear())); genreDraft = genre; });
  });
  // Song chart: a phone has the country in the filter window, wide layouts in the page's row.
  const chartSpec = $derived(phoneNav ? chartFilterSpec : { ...chartFilterSpec, extras: [] });
  const chartActive = $derived(regionalChart.sort === "country" ? 0 : 1);
  function chooseChart(next: ListFilterState) {
    const updated = applyChartFilter(regionalChart, next);
    const moved = updated.countryCode !== regionalChart.countryCode;
    regionalChart = updated;
    // One country for the page's choices, unless artist places already name it.
    if (moved && !countryCodes.length) setPopular({ countryCode: updated.countryCode });
  }
  const chooseChartCountry = (country: string) => chooseChart({ ...chartFilterState(regionalChart), extras: { country } });
  function setPopular(patch: Partial<PopularFilters>) {
    const filters = { ...popularFilters, ...patch };
    if (popularKey(filters) !== popularKey(popularFilters)) browser = { ...browser, popular: { ...popular, filters } };
  }
  const validYears = $derived(/^\d{4}$/.test(fromDraft) && /^\d{4}$/.test(toDraft) && Number(fromDraft) >= FIRST_YEAR && Number(toDraft) >= Number(fromDraft) && Number(toDraft) <= thisYear());
  const popularSpec: ListFilterSpec = $derived({ id: "popular-albums", extras: [
    { id: "period", label: "Period", section: "type", none: "", chips: true, choices: [...POPULAR_DECADES.map(year => ({ id: String(year), label: `${year}s` })), { id: "earlier", label: "Earlier" }] },
    { id: "genre", label: "Genre", section: "type", none: "", chips: true, choices: [{ id: "", label: "Any" }, ...GENRES.map(name => ({ id: name.toLowerCase(), label: name })),
      ...(popularFilters.genre && !GENRES.some(name => name.toLowerCase() === popularFilters.genre) ? [{ id: popularFilters.genre, label: popularFilters.genre }] : [])] },
    { id: "type", label: "Type", section: "type", none: "album", chips: true, choices: POPULAR_TYPES },
  ] });
  const popularView: ListFilterState = $derived({ ...defaultState(popularSpec), extras: { period: periodId(popularFilters), genre: popularFilters.genre, type: popularFilters.type } });
  function choosePopular(next: ListFilterState) {
    const { period, genre = "", type = "album" } = next.extras;
    setPopular({ ...(period && period !== periodId(popularFilters) ? periodYears(period) : {}), genre, type: type as PopularType });
  }
  function resetFilters() {
    if (activeMode === "charts") { chooseChart({ ...chartFilterState(regionalChart), sort: "country" }); return; }
    if (activeMode === "popular") { setPopular(defaultPopularFilters()); return; }
    loadedFilter = "";
    browser = { ...browser, source: "all", sort: "name" };
    applyFilters({ genre: "", genreDraft: "", relationship: "any" });
  }
  const chosenGenre = $derived(GENRES.find(name => name.toLowerCase() === browser.genre.toLowerCase()) ?? browser.genre);
  const genreSpec: ListFilterSpec = $derived({ id: "artist-places", extras: [{ id: "genre", label: "Genre", section: "type", none: "", chips: true,
    choices: [{ id: "", label: "Any" }, ...GENRES.map(name => ({ id: name, label: name })), ...(chosenGenre && !GENRES.includes(chosenGenre) ? [{ id: chosenGenre, label: chosenGenre }] : [])] }] });
  const genreView: ListFilterState = $derived({ ...defaultState(genreSpec), extras: { genre: chosenGenre } });
  const morePlaces = $derived(browser.places.some(place => Boolean(place.catalog.nextOffset) || Boolean(place.library.nextOffset)));
  const hasCatalog = $derived(browser.source === "all");
  const sortAvailable = $derived((!progress || progress.kind === "popularity") && browser.places.some(place => place.catalog.items.length));
  const slots = $derived(PLACE_ROWS - loadedArtistPlaceRows(browser));
  const countries = $derived(browser.places.length > 0 && browser.places.every(place => isCountry(place.area)));
  const selectedIds = $derived(new Set(browser.places.map(place => place.area.mbid)));
  const placeChoices = $derived(browser.choices.items.filter(area => !selectedIds.has(area.mbid) && (!countries || isCountry(area))));
  const artistPages = roundRobinPages();
  const artistContinuations = $derived(browser.places.filter(place =>
    (hasCatalog && typeof place.catalog.nextOffset === "number" || allowLibrary && typeof place.library.nextOffset === "number") &&
    !(hasCatalog && place.catalog.failed || allowLibrary && (place.library.failed || place.membershipFailed))));
  const artistScrollPage = $derived(artistPages(artistPageScope, artistContinuations.map(place => ({
    id: place.area.mbid,
    progress: String(rows.filter(row => row.matches.some(match => match.area.mbid === place.area.mbid)).length),
    load: () => browseArtists([place.area.mbid], "more"),
  })), !progress && slots > 0 && rows.length > 0 && activeMode === "artists"));

  const directCountry = $derived.by(() => {
    const match = countryByNameOrCode.get(countryLookupKey(trimmed));
    if (!match || selectedIds.has(match.mbid) || placeChoices.some(area => area.mbid === match.mbid)) return;
    return match;
  });

  onMount(() => {
    if (section) setScrollTop(section, browser.scroll);
    (activeMode === "artists" && browser.places.length ? selectedHeading : heading)?.focus({ preventScroll: true });
    // Opened for a named place ("Born in", a station's place): list its artists at once. Restored pages have theirs.
    const unread = (page: LoadedPlaces<ArtistPlace>) => page.nextOffset === undefined && !page.failed;
    if (entry?.area && activeMode === "artists" && !browser.evicted && browser.places.length && browser.places.every(place => unread(place.catalog) && unread(place.library))) {
      void browseArtists(browser.places.map(place => place.area.mbid));
    }
  });
  onDestroy(() => { sequence++; });

  export function captureNavigation(): ArtistPlacesState {
    return { ...browser, chart: allowChart ? regionalChart : undefined,
      scroll: section ? getScrollTop(section) : 0 };
  }

  function chooseMode(mode: string) {
    if (mode !== "artists" && mode !== "charts" && mode !== "popular" || !modes.some(item => item.id === mode) || mode === activeMode) return;
    const area = browser.places.length === 1 && isCountry(browser.places[0]!.area) ? browser.places[0]!.area : undefined;
    const code = area?.countryCode?.toUpperCase();
    const carried = mode === "popular" && code && code !== browser.popular?.filters.countryCode;
    browser = { ...browser, mode, popular: mode === "popular" && (!browser.popular || carried)
      ? { filters: { ...(browser.popular?.filters ?? defaultPopularFilters()), countryCode: code ?? "" } } : browser.popular };
    const chosen = mode === "artists" && !browser.places.length ? countryByNameOrCode.get(countryLookupKey(popularFilters.countryCode)) : undefined;
    if (chosen) void selectArea(chosen);
  }

  function clearProgress() {
    sequence++;
    progress = null;
  }

  function editPlace(draft: string) {
    if (browser.query && draft.trim() !== browser.query) {
      if (progress?.kind === "places") clearProgress();
      browser = { ...browser, draft, query: "", choices: emptyPlacePage() };
    } else {
      browser = { ...browser, draft };
    }
  }

  async function searchPlaces(query: string, more = false) {
    if (progress || Array.from(query).length < 2 ||
        (more && (query !== browser.query || typeof browser.choices.nextOffset !== "number"))) return;
    const request = ++sequence;
    const offset = more ? browser.choices.nextOffset ?? 0 : 0;
    browser = { ...browser, query, choices: more ? browser.choices : emptyPlacePage(), evicted: false };
    progress = { kind: "places" };
    try {
      const page = await call<PlacePage<ArtistArea>>("search_artist_areas", { query, offset, limit: PLACE_PAGE });
      if (request === sequence) browser = { ...browser, choices: placePage(browser.choices, page, item => item.mbid, offset) };
    } catch (error) {
      if (request === sequence) browser = { ...browser, choices: { ...browser.choices, failed: true, busy: isBusyError(error) } };
    } finally {
      if (request === sequence) progress = null;
    }
  }

  async function selectArea(area: ArtistArea) {
    if (progress || !slots || selectedIds.has(area.mbid)
      || browser.places.length && (!countries || !isCountry(area) || browser.places.length >= MAX_COUNTRIES)) return;
    artistPageScope++;
    browser = { ...browser, places: [...browser.places, emptyPlaceBrowse(area)], choosing: false, evicted: false };
    void browseArtists([area.mbid]);
    await tick();
    selectedHeading?.focus();
  }

  async function addCountry() {
    if (!countries || browser.places.length >= MAX_COUNTRIES || !slots) return;
    browser = { ...browser, choosing: true, draft: "", query: "", choices: emptyPlacePage() };
    await tick();
    placeInput?.focus({ preventScroll: true });
  }

  function closeCountrySearch() {
    if (progress?.kind === "places") clearProgress();
    browser = { ...browser, choosing: false };
    selectedHeading?.focus({ preventScroll: true });
  }

  async function removePlace(area: ArtistArea) {
    artistPageScope++;
    const places = browser.places.filter(place => place.area.mbid !== area.mbid);
    if (!places.length) clearProgress();
    browser = { ...browser, places, choosing: places.length > 0 && browser.choosing };
    await tick();
    if (places.length) selectedHeading?.focus({ preventScroll: true });
    else placeInput?.focus({ preventScroll: true });
  }

  function updatePlace(areaId: string, patch: Partial<PlaceBrowse>) {
    browser = { ...browser, places: browser.places.map(place => place.area.mbid === areaId ? { ...place, ...patch } : place) };
  }

  function nextPage(page: LoadedPlaces<ArtistPlace>, mode: BrowseMode): boolean {
    if (mode === "retry") return Boolean(page.failed);
    return page.nextOffset === undefined || (mode === "more" && page.nextOffset !== null);
  }

  async function loadArtistPage(areaId: string, request: number, mode: BrowseMode) {
    const place = browser.places.find(place => place.area.mbid === areaId);
    if (!place) return;
    const { relationship, genre } = browser;
    const { area } = place;
    const filters = { areaMbid: areaId, relationship, ...(genre ? { genre } : {}) };
    const current = () => request === sequence && browser.places.some(item => item.area.mbid === areaId);
    const matches = (item: ArtistPlace) => confirmsArtistPlace(item, area, relationship);
    let pendingMembership = place.pendingMembership;
    let limit = Math.min(PLACE_PAGE, slots);
    if (limit && hasCatalog && nextPage(place.catalog, mode)) {
      const offset = place.catalog.nextOffset ?? 0;
      try {
        const result = await call<CatalogArtistPlacePage>("list_artists_by_area", { ...filters, offset, limit });
        if (!current()) return;
        if (result.area.mbid !== areaId) throw new Error("Unexpected artist area");
        const page = { ...result, items: result.items.filter(matches) };
        const catalog = placePage(place.catalog, page, item => item.artist.id, offset);
        if (allowLibrary) pendingMembership = [...pendingMembership, ...catalog.items.slice(place.catalog.items.length).map(item => item.artist.id)];
        updatePlace(areaId, { catalog, pendingMembership });
      } catch (error) {
        if (current()) updatePlace(areaId, { catalog: { ...place.catalog, failed: true, busy: isBusyError(error) } });
      }
    }

    if (!current() || !allowLibrary) return;
    limit = Math.min(PLACE_PAGE, slots);
    const libraryDue = limit > 0 && nextPage(place.library, mode);
    if (!libraryDue && !pendingMembership.length) return;
    const ids = pendingMembership.slice(0, 50);
    const offset = libraryDue ? place.library.nextOffset ?? 0 : 0;
    try {
      const result = await call<LibraryArtistPlacePage>("library_artists_by_area", {
        ...filters,
        ...(area.countryCode && isCountry(area) ? { countryCode: area.countryCode } : {}),
        offset, limit: libraryDue ? limit : 1, ...(ids.length ? { artistMbids: ids } : {}),
      });
      if (!current() || !allowLibrary) return;
      const page = { ...result, items: result.items.filter(matches) };
      const library = libraryDue ? placePage(place.library, page, item => item.artist.id, offset) : place.library;
      const members = { ...place.members };
      const requested = new Set([...ids, ...page.items.map(item => item.artist.id)]);
      for (const member of result.members) {
        if (requested.has(member.mbid)) members[member.mbid] = member.plays ?? null;
      }
      pendingMembership = pendingMembership.slice(ids.length);
      updatePlace(areaId, { library, members, pendingMembership, membershipFailed: pendingMembership.length > 0 });
    } catch {
      if (current()) updatePlace(areaId, {
        library: libraryDue ? { ...place.library, failed: true } : place.library,
        membershipFailed: ids.length > 0,
      });
    }
  }

  async function browseArtists(areaIds: readonly string[], mode: BrowseMode = "initial") {
    if (progress || !areaIds.length || (mode === "more" && (!slots || activeMode !== "artists" ||
        !areaIds.some(areaId => artistContinuations.some(place => place.area.mbid === areaId))))) return;
    const request = ++sequence;
    browser = { ...browser, evicted: false };
    try {
      for (const areaId of areaIds) {
        if (request !== sequence) return;
        progress = { kind: "artists", areaId };
        await loadArtistPage(areaId, request, mode);
      }
    } finally {
      if (request === sequence) progress = null;
    }
    if (request === sequence && browser.sort === "popular") void loadPopularity();
  }

  function applyFilters(filters: Partial<Pick<ArtistPlacesState, "genre" | "genreDraft" | "relationship">>) {
    clearProgress();
    artistPageScope++;
    browser = { ...browser, ...filters, places: browser.places.map(place => emptyPlaceBrowse(place.area)) };
    void browseArtists(browser.places.map(place => place.area.mbid));
  }

  function chooseGenre(genre: string) {
    if (genre.toLowerCase() === browser.genre.toLowerCase()) return;
    applyFilters({ genre, genreDraft: genre });
  }

  function chooseSource(source: PlaceSource) {
    if (!allowLibrary || source === browser.source) return;
    clearProgress();
    artistPageScope++;
    browser = { ...browser, source, sort: source === "library" ? "name" : browser.sort };
    void browseArtists(browser.places.map(place => place.area.mbid));
  }

  function chooseSort(sort: PlaceSort) {
    if (!sortAvailable || sort === browser.sort) return;
    if (progress?.kind === "popularity") clearProgress();
    browser = { ...browser, sort };
    if (sort === "popular") void loadPopularity();
  }

  async function loadPopularity() {
    if (!allowPopularity || progress || !hasCatalog) return;
    const publicIds = () => new Set(browser.places.flatMap(place => place.catalog.items.map(item => item.artist.id)));
    const ids = [...publicIds()].filter(id => !Object.prototype.hasOwnProperty.call(browser.popularity, id));
    if (!ids.length) return;
    const request = ++sequence;
    progress = { kind: "popularity" };
    browser = { ...browser, popularityFailed: false };
    try {
      for (let i = 0; i < ids.length; i += 50) {
        const loaded = publicIds();
        const batch = ids.slice(i, i + 50).filter(id => loaded.has(id));
        if (!batch.length) continue;
        const page = await call<{ items: PlacePopularity[] }>("get_artist_popularity", { artistMbids: batch });
        if (request !== sequence) return;
        const popularity = { ...browser.popularity };
        for (const id of batch) popularity[id] = null;
        for (const item of page.items) if (batch.includes(item.mbid)) popularity[item.mbid] = item.listeners;
        const current = Object.entries(popularity).filter(([id]) => loaded.has(id));
        const previous = Object.entries(popularity).filter(([id]) => !loaded.has(id));
        const spare = PLACE_ROWS - current.length;
        browser = { ...browser, popularity: Object.fromEntries([...previous.slice(Math.max(0, previous.length - spare)), ...current]) };
      }
    } catch {
      if (request === sequence) browser = { ...browser, popularityFailed: true };
    } finally {
      if (request === sequence) progress = null;
    }
  }

  let artistMenu = $state.raw<{ item: ArtistPlace; anchor: { x: number; y: number } }>();
  const regionNames = new Intl.DisplayNames(["en"], { type: "region" });
  /** "Group · Santiago · 1998–2015 · folk, cueca"; a namesake's note comes first. */
  function artistFacts(item: ArtistPlace, genres: readonly string[], namesake: boolean): string {
    const begin = item.beginDate?.slice(0, 4), end = item.endDate?.slice(0, 4);
    const place = item.beginArea?.name ?? item.associatedArea?.name
      ?? (item.associatedCountryCode ? regionNames.of(item.associatedCountryCode) : "");
    return [namesake ? item.disambiguation : "", item.artistType, place, begin ? `${begin}–${end ?? ""}` : "", genres.slice(0, 2).join(", ")]
      .filter(Boolean).join(" · ");
  }
</script>


{#snippet artistSource()}
  {#if allowLibrary}
    <label>Artist source
      <select value={browser.source} onchange={event => chooseSource(event.currentTarget.value as PlaceSource)}>
        <option value="all">All matches</option><option value="library">In my library</option>
      </select>
    </label>
  {/if}
{/snippet}

{#snippet modeTabs()}
  <Tabs label="By place mode" value={activeMode} onchange={chooseMode} items={modes} />
{/snippet}

{#snippet draftControls()}
  <div class="controls">
    {@render artistSource()}
    {#if browser.genre}
      <button type="button" class="draft-genre" aria-label={`Remove genre ${browser.genre}`}
        onclick={() => browser = { ...browser, genre: "", genreDraft: "" }}>
        Genre · {browser.genre} <span aria-hidden="true">×</span>
      </button>
    {/if}
  </div>
{/snippet}

{#snippet countryButtons()}
  <ul class="country-chips" aria-label="Selected countries">
    {#each browser.places as place (place.area.mbid)}
      <li><button type="button" aria-label={`Remove ${place.area.name}`} onclick={() => void removePlace(place.area)}>{place.area.name}<span aria-hidden="true">×</span></button></li>
    {/each}
  </ul>
  {#if !browser.choosing && browser.places.length < MAX_COUNTRIES}
    <button type="button" aria-label="Add country" onclick={() => void addCountry()} disabled={!slots}>{phoneNav ? "+" : "Add country"}</button>
  {:else if browser.choosing}
    <button type="button" aria-label="Close country search" onclick={closeCountrySearch}>{phoneNav ? "Done" : "Close country search"}</button>
  {/if}
{/snippet}

{#snippet placeForm()}
  <form class:phone-field={Boolean(phoneNav)} onsubmit={event => { event.preventDefault(); void searchPlaces(trimmed); }}>
    <label class="place-query"><span class="field-label" class:sr-only={Boolean(phoneNav)}>{countries ? "Country name or code" : "Place name or country code"}</span>
      <input type="search" maxlength={PLACE_QUERY_LIMIT} placeholder={countries ? "Country" : "City, region, or country"} bind:this={placeInput}
        value={browser.draft} oninput={event => editPlace(event.currentTarget.value)} />
    </label>
    <button type="submit" class="primary" class:sr-only={Boolean(phoneNav)} disabled={Boolean(progress) || Array.from(trimmed).length < 2}>Find places</button>
  </form>
{/snippet}

<!-- The chosen period (and country) in the page's one row; x goes back to the usual choice. -->
{#snippet popularChips()}
  <div class="popular-chips" role="group" aria-label="Chosen period and country">
    {#if !popularDefault}<button type="button" class="popular-chip" aria-label={`Remove ${periodLabel(popularFilters)}`} onclick={() => setPopular(periodYears("2020"))}>{periodLabel(popularFilters)} <span aria-hidden="true">×</span></button>
    {:else if phoneNav}<button type="button" class="popular-chip" aria-label={`Period ${periodLabel(popularFilters)}`} onclick={() => filtersOpen = true}>{periodLabel(popularFilters)}</button>
    {:else}<span class="popular-chip">{periodLabel(popularFilters)}</span>{/if}
    {#if phoneNav && popularFilters.countryCode}<button type="button" class="popular-chip" aria-label={`Remove ${popularCountry}`} onclick={() => setPopular({ countryCode: "" })}>{popularCountry} <span aria-hidden="true">×</span></button>{/if}
  </div>
{/snippet}

{#snippet popularInfo()}
  <p>Ranked by how many ListenBrainz listeners have played each album. It shows what is loved today, not what sold most then.</p>
  {#if popular.result}<p>List of {popular.result.asOf.slice(0, 10)}. {popular.result.leftOut} {popular.result.leftOut === 1 ? "compilation or live album" : "compilations and live albums"} left out.</p>{/if}
{/snippet}

{#snippet popularCountrySelect()}
  <select aria-label="Country" value={popularFilters.countryCode} onchange={event => setPopular({ countryCode: event.currentTarget.value })}>
    <option value="">Worldwide</option>
    {#each countriesByName as area (area.mbid)}<option value={area.countryCode}>{area.name}</option>{/each}
  </select>
{/snippet}

<!-- Phone: the three choices head the filter window, so they cost the page no row. -->
{#snippet modeChoice()}
  {#if modes.length > 1}
    <div class="mode-choice" role="group" aria-label="By place">
      {#each modes as item (item.id)}<button type="button" class="fp-chip" aria-pressed={item.id === activeMode} onclick={() => chooseMode(item.id)}>{item.label}</button>{/each}
    </div>
  {/if}
{/snippet}

{#snippet popularChoices()}
  <div class="controls popular-window">
    <div class="popular-panel"><FilterPanel spec={popularSpec} noDefaults bind:filter={() => popularView, choosePopular} /></div>
    <form class="years" aria-label="Own years" onsubmit={event => { event.preventDefault(); if (validYears) setPopular({ fromYear: Number(fromDraft), toYear: Number(toDraft) }); }}>
      <label>From<input inputmode="numeric" maxlength="4" bind:value={fromDraft} /></label>
      <label>To<input inputmode="numeric" maxlength="4" bind:value={toDraft} /></label>
      <button type="submit" disabled={!validYears}>Apply years</button>
    </form>
    <form aria-label="Another genre" onsubmit={event => { event.preventDefault(); setPopular({ genre: genreDraft.trim().toLowerCase() }); }}>
      <input type="search" class="genre-other" maxlength="60" placeholder="Another genre" aria-label="Genre tag" enterkeyhint="search" bind:value={genreDraft} />
      <button type="submit" class="sr-only">Apply genre</button>
    </form>
    {#if phoneNav}<label>Country {@render popularCountrySelect()}</label>{/if}
    <label class="check"><input type="checkbox" checked={popularFilters.compilations} onchange={event => setPopular({ compilations: event.currentTarget.checked })} /> Include compilations and live albums</label>
    {#if phoneNav}<details><summary>About this ranking</summary>{@render popularInfo()}</details>{/if}
  </div>
{/snippet}

{#snippet chartChoices()}
  <div class="controls">
    <div class="popular-panel"><FilterPanel spec={chartSpec} noDefaults bind:filter={() => chartFilterState(regionalChart), chooseChart} /></div>
    {#if phoneNav && regionalChart.result}<details><summary>About this chart</summary><ChartInfo result={regionalChart.result} /></details>{/if}
  </div>
{/snippet}

{#snippet phoneField()}
  {#if activeMode === "popular"}
    <div class="phone-places">{@render popularChips()}</div>
  {:else if activeMode === "artists" && (!browser.places.length || browser.choosing)}
    {@render placeForm()}
    {#if browser.choosing}<button type="button" aria-label="Close country search" onclick={closeCountrySearch}>Done</button>{/if}
  {:else if activeMode === "artists" && countries}
    <div class="phone-places">{@render countryButtons()}</div>
  {:else if activeMode === "artists"}
    <button type="button" class="phone-place" aria-label="Change place" onclick={() => void removePlace(browser.places[0]!.area)}><span>{browser.places[0]!.area.name}</span><span aria-hidden="true">×</span></button>
  {/if}
{/snippet}

{#snippet placeSort()}
  {#if hasCatalog && allowPopularity}
    <SortMenu label="Sort artists" showOrder field={browser.sort} dir="asc" defaultField="name"
      options={[{ id: "name", label: "A–Z", fixed: true, group: "Order" }, { id: "popular", label: "Popular", fixed: true, group: "Order" }]}
      disabled={!sortAvailable}
      onchange={order => { if (order === "name" || order === "popular") chooseSort(order); }} />
  {/if}
{/snippet}

<!-- The genre choice of the shared filter panel: chips, with a field for any other genre. -->
{#snippet genreChoice()}
  <div class="genre">
    <FilterPanel spec={genreSpec} noDefaults bind:filter={() => genreView, next => chooseGenre(next.extras.genre ?? "")} />
    <form aria-label="Filter artists by genre" onsubmit={event => { event.preventDefault(); if (validGenre) chooseGenre(trimmedGenre); }}>
      <input type="search" class="genre-other" maxlength={PLACE_GENRE_LIMIT * 2} value={browser.genreDraft} placeholder="Another genre" aria-label="Genre tag" enterkeyhint="search"
        oninput={event => browser = { ...browser, genreDraft: Array.from(event.currentTarget.value).slice(0, PLACE_GENRE_LIMIT).join("") }} />
      <button type="submit" class="sr-only" disabled={!validGenre || trimmedGenre.toLowerCase() === browser.genre.toLowerCase()}>Apply genre</button>
    </form>
  </div>
{/snippet}

<!-- Order: sort, filters, then the source. -->
{#snippet placeFilters()}
  <div class="controls">
    {@render placeSort()}
    <label>Place relationship
      <select value={browser.relationship} onchange={event => applyFilters({ relationship: event.currentTarget.value as PlaceRelationship })}>
        <option value="any">Any relationship</option>
        <option value="begin">Birth or formation</option>
        <option value="associated">Main association</option>
      </select>
    </label>
    {@render genreChoice()}
    {@render artistSource()}
    <fieldset class="view-choice"><legend>View</legend><label class="check"><input type="checkbox" checked={artistPictures.show} onchange={event => artistPictures.show = event.currentTarget.checked} /> Show pictures</label></fieldset>
  </div>
{/snippet}

{#snippet coverage()}
  <div class="coverage">
    {#if rows.length}<strong>{rows.length} {rows.length === 1 ? "artist" : "artists"} loaded</strong>{/if}
    {#if browser.genre}<span>Genre filter · {browser.genre}</span>{/if}
    {#if browser.sort === "popular"}<span>Worldwide listeners · ListenBrainz</span>{/if}
    <details>
      <summary>About matches</summary>
      <p>Matches use exact MusicBrainz places and country associations. Birth or formation can miss artists listed under a city within the selected country.</p>
      {#if allowLibrary}<p>Your library results cover artists with known locations or exact matches among the loaded MusicBrainz artists.</p>{/if}
      {#if browser.genre}<p>Genre tags can include narrower styles. Choosing Folk also finds folk rock.</p>{/if}
      {#if browser.sort === "popular"}<p>Popular ranks the loaded catalog matches by their lifetime worldwide ListenBrainz listeners. Artists without counts appear last.</p>{/if}
    </details>
  </div>
{/snippet}

{#snippet narrowLoaded()}
  {#if rows.length}
    <ListHeader bind:value={loadedFilter} ariaLabel="Filter loaded artists" listName="loaded artists" resultCount={shownRows.length} totalCount={rows.length} noun="artist" />
    {#if morePlaces}<p class="loaded-only">Covers only the {rows.length} loaded; more exist.</p>{/if}
  {/if}
{/snippet}

{#snippet phoneFilters()}
  {@render modeChoice()}
  {#if activeMode === "popular"}{@render popularChoices()}{:else if activeMode === "charts"}{@render chartChoices()}{:else if filterable}{@render filterChoices()}{/if}
{/snippet}

{#snippet filterChoices()}
  {#if activeMode === "artists"}
    {#if browser.places.length}{@render narrowLoaded()}{@render placeFilters()}{@render coverage()}{:else}{@render draftControls()}{/if}
  {/if}
{/snippet}

<section class="places" aria-label={title} bind:this={section}>
  <div class="content">
    {#if phoneNav}
      <PhoneSearchHeader {...phoneNav} field={phoneField} bind:filtersOpen onReset={activeMode === "artists" && activeFilters || activeMode === "popular" && popularActive || activeMode === "charts" && chartActive ? resetFilters : undefined}
        typeLabel={phoneTypeLabel} typeName={`${phoneTypeLabel} by place`}
        filters={modes.length > 1 || activeMode === "popular" || filterable ? phoneFilters : undefined}
        badge={activeMode === "artists" ? activeFilters : activeMode === "popular" ? popularActive : chartActive} />
    {/if}
    <div class="heading"><h1 tabindex="-1" bind:this={heading}>{title}</h1></div>
    <!-- Wide layouts: one row with the page choice, the place and the filter window. -->
    <div class="place-row" class:phone={Boolean(phoneNav)}>
    <!-- Wide layouts: the country first, then what to list for it. -->
    {#if activeMode === "popular" && !phoneNav}{@render popularCountrySelect()}{/if}
    {#if activeMode === "charts" && !phoneNav}
      <select aria-label="Chart country" value={regionalChart.countryCode} onchange={event => chooseChartCountry(event.currentTarget.value)}>
        <option value="" disabled>Choose a country</option>
        {#each regionalChartCountries as option (option.code)}<option value={option.code}>{option.label}</option>{/each}
      </select>
    {/if}
    {#if activeMode === "artists" && !phoneNav}
      {#if browser.places.length}
        {#if countries}<span class="row-label" aria-hidden="true">Countries</span>{@render countryButtons()}
        {:else}<button type="button" onclick={() => void removePlace(browser.places[0]!.area)}>Change place</button>{/if}
      {/if}
      {#if !browser.places.length || browser.choosing}{@render placeForm()}{/if}
    {/if}
    {#if modes.length > 1 && !phoneNav}{@render modeTabs()}{/if}
    {#if activeMode === "popular" && !phoneNav}
      {@render popularChips()}
      <ListHeader compact ariaLabel="Filters" listName="popular albums" options={popularChoices} activeCount={popularActive} onClear={popularActive ? resetFilters : undefined} />
      <InfoPopover label="About this ranking">{@render popularInfo()}</InfoPopover>
    {/if}
    {#if activeMode === "charts" && !phoneNav}
      <ListHeader compact ariaLabel="Filters" listName="top songs" options={chartChoices} activeCount={chartActive} onClear={chartActive ? resetFilters : undefined} />
      {#if regionalChart.result}
        <small class="chart-date">Shazam · to <time datetime={regionalChart.result.asOf}>{regionalChart.result.asOf}</time></small>
        <InfoPopover label="About this chart"><ChartInfo result={regionalChart.result} /></InfoPopover>
      {/if}
    {/if}
    {#if activeMode === "artists" && !phoneNav}
      {#if filterable}<ListHeader compact ariaLabel="Filters" listName="artists" options={filterChoices} activeCount={activeFilters} onClear={activeFilters ? resetFilters : undefined} />{/if}
    {/if}
    </div>
    {#if activeMode === "charts"}
      <RegionalSongChart {call} selectedCountries={sharedCountries} bind:state={regionalChart} />
    {:else if activeMode === "popular" && albumRows}
      <PopularAlbums {call} state={popular} rows={albumRows} onState={next => browser = { ...browser, popular: next }} />
    {:else}

    {#if browser.places.length}
      <div class="selection sr-only">
        <h2 class:country-heading={countries} tabindex="-1" bind:this={selectedHeading}>{countries ? "Countries" : browser.places[0]!.area.name}
          {#if !countries && areaQualifier(browser.places[0]!.area)}<small>{areaQualifier(browser.places[0]!.area)}</small>{/if}
        </h2>
      </div>
      {#if countries && browser.places.length === MAX_COUNTRIES}<p>Up to {MAX_COUNTRIES} countries can be selected.</p>{/if}
    {/if}

    {#if !browser.places.length || browser.choosing}
      {#if directCountry}
        {@const country = directCountry}
        <button type="button" class="country-shortcut" disabled={Boolean(progress) || !slots} onclick={() => void selectArea(country)}>
          <strong>{country.name}</strong><small>Country · {country.countryCode} · MusicBrainz</small>
          <span aria-hidden="true">›</span>
        </button>
      {/if}
      {#if progress?.kind === "places"}<p role="status">Finding places on MusicBrainz…</p>{/if}
      {#if browser.choices.failed}
        <PageError message={browser.choices.busy ? MUSICBRAINZ_BUSY : "Could not find places on MusicBrainz."} onRetry={() => void searchPlaces(browser.query, browser.choices.nextOffset !== undefined)} />
      {:else if browser.evicted && !browser.places.length}
        <p>Previous results were cleared from memory. Search again to reload them.</p>
      {:else if browser.query && !progress && !placeChoices.length}
        <p role="status">{browser.choices.nextOffset === undefined ? "Find places to resume this search." : `No available ${countries ? "countries" : "places"} found for “${browser.query}” on this page.`}</p>
      {/if}
      {#if browser.choices.savedAt && placeChoices.length}<p class="saved">{savedAgo(browser.choices.savedAt)}</p>{/if}
      {#if placeChoices.length}
        <ul aria-label="Matching places">
          {#each placeChoices as area (area.mbid)}
            {@const qualifier = areaQualifier(area)}
            {@const collides = placeChoices.some(other => other.mbid !== area.mbid && other.name === area.name && areaQualifier(other) === qualifier)}
            <li><button type="button" class="result" disabled={Boolean(progress) || !slots} onclick={() => void selectArea(area)}>
              <strong>{area.name}</strong>
              {#if qualifier || collides}<small>{qualifier}{collides ? `${qualifier ? " · " : ""}MusicBrainz ${area.mbid}` : ""}</small>{/if}
            </button></li>
          {/each}
        </ul>
      {/if}
      {#if !browser.choices.failed && typeof browser.choices.nextOffset === "number"}
        <button type="button" use:scrollPage={{ key: `${browser.query}:${placeChoices.length}`, enabled: !progress && placeChoices.length > 0,
          onMore: () => searchPlaces(browser.query, true) }} disabled={Boolean(progress)} onclick={() => void searchPlaces(browser.query, true)}>Show more places</button>
      {:else if browser.choices.items.length === PLACE_ROWS}<p>Refine the place name to see other matches.</p>{/if}
    {/if}

    {#if browser.places.length}
      {#if progress?.kind === "popularity"}<p role="status">Looking up listener counts…</p>{/if}
      {#if browser.popularityFailed && browser.sort === "popular"}
        <PageError message="Some listener counts are unavailable." onRetry={() => void loadPopularity()} />
      {/if}
      {#if browser.evicted}<p>Previous results were cleared from memory.</p>{/if}

      <div class="place-progress">
        {#each browser.places as place (place.area.mbid)}
          {@const loading = progress?.kind === "artists" && progress.areaId === place.area.mbid}
          {@const failed = hasCatalog && place.catalog.failed || allowLibrary && (place.library.failed || place.membershipFailed)}
          {@const started = hasCatalog && place.catalog.nextOffset !== undefined || allowLibrary && place.library.nextOffset !== undefined}
          {@const artistsHere = rows.some(row => row.matches.some(match => match.area.mbid === place.area.mbid))}
          <div class="place-status">
            {#if hasCatalog && place.catalog.savedAt}<p class="saved">{savedAgo(place.catalog.savedAt)}{browser.places.length > 1 ? ` · ${place.area.name}` : ""}</p>{/if}
            {#if loading}
              <p role="status">Looking up artists for {place.area.name}…</p>
            {:else if failed}
              <PageError message={hasCatalog && place.catalog.failed ? place.catalog.busy ? MUSICBRAINZ_BUSY : `MusicBrainz artist matches are unavailable for ${place.area.name}.` : `Library artist matches are unavailable for ${place.area.name}.`}
                onRetry={() => void browseArtists([place.area.mbid], "retry")} />
            {:else if started && !artistsHere}
              <p role="status">No exact artist matches on the loaded pages for {place.area.name}.</p>
            {/if}
            {#if !failed && slots && !started}
              <button type="button" disabled={Boolean(progress)} onclick={() => void browseArtists([place.area.mbid])}>
                Show artists{browser.places.length > 1 ? ` · ${place.area.name}` : ""}
              </button>
            {/if}
          </div>
        {/each}
      </div>
      {#if !slots}<p>The {PLACE_ROWS}-match loading limit was reached. Remove a place or narrow the filters to load other matches.</p>{/if}

      {#if rows.length}
        <!-- No row while nothing is filtered. -->
        <ListStatusLine active={activeFilters - Number(browser.sort === "popular")} shown={shownRows.length} total={rows.length} noun="artist" onClear={resetFilters} />
        {#if rows.length && !shownRows.length}<p class="loaded-only">No loaded artists match.</p>{/if}
        <ul class="artists" aria-label="Artists matching the selected place">
          {#each shownRows as row (row.item.artist.id)}
            {@const item = row.item}
            {@const namesake = shownRows.some(other => other.item !== item && other.item.name === item.name)}
            <ArtistRow name={item.name} facts={artistFacts(item, row.genres, namesake)}
              factsEnd={row.member ? `In my library${row.plays != null ? ` · ${row.plays} plays` : ""}` : ""}
              meta={browser.sort === "popular" && browser.popularity[item.artist.id] != null ? `${browser.popularity[item.artist.id]?.toLocaleString()} listeners` : ""}
              pictures={artistPictures.show} artworkLookup={artistPictures.show ? linkedArtistPicture(call, item.artist) : undefined}
              onclick={() => onOpenArtist(item)} onmenu={anchor => artistMenu = { item, anchor }} />
          {/each}
        </ul>
      {/if}
      {#if slots && artistContinuations.length}
        <div class="place-continuations" role="group" aria-label="More artists by place" use:scrollPage={artistScrollPage}>
          {#each artistContinuations as place (place.area.mbid)}
            <button type="button" disabled={Boolean(progress)} onclick={() => void browseArtists([place.area.mbid], "more")}>
              Show more artists{browser.places.length > 1 ? ` · ${place.area.name}` : ""}
            </button>
          {/each}
        </div>
      {/if}
    {/if}
    {/if}
  </div>
</section>
{#if artistMenu}
  {@const chosen = artistMenu.item}
  <ActionMenu label={`Actions for ${chosen.name}`} title={chosen.name} role="menu" anchor={artistMenu.anchor} onClose={() => artistMenu = undefined}>
    <button type="button" role="menuitem" onclick={() => { artistMenu = undefined; onOpenArtist(chosen); }}><MenuIcon name="user" />Open artist</button>
    <a role="menuitem" href={`https://musicbrainz.org/artist/${chosen.artist.id}`} target="_blank" rel="noreferrer" onclick={() => artistMenu = undefined}><MenuIcon name="external" />Open on MusicBrainz</a>
  </ActionMenu>
{/if}

<style>
  .view-choice { border: 0; margin: 0; padding: 0; min-width: 0; }
  .view-choice legend { padding: 0; font-size: 12px; color: var(--muted); }
  .artists { list-style: none; margin: 0; padding: 0; }
  .mode-choice { display: grid; grid-template-columns: repeat(auto-fit, minmax(6rem, 1fr)); gap: 6px; }
  .mode-choice button { min-width: 0; min-height: 44px; margin: 0; padding-inline: 4px; white-space: normal; }
  .mode-choice button[aria-pressed="true"] { border-color: var(--accent); color: var(--accent); }
  .place-row:not(.phone) { display: flex; flex-wrap: wrap; align-items: center; gap: .5rem; margin-bottom: .5rem; }
  .place-row :global(.country-chips) { margin: 0; }
  .row-label { font-weight: 700; }
  .genre { display: grid; gap: 6px; min-width: 0; flex: 1 1 100%; }
  /* One extra in the shared panel: its section heading and footer have nothing to add. */
  .genre :global(:is(h3, .fp-footer)) { display: none; }
  .genre-other { width: 100%; max-width: 20rem; min-height: 40px; box-sizing: border-box; }
  .loaded-only { margin: 0; color: var(--muted); font-size: 12px; }
  form.phone-field { display: flex; flex: 1; flex-wrap: nowrap; min-width: 0; margin: 0; }
  .phone-field .place-query { flex: 1; width: 100%; }
  .phone-places { display: flex; align-items: center; gap: 4px; min-width: 0; overflow-x: auto; }
  .phone-places :global(.country-chips) { flex-wrap: nowrap; margin: 0; }
  .phone-places button, .phone-place { flex: none; min-height: 44px; white-space: nowrap; }
  .phone-place { display: flex; gap: 6px; align-items: center; max-width: 100%; }
  .phone-place span:first-child { overflow: hidden; text-overflow: ellipsis; }
  .sr-only { position: absolute; width: 1px; height: 1px; min-height: 0; overflow: hidden; clip-path: inset(50%); }
  .places { flex: 1; min-height: 0; min-width: 0; overflow-y: auto; padding: .8rem 1rem 1.5rem; }
  .content { overflow-wrap: anywhere; container-type: inline-size; }
  /* Wide layouts: the list starts where Search's does. */
  :global(.app-shell:not(.phone)) .places { padding-inline: .75rem; padding-block-start: .25rem; }
  :global(.app-shell:not(.phone)) .place-row select { width: auto; }
  :global(.app-shell.phone) .places { padding-block-start: .25rem; }
  .chart-date { color: var(--muted); font-size: .75rem; }
  .popular-chips { display: flex; align-items: center; gap: 4px; min-width: 0; }
  .popular-chip { flex: none; white-space: nowrap; }
  span.popular-chip { font-size: 12px; font-weight: 600; padding: .3rem .65rem; border: 1px solid var(--line); border-radius: var(--preset-corner, 999px); }
  .popular-window { align-items: start; }
  .popular-panel { flex: 1 1 100%; min-width: 0; }
  .popular-panel :global(:is(h3, .fp-footer)) { display: none; }
  .years { margin: 0; }
  .years input { width: 5.5rem; }
  .check { display: flex; align-items: center; gap: .4rem; width: 100%; }
  .check input { width: auto; min-height: 0; }
  .heading, .selection, form, .controls { display: flex; flex-wrap: wrap; gap: .5rem; align-items: end; }
  .place-continuations { display: flex; flex-wrap: wrap; gap: .5rem; margin-block-start: .5rem; }
  .heading { justify-content: space-between; align-items: center; margin-bottom: .3rem; }
  /* On a phone the top bar already names the page and holds Back. */
  .heading { position: absolute; width: 1px; height: 1px; overflow: hidden; clip-path: inset(50%); }
  .place-row.phone { display: contents; }
  .selection { align-items: center; margin-block: .55rem; }
  h1, h2, p { margin: .3rem 0; }
  h1 { font-size: 1.25rem; }
  .saved { color: var(--muted); font-size: 12px; }
  h2 { font-size: .92rem; }
  h2 small { display: block; font-size: .9rem; font-weight: 400; }
  label { display: grid; width: fit-content; max-width: 100%; min-width: 0; gap: .2rem; margin: 0; }
  form { margin-block: .65rem; }
  .place-query { flex: 1 1 14rem; }
  .country-shortcut {
    display: inline-flex; flex-wrap: wrap; align-items: center; align-content: center; gap: .1rem .5rem;
    padding: .35rem .65rem; white-space: normal; text-align: start; overflow-wrap: anywhere;
  }
  .country-shortcut span { font-size: 1.15rem; line-height: 1; }
  .genre { margin: 0; }
  /* A wide page keeps the selects on one row and the genre choice under them. */
  :global(.app-shell:not(.phone)) .genre { order: 1; }
  .draft-genre { white-space: normal; overflow-wrap: anywhere; }
  .genre .place-query { flex-basis: 8rem; }
  input, select, button { min-width: 0; max-width: 100%; min-height: 34px; }
  input { width: 100%; }
  .coverage { display: flex; flex-wrap: wrap; align-items: baseline; gap: .3rem .8rem; margin-block: .6rem; font-size: .8rem; color: var(--muted); }
  .coverage strong { color: var(--text); }
  details[open] { flex-basis: 100%; }
  summary { cursor: pointer; color: var(--accent); padding-block: .35rem; }
  ul { margin: .6rem 0; padding: 0; list-style: none; }
  li + li { margin-top: .25rem; }
  .result { display: grid; width: 100%; gap: .18rem; padding: .5rem .65rem; white-space: normal; text-align: start; }
  @container (max-width: 22rem) {
    .place-query { flex-basis: 55%; }
    .selection, .controls, .genre { column-gap: .35rem; }
    .country-heading { position: absolute; width: 1px; height: 1px; overflow: hidden; clip-path: inset(50%); }
    .selection:has(.country-heading:focus-visible) { outline: 2px solid var(--accent); outline-offset: 2px; }
    .genre { flex-basis: 12rem; }
    .genre .place-query { flex-basis: 5rem; }
    .genre button, .selection button { padding-inline: .5rem; }
    .coverage { column-gap: .5rem; }
  }
  .country-chips { display: flex; flex-wrap: wrap; gap: .35rem; margin: 0; }
  .country-chips li { margin: 0; }
  .country-chips button { display: inline-flex; align-items: center; gap: .5rem; white-space: normal; }
  .place-progress { display: grid; gap: .4rem; }
  .place-status:empty { display: none; }
  small { color: var(--muted); }
  :is(button, input, select, h1, h2):focus-visible { outline: 2px solid var(--accent); outline-offset: 2px; }
  @media (max-width: 600px), (pointer: coarse) {
    :is(input, select, button) { min-height: 44px; }
    .places { padding: .5rem .8rem 1.2rem; }
    input { font-size: 1rem; }
    summary { display: list-item; min-height: 44px; line-height: 32px; }
  }
  :global(html.page-scroll) .places { overflow: visible; }
  /* On a phone the placeholder names the field; the label stays for screen readers. */
  :global(.app-shell.phone) .field-label { position: absolute; width: 1px; height: 1px; overflow: hidden; clip-path: inset(50%); }
</style>
