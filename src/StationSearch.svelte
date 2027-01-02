<script lang="ts" module>
  import type { RadioStationSearchResult as RadioStation } from "./RadioView.svelte";
  import type { StationBrowseSort } from "./lib/radio-browser-view";
  import type { MapProjection, MapView } from "./lib/radio-map";
  export type StationDirectorySelection = { selectedId: string; sort: StationBrowseSort; worldwide: boolean; select: (id: string) => void };
  /** `country` and `tag` may hold several comma separated values; `tagMatch` asks for every genre. */
  type StationSearchFilters = { query: string; country: string; tag: string; tagMatch?: "all" };
  type WorldwideStations = { loadedAt: number; found: RadioStation[] };
  export type StationSearchDraft = StationSearchFilters & {
    region?: string; sort?: StationBrowseSort; mapOpen?: boolean; mapView?: MapView; mapProjection?: MapProjection; manualMapView?: boolean; selectedResultId?: string;
    /** The completed result's filters, when the editable draft has changed. */
    resultFilters?: StationSearchFilters;
    worldwide?: WorldwideStations;
    resultFromWorldwide?: true;
    visibleStations?: number;
  };

  function sameFilters(a: StationSearchFilters | undefined, b: StationSearchFilters): boolean {
    return a !== undefined && a.query === b.query && a.country === b.country && a.tag === b.tag && a.tagMatch === b.tagMatch;
  }
  const worldFilters: StationSearchFilters = { query: "", country: "", tag: "" };
  const stationPageSize = 24;
  export type StationSearchState = StationSearchDraft & { /** Null until a search has answered. */ found: RadioStation[] | null };

  type RadioMapComponent = typeof import("./RadioStationMap.svelte").default;
  let loadedMap: RadioMapComponent | undefined;
  let loadingMap: Promise<RadioMapComponent> | undefined;

  function loadMap() {
    return loadedMap ?? (loadingMap ??= import("./RadioStationMap.svelte").then(
      module => (loadedMap = module.default),
      failure => { loadingMap = undefined; throw failure; },
    ));
  }
  let loadedWorld: typeof import("./WorldStationMap.svelte").default | undefined;
  let loadingWorld: Promise<typeof import("./WorldStationMap.svelte").default> | undefined;
  function loadWorldMap() {
    return loadedWorld ?? (loadingWorld ??= import("./WorldStationMap.svelte").then(
      module => (loadedWorld = module.default),
      failure => { loadingWorld = undefined; throw failure; },
    ));
  }
</script>

