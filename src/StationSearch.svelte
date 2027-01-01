<script lang="ts" module>
  import type { RadioStationSearchResult as RadioStation } from "./RadioView.svelte";
  import type { StationBrowseSort } from "./lib/radio-browser-view";
  import type { MapProjection, MapView } from "./lib/radio-map";
  export type StationDirectorySelection = { selectedId: string; sort: StationBrowseSort; worldwide: boolean; select: (id: string) => void };
  type StationSearchFilters = { query: string; country: string; tag: string };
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
    return a !== undefined && a.query === b.query && a.country === b.country && a.tag === b.tag;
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
</script>

<script lang="ts">
  import { onDestroy, onMount, tick, untrack, type Snippet } from "svelte";
  import { call } from "./lib/api";
  import { stationCountries } from "./lib/radio-countries";
  import SortMenu from "./SortMenu.svelte";
  import { modalDialog } from "./lib/modal-dialog";
  import { freshWorldwideStations, locatedWorldwideStations, preferredStationBrowseView, rememberStationBrowseView, sortStationResults,
    stationGenreSuggestions, worldwideGlobeView, worldwideStationLimit, type StationBrowseView } from "./lib/radio-browser-view";
  import { fitRadioMap, limitMapView, stationPoint, worldView } from "./lib/radio-map";

  let { initial, onFound, onDraft, results, map, browseWorldwide = false, browseSession, emptyHint = "Search for a station to start listening." }: {
    initial?: StationSearchState;
    onFound?: (state: StationSearchState) => void;
    onDraft?: (draft: StationSearchDraft) => void;
    results: Snippet<[RadioStation[], StationDirectorySelection]>;
    emptyHint?: string;
    browseWorldwide?: boolean;
    browseSession?: object;
    map?: { onOpen: (station: RadioStation) => void; onPlay?: (station: RadioStation) => void };
  } = $props();

  const kept = untrack(() => initial);
  const keptWorldwide = kept?.worldwide && freshWorldwideStations(kept.worldwide.loadedAt) ? kept.worldwide : undefined;
  const keptResults = kept?.resultFromWorldwide ? keptWorldwide?.found : kept?.found;
  const countries = $derived(map ? stationCountries() : []);
  let searchQuery = $state(kept?.query ?? "");
  let countryFilter = $state(kept?.country ?? "");
  let tagFilter = $state(kept?.tag ?? "");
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
  let expandedHeight = $state(0);
  let inlineMapPanel = $state<HTMLElement>();
  let expandButton = $state<HTMLButtonElement>();
  let genreNeedle = $state("");
  let genreOpen = $state(false);
  let genreButton = $state<HTMLButtonElement>();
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
  const queryId = $props.id();
  const mapId = `${queryId}-map`;
  const mapHeadingId = `${mapId}-title`;
  const genreId = `${queryId}-genres`;

  const filters = $derived({ query: searchQuery.trim(), country: countryFilter.trim(), tag: tagFilter.trim() });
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
  const genreOptions = $derived(stationGenreSuggestions(genreNeedle, currentResults.map(station => station.tags)));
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
      if (!disposed && browseWorldwide && session === browseSession && worldDraft && !searched) void showWorldwide();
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
  async function chooseGenre(genre: string) {
    tagFilter = genre;
    genreOpen = false;
    changeFilters();
    await tick();
    genreButton?.focus({ preventScroll: true });
  }

  async function searchStations() {
    if (!canSearch || searching) return;
    const submitted = filters;
    const { query, country, tag } = submitted;
    const request = ++searchRequest;
    const session = browseSession;
    const current = () => !disposed && request === searchRequest && session === browseSession && sameFilters(submitted, filters);
    searching = true;
    inFlightFilters = submitted;
    genreOpen = false;
    failedFilters = undefined;
    try {
      const found = await call<RadioStation[]>("search_radio_stations", { query, country: country || null, tag: tag || null, limit: 20 });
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
    genreOpen = false;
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
  function dismissGenres(event: KeyboardEvent) {
    if (event.key !== "Escape" || !genreOpen) return;
    event.preventDefault();
    genreOpen = false;
    genreButton?.focus({ preventScroll: true });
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
    <div class="directory-heading">
      <h2>Internet radio</h2>
      <div class="directory-layout-controls">
        <div class="directory-views" role="group" aria-label="Station directory view">
          {#each views as view}
            <button type="button" aria-pressed={display === view} onclick={() => changeDisplay(view)}>{view === "list" ? "List" : view === "map" ? "Map" : "Globe"}</button>
          {/each}
        </div>
        {#if mapOpen}<button type="button" class="expand-station-map" aria-label={`Expand ${mapName}`} title={`Expand ${mapName}`} aria-haspopup="dialog" bind:this={expandButton} onclick={openExpanded}><span aria-hidden="true">⤢</span></button>{/if}
      </div>
    </div>
  {/if}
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
        <label>Country
          {#if map}
            <select aria-label="Station country filter" value={countryFilter} onchange={event => { countryFilter = event.currentTarget.value; changeFilters(); }}>
              <option value="">Any country</option>
              {#if countryFilter && !countries.some(country => country.code === countryFilter)}
                <option value={countryFilter}>{countryFilter}</option>
              {/if}
              {#each countries as country (country.code)}
                <option value={country.code}>{country.name}</option>
              {/each}
            </select>
          {:else}
            <input aria-label="Station country filter" value={countryFilter} oninput={event => { countryFilter = event.currentTarget.value; changeFilters(); }} placeholder="Any country" maxlength="80" />
          {/if}
        </label>
        {#if map}
          <div class="genre-filter" onfocusout={event => {
            if (event.relatedTarget instanceof Node && !event.currentTarget.contains(event.relatedTarget)) genreOpen = false;
          }}>
            <label for={`${genreId}-value`}>Genre</label>
            <div class="genre-field">
              <input id={`${genreId}-value`} aria-label="Station genre filter" value={tagFilter} oninput={event => { tagFilter = event.currentTarget.value; genreNeedle = tagFilter; genreOpen = true; changeFilters(); }}
                onkeydown={event => { if (event.key === "Escape" && genreOpen) { event.preventDefault(); genreOpen = false; } }} placeholder="Any genre" maxlength="80" />
              <button type="button" aria-label="Show station genres" aria-expanded={genreOpen} aria-controls={genreOpen ? genreId : undefined}
                bind:this={genreButton} onkeydown={dismissGenres} onclick={() => { genreNeedle = ""; genreOpen = !genreOpen; }}><span aria-hidden="true">⌄</span></button>
            </div>
            {#if genreOpen}
              <div class="genre-suggestions" id={genreId} role="group" aria-label="Station genres">
                {#each genreOptions as genre (genre)}<button type="button" onkeydown={dismissGenres} onclick={() => void chooseGenre(genre)}>{genre}</button>{/each}
                {#if !genreOptions.length}<p>Use the genre you entered.</p>{/if}
              </div>
            {/if}
          </div>
        {:else}
          <label>Genre<input aria-label="Station genre filter" value={tagFilter} oninput={event => { tagFilter = event.currentTarget.value; changeFilters(); }} placeholder="Any genre" maxlength="80" /></label>
        {/if}
      </div>
    </div>
  </form>

  {#if browseWorldwide && (!worldDraft || regionFilter)}
    <button type="button" class="worldwide-button" onclick={clearFilters}>Clear filters</button>
  {:else if browseWorldwide && !searched && !searching && !failedWorldwide}
    <button type="button" class="worldwide-button" onclick={() => void showWorldwide()}>Browse worldwide</button>
  {/if}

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
    {#if worldStatus}{@render worldwideStatus()}{/if}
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
  {/snippet}
  <div class="station-directory-content" class:with-map={Boolean(map && mapOpen)}>
    {#if map && mapOpen}
      <section class="station-map-panel" id={mapId} aria-label={mapProjection === "globe" ? "Station globe" : "Station map"} bind:this={inlineMapPanel}>
        {#if expanded}
          <div aria-hidden="true" style:height={`${expandedHeight}px`}></div>
          <dialog class="expanded-station-map" aria-modal="true" aria-labelledby={mapHeadingId} use:attachExpandedMap>
            <header><h2 id={mapHeadingId}>{mapProjection === "globe" ? "Station globe" : "Station map"}</h2>
              <button type="button" class="restore-station-map" aria-label={`Restore ${mapName} size`} onclick={closeExpanded}>Restore size</button>
            </header>
            {@render mapContents()}
          </dialog>
        {:else}
          {@render mapContents()}
        {/if}
      </section>
    {/if}
    <div class="station-search-results" aria-busy={searching && !loadingWorldwide}>
      {#if !mapOpen && worldStatus}{@render worldwideStatus()}{/if}
      {#if map && (currentResults.length || regionFilter)}
        <div class="station-results-heading">
          <h2>{shown.length} {shown.length === 1 ? "station" : "stations"}</h2>
          <div class="station-result-filters">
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
          {#if canFilterRegion || regionFilter}
            <label>Region in results
              <select aria-label="Region in station results" value={regionFilter} onchange={event => changeRegion(event.currentTarget.value)}>
                <option value="">All reported regions</option>
                {#if regionFilter && !regions.includes(regionFilter)}<option value={regionFilter}>{regionFilter}</option>{/if}
                {#each regions as region}<option value={region}>{region}</option>{/each}
              </select>
            </label>
          {/if}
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
  .directory-heading, .directory-layout-controls, .station-results-heading { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: 6px 12px; }
  .directory-heading { margin-block-end: 7px; }
  .directory-layout-controls { gap: 6px; }
  .directory-views { display: inline-flex; gap: 2px; border: 1px solid var(--line); border-radius: var(--button-radius, 8px); padding: 2px; background: var(--surface); }
  .directory-views button { border: 1px solid transparent; background: transparent; }
  .directory-views button[aria-pressed="true"] { border-color: var(--accent); background: var(--raised); color: var(--text); font-weight: 700; }
  .expand-station-map span { font-size: 19px; line-height: 1; }
  .search-fields { display: grid; gap: 10px; }
  .has-map .search-fields { gap: 7px 12px; }
  .has-map .search-fields label, .station-results-heading label { margin: 0; line-height: 1.3; }
  .has-map .search-fields :is(input, select), .has-map :is(.radio-keyword, .genre-field) button {
    height: var(--station-control-height, 44px);
  }
  .radio-keyword, .radio-filters label, .station-results-heading label, .genre-filter { display: grid; gap: 5px; min-width: 0; color: var(--muted); font-size: 12px; }
  .radio-keyword > div, .genre-field { display: flex; gap: 5px; min-width: 0; }
  .radio-keyword input, .genre-field input { flex: 1; width: 0; }
  .radio-keyword button, .genre-field button { flex-shrink: 0; }
  .station-search input, select { box-sizing: border-box; min-width: 0; width: 100%; min-height: var(--station-control-height, 44px); padding: 7px 9px; border: 1px solid var(--line); border-radius: var(--button-radius, 7px); background: var(--raised); color: var(--text); font: inherit; }
  .radio-filters { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: 10px; }
  .genre-filter { position: relative; }
  .genre-suggestions { display: grid; position: absolute; z-index: 4; top: calc(100% + 4px); right: 0; width: min(100%, 20rem); max-height: 15rem; overflow: auto; padding: 4px; border: 1px solid var(--line); border-radius: var(--button-radius, 7px); background: var(--surface); color: var(--text); }
  .genre-suggestions button { text-align: start; background: transparent; }
  .genre-suggestions p { margin: 8px; }
  button { min-height: var(--station-control-height, 44px); }
  .directory-layout-controls button, .genre-field button { min-width: var(--station-control-width, 44px); }
  .station-directory-content { display: grid; gap: 12px; margin-block-start: 9px; align-items: start; }
  .station-map-panel, .station-search-results { min-width: 0; }
  .station-results-heading { margin-block-end: 7px; }
  .station-result-filters { display: flex; flex-wrap: wrap; align-items: end; gap: 6px 12px; min-width: 0; }
  .station-result-filters label { flex: 1 1 auto; }
  h2 { margin: 0; font-size: 15px; color: var(--text); }
  .map-placeholder { display: grid; place-items: center; min-height: 11rem; border-radius: var(--button-radius, 8px); background: var(--raised); color: var(--muted); }
  .radio-empty { margin: 0; color: var(--muted); font-size: 13px; line-height: 1.5; }
  .error { padding: 12px; border: 1px solid var(--danger); border-radius: var(--preset-corner, 8px); color: var(--danger); }
  .worldwide-button, .show-station-rows { margin-block-start: 8px; }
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
    border-radius: var(--button-radius, 10px);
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
      .directory-heading, .station-search, .station-results-heading {
        --station-control-height: 34px;
        --station-control-width: 32px;
      }
    }
  }
</style>