<script lang="ts">
  import { onDestroy, onMount, tick, untrack, type Snippet } from "svelte";
  import { call } from "./lib/api";
  import { stationCountries } from "./lib/radio-countries";
  import SortMenu from "./SortMenu.svelte";
  import { modalDialog } from "./lib/modal-dialog";
  import ListHeader from "./ListHeader.svelte";
  import { defaultState, type ListFilterSpec, type ListFilterState } from "./lib/list-filters";
  import { freshWorldwideStations, locatedWorldwideStations, preferredStationBrowseView, rememberStationBrowseView, sortStationResults,
    stationGenreSuggestions, worldwideGlobeView, worldwideStationLimit, type StationBrowseView } from "./lib/radio-browser-view";
  import { fitRadioMap, limitMapView, stationPoint, worldView } from "./lib/radio-map";

  let { initial, onFound, onDraft, results, map, browseWorldwide = false, browseSession, maxLookups = 8, emptyHint = "Search for a station to start listening." }: {
    initial?: StationSearchState;
    onFound?: (state: StationSearchState) => void;
    onDraft?: (draft: StationSearchDraft) => void;
    results: Snippet<[RadioStation[], StationDirectorySelection]>;
    emptyHint?: string;
    browseWorldwide?: boolean;
    browseSession?: object;
    /** Countries times "any" genres one search may combine; guests get fewer. */
    maxLookups?: number;
    map?: { onOpen: (station: RadioStation) => void; onPlay?: (station: RadioStation) => void;
      /** Marked on the world map. Left out where the caller has none of their own. */
      saved?: readonly { id: string }[] };
  } = $props();

  const kept = untrack(() => initial);
  const keptWorldwide = kept?.worldwide && freshWorldwideStations(kept.worldwide.loadedAt) ? kept.worldwide : undefined;
  const keptResults = kept?.resultFromWorldwide ? keptWorldwide?.found : kept?.found;
  let searchQuery = $state(kept?.query ?? "");
  let countryFilter = $state(kept?.country ?? "");
  let tagFilter = $state(kept?.tag ?? "");
  let allGenres = $state(kept?.tagMatch === "all");
  let regionFilter = $state(kept?.region ?? "");
  let resultSort = $state<StationBrowseSort>(kept?.sort ?? "match");
  const initialView = untrack(() => !map ? "list" : kept?.mapOpen === undefined ? preferredStationBrowseView()
    : kept.mapOpen ? kept.mapProjection ?? "map" : "list");
  let display = $state<StationBrowseView>(initialView);
  const mapOpen = $derived(display !== "list");
  let mapView = $state.raw<MapView>(kept?.mapView ?? worldView);
  let manualMapView = $state(kept?.manualMapView ?? false);
  let mapProjection = $state<MapProjection>(initialView === "globe" ? "globe" : kept?.mapProjection ?? "map");
  let selectedResultId = $state(keptResults?.some(row => row.id === kept?.selectedResultId) ? kept?.selectedResultId ?? "" : "");
  let expanded = $state(false);
  let savedOnly = $state(false);
  let expandedHeight = $state(0);
  let inlineMapPanel = $state<HTMLElement>();
  let expandButton = $state<HTMLButtonElement>();
  let searchResults = $state.raw<RadioStation[]>(keptResults ?? []);
  let worldwide = $state.raw<WorldwideStations | undefined>(keptWorldwide);
  let resultFromWorldwide = $state(Boolean(kept?.resultFromWorldwide));
  let searching = $state(false);
  let loadingWorldwide = $state(false);
  let failedWorldwide = $state(false);
  let resultFilters = $state.raw<StationSearchFilters | undefined>(kept && keptResults
    ? kept.resultFilters ?? { query: kept.query, country: kept.country, tag: kept.tag }
    : undefined);
  let failedFilters = $state.raw<StationSearchFilters>();
  let disposed = false;
  let searchRequest = 0;
  let inFlightFilters: StationSearchFilters | undefined;
  let visibleLimit = $state(Math.min(worldwideStationLimit, Math.max(stationPageSize, kept?.visibleStations ?? 0)));
  const views = ["list", "map", "globe"] as const;
  const viewNames = { list: "List", map: "Map", globe: "Globe" };
  const viewIcons = {
    list: "M8 6h12M8 12h12M8 18h12M4 6h.01M4 12h.01M4 18h.01",
    map: "M3 6.5 9 4l6 2.5L21 4v13.5L15 20l-6-2.5L3 20zM9 4v13.5M15 6.5V20",
    globe: "M12 3a9 9 0 1 0 0 18 9 9 0 0 0 0-18M3 12h18M12 3c2.6 2.4 3.6 5.5 3.6 9s-1 6.6-3.6 9c-2.6-2.4-3.6-5.5-3.6-9S9.4 5.4 12 3",
  };
  const queryId = $props.id();
  const mapId = `${queryId}-map`;
  const mapHeadingId = `${mapId}-title`;

  const filters = $derived<StationSearchFilters>({ query: searchQuery.trim(), country: countryFilter.trim(), tag: tagFilter.trim(),
    ...(allGenres && tagFilter.includes(",") ? { tagMatch: "all" as const } : {}) });
  const worldDraft = $derived(sameFilters(filters, worldFilters));
  const searched = $derived(sameFilters(resultFilters, filters) && (!resultFromWorldwide || browseWorldwide));
  const unavailable = $derived(sameFilters(failedFilters, filters));
  // The last answer stays listed and pinned while the fields are edited, until a new one arrives.
  const currentResults = $derived(resultFilters && (!resultFromWorldwide || browseWorldwide) ? searchResults : []);
  const regions = $derived([...new Set(currentResults.flatMap(row => row.location?.region ? [row.location.region] : []))]
    .sort((a, b) => a.localeCompare(b)));
  const shown = $derived(regionFilter ? currentResults.filter(station => station.location?.region === regionFilter) : currentResults);
  const sortedResults = $derived(sortStationResults(shown, resultSort));
  const visibleResults = $derived(sortedResults.length > visibleLimit ? sortedResults.slice(0, visibleLimit) : sortedResults);
  const canFilterRegion = $derived(regions.length > 1 ||
    (regions.length === 1 && currentResults.some(station => !station.location?.region)));
  const canSearch = $derived(Boolean([...filters.query].length >= 2 || filters.country || filters.tag));
  const activeResultId = $derived(shown.some(row => row.id === selectedResultId) ? selectedResultId : "");
  const values = (text: string) => text.split(",").map(value => value.trim()).filter(Boolean);
  const lookups = (country: string, tag: string, all: boolean) => Math.max(1, values(country).length) * (all ? 1 : Math.max(1, values(tag).length));
  // The app's filter window; each search goes online, so nothing is sent before "Show results".
  const filterSpec: ListFilterSpec = $derived({
    id: "radio-directory",
    extras: [
      { id: "country", label: "Country", ariaLabel: "Station country filter", section: "source" as const, multi: {}, placeholder: "Add a country…", transient: true,
        choices: map ? stationCountries().map(country => ({ id: country.code, label: country.name })) : [] },
      // Any or all sits beside the name, above the long list of genres, so it is seen without scrolling.
      { id: "match", label: "Genre", ariaLabel: "Genres a station must have", section: "type" as const, none: "any", inline: true, transient: true,
        choices: [{ id: "any", label: "Match any" }, { id: "all", label: "Match all" }] },
      { id: "genre", label: "Genre", ariaLabel: "Station genre filter", section: "type" as const, unlabelled: true, multi: { custom: true }, chips: true, placeholder: "Another genre", maxLength: 40, transient: true,
        choices: stationGenreSuggestions("", []).map(name => ({ id: name, label: name })) },
      // Narrows the loaded results by the region each station reports.
      ...(canFilterRegion || regionFilter ? [{ id: "region", label: "Region", ariaLabel: "Region in station results", section: "length" as const, none: "", select: true, transient: true,
        choices: [{ id: "", label: "All regions" }, ...(regionFilter && !regions.includes(regionFilter) ? [regionFilter] : []).concat(regions).map(name => ({ id: name, label: name }))] }] : []),
      // Narrows the world map alone; it sends nothing.
      ...(map?.saved && worldMap ? [{ id: "saved", label: "Saved", ariaLabel: "Saved stations on the map", section: "show" as const, none: "",
        choices: [{ id: "", label: "All stations" }, { id: "only", label: "Saved" }], transient: true }] : []),
    ],
    apply: { label: "Show results", problem: state =>
      values(state.extras.country ?? "").length > 5 || values(state.extras.genre ?? "").length > 5 ||
        lookups(state.extras.country ?? "", state.extras.genre ?? "", state.extras.match === "all") > maxLookups
        ? "Choose fewer countries or genres." : "" },
  });
  const filterState: ListFilterState = $derived({ ...defaultState(filterSpec),
    extras: { country: countryFilter, genre: tagFilter, match: allGenres ? "all" : "any", region: regionFilter, saved: savedOnly ? "only" : "" } });
  // With nothing typed or chosen, the map and globe hold every located station.
  const worldMap = $derived(Boolean(map) && mapOpen && browseWorldwide && worldDraft && !regionFilter);
  const mapName = $derived(mapProjection === "globe" ? "station globe" : "station map");
  const worldStatus = $derived(browseWorldwide && worldDraft && (loadingWorldwide || failedWorldwide || (searched && resultFromWorldwide && !currentResults.length)));

  onMount(() => { if (map && kept?.mapOpen === undefined) announceDraft(); });
  onDestroy(() => { disposed = true; searchRequest++; });
  $effect(() => {
    if (!browseWorldwide) {
      if (untrack(() => loadingWorldwide)) cancelSearch();
      return;
    }
    const session = browseSession;
    // Route restoration can replace this instance during the first render.
    void tick().then(() => {
      if (!disposed && browseWorldwide && session === browseSession && worldDraft && !searched && !untrack(() => worldMap)) void showWorldwide();
    });
  });

  function draft(): StationSearchDraft {
    return {
      ...filters,
      ...(resultFilters && !searched ? { resultFilters } : {}),
      ...(worldwide ? { worldwide } : {}),
      ...(resultFromWorldwide ? { resultFromWorldwide: true } : {}),
      ...(visibleLimit > stationPageSize ? { visibleStations: visibleLimit } : {}),
      ...(regionFilter ? { region: regionFilter } : {}), ...(map ? { mapOpen } : {}), ...(resultSort !== "match" ? { sort: resultSort } : {}),
      ...(selectedResultId ? { selectedResultId } : {}),
      ...(mapView !== worldView ? { mapView } : {}),
      ...(manualMapView ? { manualMapView } : {}),
      ...(mapProjection !== "map" ? { mapProjection } : {}),
    };
  }
  function announceDraft() { onDraft?.(draft()); }
  function cancelSearch() {
    searchRequest++;
    searching = false;
    loadingWorldwide = false;
    inFlightFilters = undefined;
  }
  function applyFilters(next: ListFilterState) {
    const country = next.extras.country ?? "", tag = next.extras.genre ?? "", all = next.extras.match === "all";
    const region = next.extras.region ?? "";
    const onlySaved = next.extras.saved === "only";
    if (onlySaved !== savedOnly) {
      savedOnly = onlySaved;
      if (country === countryFilter && tag === tagFilter && all === allGenres && region === regionFilter) return;
    }
    // The region only narrows what is loaded: it alone sends nothing.
    const sameSearch = country === countryFilter && tag === tagFilter && all === allGenres;
    if (region !== regionFilter) { changeRegion(region); if (sameSearch) return; }
    countryFilter = country;
    tagFilter = tag;
    allGenres = all;
    changeFilters();
    if (canSearch) void searchStations();
    else void showWorldwide();
  }
  function changeFilters() {
    if (inFlightFilters && !sameFilters(inFlightFilters, filters)) cancelSearch();
    visibleLimit = stationPageSize;
    announceDraft();
  }
  function selectResult(id: string) {
    const next = shown.some(station => station.id === id) ? id : "";
    if (next === selectedResultId) return;
    selectedResultId = next;
    announceDraft();
  }
  async function searchStations() {
    if (!canSearch || searching) return;
    const submitted = filters;
    const { query, country, tag, tagMatch } = submitted;
    const request = ++searchRequest;
    const session = browseSession;
    const current = () => !disposed && request === searchRequest && session === browseSession && sameFilters(submitted, filters);
    searching = true;
    inFlightFilters = submitted;
    failedFilters = undefined;
    try {
      const found = await call<RadioStation[]>("search_radio_stations", { query, country: country || null, tag: tag || null, ...(tagMatch ? { tagMatch } : {}),
        limit: lookups(country, tag, Boolean(tagMatch)) > 1 ? 50 : 20 });
      if (current()) acceptResults(found, submitted, false);
    } catch {
      if (current()) failedFilters = submitted;
    } finally {
      if (!disposed && request === searchRequest) { searching = false; inFlightFilters = undefined; }
    }
  }
  function acceptResults(found: RadioStation[], submitted: StationSearchFilters, fromWorldwide: boolean) {
    searchResults = found;
    resultFilters = submitted;
    resultFromWorldwide = fromWorldwide;
    regionFilter = "";
    selectedResultId = "";
    visibleLimit = stationPageSize;
    manualMapView = false;
    mapView = fromWorldwide || (mapOpen && (submitted.country || mapProjection === "globe")) ? defaultLocationView(found) : worldView;
    onFound?.({ ...draft(), found });
  }
  async function showWorldwide(retry = false) {
    if (!browseWorldwide || !worldDraft || searching) return;
    if (!retry && worldwide && freshWorldwideStations(worldwide.loadedAt)) {
      acceptResults(worldwide.found, worldFilters, true);
      return;
    }
    const request = ++searchRequest;
    const session = browseSession;
    const current = () => !disposed && request === searchRequest && browseWorldwide && session === browseSession && worldDraft;
    searching = true;
    loadingWorldwide = true;
    failedWorldwide = false;
    inFlightFilters = worldFilters;
    try {
      const rows = await call<RadioStation[]>("search_radio_stations", { query: "", browse: true });
      if (current()) {
        const found = locatedWorldwideStations(rows);
        worldwide = { loadedAt: Date.now(), found };
        acceptResults(found, worldFilters, true);
      }
    } catch {
      if (current()) failedWorldwide = true;
    } finally {
      if (!disposed && request === searchRequest) {
        searching = false;
        loadingWorldwide = false;
        inFlightFilters = undefined;
      }
    }
  }
  function clearFilters() {
    searchQuery = countryFilter = tagFilter = regionFilter = "";
    allGenres = false;
    changeFilters();
    void showWorldwide();
  }

  function defaultLocationView(rows: RadioStation[]): MapView {
    if (resultFromWorldwide && !regionFilter) return mapProjection === "globe" ? worldwideGlobeView(rows) : worldView;
    const fitted = fitRadioMap(rows.flatMap(station => {
      const point = stationPoint(station.location);
      return point ? [point] : [];
    }), mapProjection);
    // Keep the whole globe in view for unfiltered searches, turned toward
    // the matches so a search on the far side of the world has visible pins.
    return mapProjection === "globe" && !countryFilter && !regionFilter ? { ...fitted, zoom: 1 } : fitted;
  }
  function changeDisplay(next: StationBrowseView) {
    if (next === display) return;
    display = next;
    if (next !== "list") {
      mapProjection = next;
      mapView = manualMapView ? limitMapView(mapView, next)
        : countryFilter || regionFilter || next === "globe" ? defaultLocationView(shown) : worldView;
    }
    rememberStationBrowseView(next);
    announceDraft();
  }
  function changeRegion(region: string) {
    regionFilter = region;
    visibleLimit = stationPageSize;
    if (!shown.some(station => station.id === selectedResultId)) selectedResultId = "";
    manualMapView = false;
    mapView = mapOpen && (region || countryFilter || mapProjection === "globe") ? defaultLocationView(shown) : worldView;
    announceDraft();
  }
  function showMoreRows() {
    visibleLimit = Math.min(visibleLimit + stationPageSize, sortedResults.length);
    announceDraft();
  }
  function observeMoreRows(node: HTMLButtonElement) {
    if (typeof IntersectionObserver !== "function") return;
    let active = true;
    const observer = new IntersectionObserver(entries => {
      if (active && entries.some(entry => entry.isIntersecting)) {
        observer.disconnect();
        showMoreRows();
      }
    }, { rootMargin: "0px 0px 160px" });
    observer.observe(node);
    return { destroy() { active = false; observer.disconnect(); } };
  }
  async function closeExpanded() {
    expanded = false;
    await tick();
    if (!expanded && expandButton?.isConnected && expandButton.ownerDocument.activeElement === expandButton.ownerDocument.body) {
      expandButton.focus({ preventScroll: true });
    }
  }
  function attachExpandedMap(node: HTMLDialogElement) {
    const dialog = modalDialog(node, closeExpanded);
    node.querySelector<HTMLButtonElement>(".restore-station-map")?.focus({ preventScroll: true });
    return dialog;
  }
  function openExpanded(event: MouseEvent & { currentTarget: HTMLButtonElement }) {
    expandedHeight = inlineMapPanel?.getBoundingClientRect().height ?? 0;
    event.currentTarget.focus({ preventScroll: true });
    expanded = true;
  }
  function chooseFromMap(station: RadioStation, action: "open" | "play") {
    if (!shown.some(row => row.id === station.id)) return;
    selectResult(station.id);
    expanded = false;
    if (action === "open") map?.onOpen(station);
    else map?.onPlay?.(station);
  }

</script>

<div class="station-directory-search" class:has-map={Boolean(map)}>
  {#if map}
    <div class="station-toolbar">
      <form class="station-search" onsubmit={(event) => { event.preventDefault(); void searchStations(); }}>
        <input id={queryId} type="search" enterkeyhint="search" aria-label="Search internet radio" value={searchQuery} oninput={event => { searchQuery = event.currentTarget.value; changeFilters(); }} placeholder="Search stations" maxlength="100" />
        <button class="primary station-submit" disabled={searching || !canSearch}>{searching ? "Searching…" : "Search"}</button>
      </form>
      <ListHeader compact spec={filterSpec} bind:filter={() => filterState, applyFilters} listName="stations" ariaLabel="Country and genre" />
      <div class="directory-views" role="group" aria-label="Station directory view">
        {#each views as view}
          <button type="button" aria-pressed={display === view} title={viewNames[view]} onclick={() => changeDisplay(view)}><svg aria-hidden="true" width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d={viewIcons[view]} /></svg><span class="sr-only">{viewNames[view]}</span></button>
        {/each}
      </div>
    </div>
  {:else}
    <form class="station-search" onsubmit={(event) => { event.preventDefault(); void searchStations(); }}>
      <div class="search-fields">
        <div class="radio-keyword">
          <label for={queryId}>Search internet radio</label>
          <div>
            <input id={queryId} aria-label="Search internet radio" value={searchQuery} oninput={event => { searchQuery = event.currentTarget.value; changeFilters(); }} placeholder="Station name or keyword" maxlength="100" />
            <button class="primary" disabled={searching || !canSearch}>{searching ? "Searching…" : "Search"}</button>
          </div>
        </div>
        <div class="radio-filters">
          <label>Country<input aria-label="Station country filter" value={countryFilter} oninput={event => { countryFilter = event.currentTarget.value; changeFilters(); }} placeholder="Any country" maxlength="80" /></label>
          <label>Genre<input aria-label="Station genre filter" value={tagFilter} oninput={event => { tagFilter = event.currentTarget.value; changeFilters(); }} placeholder="Any genre" maxlength="80" /></label>
        </div>
      </div>
    </form>
  {/if}

  {#snippet worldButton()}
    {#if browseWorldwide && (!worldDraft || regionFilter)}
      <button type="button" class="worldwide-button" onclick={clearFilters}>Clear filters</button>
    {:else if browseWorldwide && !searched && !searching && !failedWorldwide && !worldMap}
      <button type="button" class="worldwide-button" onclick={() => void showWorldwide()}>Browse worldwide</button>
    {/if}
  {/snippet}
  {#if !(map && (currentResults.length || regionFilter))}{@render worldButton()}{/if}

  {#snippet worldwideStatus()}
    {#if loadingWorldwide}
      <p class="radio-empty" role="status">Loading stations around the world…</p>
    {:else if failedWorldwide}
      <div class="worldwide-status error">
        <p role="alert">Could not load worldwide stations. Try again, or search by name, country or genre.</p>
        <button type="button" onclick={() => void showWorldwide(true)}>Retry worldwide stations</button>
      </div>
    {:else}
      <p class="radio-empty" role="status">No stations with map locations are available for worldwide browsing. Try a station search.</p>
    {/if}
  {/snippet}

  {#snippet mapContents()}
    {#if worldMap}
      {#await loadWorldMap()}
        <div class="map-placeholder" role="status">Loading {mapName}…</div>
      {:then WorldStationMap}
        <WorldStationMap view={mapView} projection={mapProjection} {expanded} saved={map?.saved} {savedOnly}
          onView={view => { manualMapView = true; mapView = view; announceDraft(); }}
          onOpen={station => { expanded = false; map?.onOpen(station); }}
          onPlay={map?.onPlay ? station => { expanded = false; map?.onPlay?.(station); } : undefined} />
      {:catch}
        <p role="status" class="radio-empty">The station map is unavailable.</p>
      {/await}
    {:else}
    {#await loadMap()}
      <div class="map-placeholder" role="status">Loading {mapName}…</div>
    {:then RadioStationMap}
      <RadioStationMap stations={shown} {sortedResults} view={mapView} projection={mapProjection} {expanded} hideEmptyHint={worldStatus}
        selectedId={activeResultId} onSelect={selectResult}
        onView={view => { manualMapView = true; mapView = view; announceDraft(); }}
        onOpen={station => chooseFromMap(station, "open")}
        onPlay={map?.onPlay ? station => chooseFromMap(station, "play") : undefined} />
    {:catch}
      <p role="status" class="radio-empty">The station map is unavailable.</p>
    {/await}
    {/if}
  {/snippet}
  <div class="station-directory-content" class:with-map={Boolean(map && mapOpen)}>
    {#if map && mapOpen}
      <section class="station-map-panel" id={mapId} aria-label={mapProjection === "globe" ? "Station globe" : "Station map"} bind:this={inlineMapPanel}>
        {#if worldStatus && !expanded && !worldMap}{@render worldwideStatus()}{/if}
        <div class="station-map-holder">
        {#if expanded}
          <div aria-hidden="true" style:height={`${expandedHeight}px`}></div>
          <dialog class="expanded-station-map" aria-modal="true" aria-labelledby={mapHeadingId} use:attachExpandedMap>
            <header><h2 id={mapHeadingId}>{mapProjection === "globe" ? "Station globe" : "Station map"}</h2>
              <button type="button" class="restore-station-map" aria-label={`Restore ${mapName} size`} onclick={closeExpanded}>Restore size</button>
            </header>
            {#if worldStatus && !worldMap}{@render worldwideStatus()}{/if}
            {@render mapContents()}
          </dialog>
        {:else}
          {@render mapContents()}
        {/if}
          <button type="button" class="expand-station-map" hidden={expanded} aria-label={`Expand ${mapName}`} title={`Expand ${mapName}`} aria-haspopup="dialog" bind:this={expandButton} onclick={openExpanded}><span aria-hidden="true">⤢</span></button>
        </div>
      </section>
    {/if}
    <div class="station-search-results" aria-busy={searching && !loadingWorldwide} hidden={worldMap}>
      {#if !mapOpen && worldStatus}{@render worldwideStatus()}{/if}
      {#if map && (currentResults.length || regionFilter)}
        <div class="station-results-heading">
          <h2>{shown.length} {shown.length === 1 ? "station" : "stations"}</h2>
          <div class="station-result-filters">
          {@render worldButton()}
          <SortMenu label="Sort loaded stations" showOrder field={resultSort} dir="asc" defaultField="match"
            options={[
              { id: "match", label: "Best match", fixed: true, group: "Order" },
              { id: "popular", label: "Popular", fixed: true, group: "Order" },
              { id: "name", label: "A–Z", fixed: true, group: "Order" },
            ]}
            onchange={order => {
              if (order !== "match" && order !== "name" && order !== "popular") return;
              resultSort = order;
              announceDraft();
            }} />
          </div>
        </div>
      {/if}
      {#if unavailable}<p role="alert" class="error">The station directory is unavailable. Try again.</p>{/if}
      {#if shown.length}
        {@render results(visibleResults, { selectedId: activeResultId, sort: resultSort, worldwide: resultFromWorldwide, select: selectResult })}
        {#if visibleLimit < sortedResults.length}
          {#key visibleLimit}
            <button type="button" class="show-station-rows" use:observeMoreRows onclick={showMoreRows}>Show more stations</button>
          {/key}
        {/if}
      {:else if searching && !loadingWorldwide}
        <p class="radio-empty" role="status">Searching for stations…</p>
      {:else if !unavailable && !worldStatus}
        {#if searched}
          <p class="radio-empty" role="status">No matching stations. Try another country, genre, or name.</p>
        {:else if !canSearch && filters.query}
          <p class="radio-empty">Enter at least two characters, or choose a country or genre.</p>
        {:else if resultFilters}
          <p class="radio-empty">Search to update station results.</p>
        {:else if map && !mapOpen && emptyHint}
          <p class="radio-empty">{emptyHint}</p>
        {/if}
      {/if}
    </div>
  </div>
</div>

<style>
  .has-map { container: station-directory / inline-size; }
  .station-results-heading { display: flex; align-items: center; justify-content: space-between; gap: 6px 12px; }
  .station-toolbar { display: flex; align-items: center; gap: 6px; min-width: 0; }
  .station-toolbar .station-search { display: flex; flex: 1; gap: 6px; min-width: 0; }
  .station-toolbar input { flex: 1; width: 0; }
  .station-submit { flex: none; }
  .directory-views { display: inline-flex; flex: none; gap: 2px; border: 1px solid var(--line); border-radius: var(--preset-corner, var(--button-radius, 8px)); padding: 1px; background: var(--surface); }
  .directory-views button { display: grid; place-items: center; width: var(--station-control-width, 44px); min-width: 0; padding: 0; border: 1px solid transparent; background: transparent; }
  .directory-views button[aria-pressed="true"] { border-color: var(--accent); background: var(--raised); color: var(--text); }
  .station-map-holder { position: relative; }
  .expand-station-map { position: absolute; z-index: 1; top: 4px; left: 4px; width: 36px; min-width: 36px; height: 36px; min-height: 36px; padding: 0; background: color-mix(in srgb, var(--surface) 88%, transparent); font-size: 17px; line-height: 1; }
  .expand-station-map[hidden] { display: none; }
  /* Phones: the keyboard's search key sends the search, and the row keeps the field wide. */
  @media (max-width: PHONE_MAX_WIDTH), (pointer: coarse) and (max-height: PHONE_SHORT_MAX_HEIGHT) {
    .station-toolbar { gap: 4px; }
    .station-submit { position: absolute; width: 1px; height: 1px; min-height: 0; overflow: hidden; clip-path: inset(50%); white-space: nowrap; }
    .directory-views button { width: 34px; }
  }
  .search-fields { display: grid; gap: 10px; }
  .radio-keyword, .radio-filters label { display: grid; gap: 5px; min-width: 0; color: var(--muted); font-size: 12px; }
  .radio-keyword > div { display: flex; gap: 5px; min-width: 0; }
  .radio-keyword input { flex: 1; width: 0; }
  .radio-keyword button { flex-shrink: 0; }
  .station-search input, select { box-sizing: border-box; min-width: 0; width: 100%; min-height: var(--station-control-height, 44px); padding: 7px 9px; border: 1px solid var(--line); border-radius: var(--preset-corner, var(--button-radius, 7px)); background: var(--raised); color: var(--text); font: inherit; }
  .radio-filters { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: 10px; }
  button { min-height: var(--station-control-height, 44px); }
  .station-directory-content { display: grid; gap: 12px; margin-block-start: 9px; align-items: start; }
  .station-map-panel, .station-search-results { min-width: 0; }
  .station-results-heading { margin-block-end: 7px; }
  .station-result-filters { display: flex; align-items: center; gap: 12px; min-width: 0; }
  h2 { margin: 0; font-size: 15px; color: var(--text); }
  .map-placeholder { display: grid; place-items: center; min-height: 11rem; border-radius: var(--preset-corner, var(--button-radius, 8px)); background: var(--raised); color: var(--muted); }
  .radio-empty { margin: 0; color: var(--muted); font-size: 13px; line-height: 1.5; }
  .error { padding: 12px; border: 1px solid var(--danger); border-radius: var(--preset-corner, 8px); color: var(--danger); }
  .worldwide-button, .show-station-rows { margin-block-start: 8px; }
  .station-result-filters .worldwide-button { margin: 0; }
  .worldwide-status { margin-block-end: 8px; }
  .worldwide-status p { margin: 0 0 8px; }
  .station-map-panel .radio-empty, .expanded-station-map .radio-empty { margin-block-end: 8px; }
  .expanded-station-map {
    --map-safe-top: env(safe-area-inset-top, 0px);
    position: fixed;
    inset: 0;
    margin: auto;
    box-sizing: border-box;
    width: min(74rem, calc(100% - 16px));
    height: fit-content;
    max-width: none;
    max-height: calc(100dvh - 16px);
    overflow: auto;
    overscroll-behavior: contain;
    scroll-padding-block-start: calc(var(--map-safe-top) + 58px);
    padding: 0 8px 8px;
    border: 1px solid var(--line);
    border-radius: var(--preset-corner, var(--button-radius, 10px));
    background: var(--surface);
    color: var(--text);
  }
  .expanded-station-map::backdrop { background: #0009; }
  .expanded-station-map > header {
    position: sticky;
    z-index: 1;
    top: 0;
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
    padding-block: max(6px, var(--map-safe-top)) 6px;
    background: var(--surface);
  }
  .restore-station-map { flex-shrink: 0; white-space: nowrap; }
  @media (max-width: 719px), (any-pointer: coarse) {
    .expanded-station-map {
      width: 100%;
      height: 100dvh;
      max-height: 100dvh;
      margin: 0;
      padding-right: max(6px, env(safe-area-inset-right, 0px));
      padding-bottom: max(8px, env(safe-area-inset-bottom, 0px));
      padding-left: max(6px, env(safe-area-inset-left, 0px));
      border: 0;
      border-radius: 0;
    }
  }
  @media (max-width: 420px) { .station-directory-search:not(.has-map) .radio-filters { grid-template-columns: 1fr; } }
  @container station-directory (min-width: 720px) {
    .search-fields { grid-template-columns: minmax(0, 1.25fr) minmax(0, 1fr); align-items: end; }
    .with-map { grid-template-columns: minmax(0, 2.1fr) minmax(14rem, 1fr); gap: 16px; }
  }
  @media not (any-pointer: coarse) {
    .restore-station-map { min-height: 34px; --btn-height: 34px; }
    @container station-directory (min-width: 720px) {
      .station-toolbar, .station-results-heading {
        --station-control-height: 34px;
        --station-control-width: 32px;
      }
    }
  }
</style>
