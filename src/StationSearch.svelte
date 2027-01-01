<script lang="ts" module>
  import type { RadioStation } from "./RadioView.svelte";
  import type { MapProjection, MapView } from "./lib/radio-map";
  type StationSearchFilters = { query: string; country: string; tag: string };
  export type StationSearchDraft = StationSearchFilters & {
    region?: string; mapOpen?: boolean; mapView?: MapView; mapProjection?: MapProjection; manualMapView?: boolean;
    /** The completed result's filters, when the editable draft has changed. */
    resultFilters?: StationSearchFilters;
  };

  function sameFilters(a: StationSearchFilters | undefined, b: StationSearchFilters): boolean {
    return a !== undefined && a.query === b.query && a.country === b.country && a.tag === b.tag;
  }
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
  import { onDestroy, tick, untrack, type Snippet } from "svelte";
  import { call } from "./lib/api";
  import { stationCountries } from "./lib/radio-countries";
  import { fitRadioMap, limitMapView, stationPoint, worldView } from "./lib/radio-map";

  let { initial, onFound, onDraft, results, map, emptyHint = "Search for a station to start listening." }: {
    initial?: StationSearchState;
    onFound?: (state: StationSearchState) => void;
    onDraft?: (draft: StationSearchDraft) => void;
    results: Snippet<[RadioStation[]]>;
    emptyHint?: string;
    map?: { onOpen: (station: RadioStation) => void; onPlay?: (station: RadioStation) => void };
  } = $props();

  const kept = untrack(() => initial);
  const countries = $derived(map ? stationCountries() : []);
  let searchQuery = $state(kept?.query ?? "");
  let countryFilter = $state(kept?.country ?? "");
  let tagFilter = $state(kept?.tag ?? "");
  let regionFilter = $state(kept?.region ?? "");
  let mapOpen = $state(kept?.mapOpen ?? false);
  let mapView = $state.raw<MapView>(kept?.mapView ?? worldView);
  let manualMapView = $state(kept?.manualMapView ?? false);
  let mapProjection = $state<MapProjection>(kept?.mapProjection ?? "map");
  let searchResults = $state<RadioStation[]>(kept?.found ?? []);
  let searching = $state(false);
  let resultFilters = $state.raw<StationSearchFilters | undefined>(kept?.found
    ? kept.resultFilters ?? { query: kept.query, country: kept.country, tag: kept.tag }
    : undefined);
  let failedFilters = $state.raw<StationSearchFilters>();
  let disposed = false;
  let searchRequest = 0;
  let searchLayout: HTMLElement;
  let mapPanel = $state<HTMLElement>();
  let showMapButton = $state<HTMLButtonElement>();
  const queryId = $props.id();
  const mapId = `${queryId}-map`;
  const mapHeadingId = `${mapId}-title`;

  const filters = $derived({ query: searchQuery.trim(), country: countryFilter.trim(), tag: tagFilter.trim() });
  const searched = $derived(sameFilters(resultFilters, filters));
  const unavailable = $derived(sameFilters(failedFilters, filters));
  const currentResults = $derived(searched ? searchResults : []);
  const regions = $derived([...new Set(currentResults.flatMap(row => row.location?.region ? [row.location.region] : []))]
    .sort((a, b) => a.localeCompare(b)));
  const shown = $derived(regionFilter ? currentResults.filter(station => station.location?.region === regionFilter) : currentResults);
  const canFilterRegion = $derived(regions.length > 1 ||
    (regions.length === 1 && currentResults.some(station => !station.location?.region)));
  const canSearch = $derived(Boolean([...filters.query].length >= 2 || filters.country || filters.tag));

  onDestroy(() => { disposed = true; searchRequest++; });
  function draft(): StationSearchDraft {
    return {
      ...filters,
      ...(resultFilters && !searched ? { resultFilters } : {}),
      ...(regionFilter ? { region: regionFilter } : {}), ...(mapOpen ? { mapOpen: true } : {}),
      ...(mapView !== worldView ? { mapView } : {}),
      ...(manualMapView ? { manualMapView } : {}),
      ...(mapProjection !== "map" ? { mapProjection } : {}),
    };
  }
  function announceDraft() { onDraft?.(draft()); }

  async function searchStations() {
    if (!canSearch || searching) return;
    const submitted = filters;
    const { query, country, tag } = submitted;
    const request = ++searchRequest;
    const current = () => !disposed && request === searchRequest && sameFilters(submitted, filters);
    searching = true;
    failedFilters = undefined;
    try {
      const found = await call<RadioStation[]>("search_radio_stations", { query, country: country || null, tag: tag || null, limit: 20 });
      if (current()) {
        searchResults = found;
        resultFilters = submitted;
        regionFilter = "";
        manualMapView = false;
        mapView = mapOpen && (country || mapProjection === "globe") ? defaultLocationView(found) : worldView;
        onFound?.({ ...draft(), found });
      }
    } catch {
      if (current()) failedFilters = submitted;
    } finally {
      if (!disposed && request === searchRequest) searching = false;
    }
  }
  function defaultLocationView(rows: RadioStation[]): MapView {
    const fitted = fitRadioMap(rows.flatMap(station => {
      const point = stationPoint(station.location);
      return point ? [point] : [];
    }), mapProjection);
    // Keep the whole globe in view for unfiltered searches, turned toward
    // the matches so a search on the far side of the world has visible pins.
    return mapProjection === "globe" && !countryFilter && !regionFilter ? { ...fitted, zoom: 1 } : fitted;
  }
  function changeProjection(projection: MapProjection) {
    if (projection === mapProjection) return;
    mapProjection = projection;
    mapView = manualMapView ? limitMapView(mapView, projection)
      : countryFilter || regionFilter || projection === "globe" ? defaultLocationView(shown) : worldView;
    announceDraft();
  }
  function changeRegion(region: string) {
    regionFilter = region;
    manualMapView = false;
    mapView = mapOpen && (region || countryFilter || mapProjection === "globe") ? defaultLocationView(shown) : worldView;
    announceDraft();
  }
  // Only an explicit open moves the phone viewport. Restored map state leaves Back in charge.
  async function showMap() {
    mapOpen = true;
    if (!manualMapView && (countryFilter || regionFilter || mapProjection === "globe")) mapView = defaultLocationView(shown);
    announceDraft();
    if (!searched && !searching && countryFilter) void searchStations();
    await tick();
    if (!mapOpen || !mapPanel?.isConnected) return;
    mapPanel.focus({ preventScroll: true });
    if (searchLayout.clientWidth < 720) mapPanel.scrollIntoView?.({ block: "start", inline: "nearest" });
  }

  async function hideMap() {
    mapOpen = false;
    announceDraft();
    await tick();
    if (!showMapButton?.isConnected) return;
    showMapButton.focus({ preventScroll: true });
    if (searchLayout.clientWidth < 720) showMapButton.scrollIntoView?.({ block: "nearest", inline: "nearest" });
  }

</script>

<div class="station-directory-search" class:has-map={Boolean(map)} bind:this={searchLayout}>
  <form class="station-search" onsubmit={(event) => { event.preventDefault(); void searchStations(); }}>
    <div class="search-fields">
      <div class="radio-keyword">
        <label for={queryId}>Search internet radio</label>
        <div>
          <input id={queryId} aria-label="Search internet radio" value={searchQuery} oninput={event => { searchQuery = event.currentTarget.value; announceDraft(); }} placeholder="Station name or keyword" maxlength="100" />
          <button class="primary" disabled={searching || !canSearch}>{searching ? "Searching…" : "Search"}</button>
        </div>
      </div>
      <div class="radio-filters">
        <label>Country
          {#if map}
            <select aria-label="Station country filter" value={countryFilter} onchange={event => { countryFilter = event.currentTarget.value; announceDraft(); }}>
              <option value="">Any country</option>
              {#if countryFilter && !countries.some(country => country.code === countryFilter)}
                <option value={countryFilter}>{countryFilter}</option>
              {/if}
              {#each countries as country (country.code)}
                <option value={country.code}>{country.name}</option>
              {/each}
            </select>
          {:else}
            <input aria-label="Station country filter" value={countryFilter} oninput={event => { countryFilter = event.currentTarget.value; announceDraft(); }} placeholder="Any country" maxlength="80" />
          {/if}
        </label>
        <label>Genre<input aria-label="Station genre filter" value={tagFilter} oninput={event => { tagFilter = event.currentTarget.value; announceDraft(); }} placeholder="Any genre" maxlength="80" /></label>
      </div>
    </div>
    {#if map && !mapOpen}
      <button class="show-station-map" type="button" bind:this={showMapButton} aria-expanded="false" aria-controls={mapId} onclick={showMap}>Show station map</button>
    {/if}
  </form>

  <div class="station-directory-content" class:with-map={Boolean(map && mapOpen)}>
    {#if map}
      <section class="station-map-panel" id={mapId} aria-labelledby={mapHeadingId} tabindex="-1" hidden={!mapOpen} bind:this={mapPanel}>
        {#if mapOpen}
          <div class="map-heading">
            <h2 id={mapHeadingId}>Station map</h2>
            <button type="button" aria-expanded="true" aria-controls={mapId} onclick={hideMap}>Hide station map</button>
          </div>
          {#await loadMap()}
            <div class="map-placeholder" role="status">Loading station map…</div>
          {:then RadioStationMap}
            <RadioStationMap stations={shown} view={mapView} projection={mapProjection}
              onView={view => { manualMapView = true; mapView = view; announceDraft(); }}
              onProjection={changeProjection}
              onOpen={map.onOpen} onPlay={map.onPlay} />
          {:catch}
            <p role="status" class="radio-empty">The station map is unavailable.</p>
          {/await}
        {/if}
      </section>
    {/if}
    <div class="station-search-results" aria-busy={searching}>
      {#if map && searched && (currentResults.length || regionFilter)}
        <div class="station-results-heading">
          <h2>Stations</h2>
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
      {/if}
      {#if unavailable}<p role="alert" class="error">The station directory is unavailable. Try again.</p>{/if}
      {#if shown.length}
        {@render results(shown)}
      {:else if searching}
        <p class="radio-empty" role="status">Searching for stations…</p>
      {:else if !unavailable}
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
  .search-fields { display: grid; gap: 10px; }
  .radio-keyword, .radio-filters label, .station-results-heading label { display: grid; gap: 5px; min-width: 0; color: var(--muted); font-size: 12px; }
  .radio-keyword > div { display: flex; gap: 8px; min-width: 0; }
  .radio-keyword input { flex: 1; width: 0; }
  .radio-keyword button { flex-shrink: 0; }
  .station-search input, select { box-sizing: border-box; min-width: 0; width: 100%; min-height: 44px; padding: 9px; border: 1px solid var(--line); border-radius: var(--button-radius, 7px); background: var(--raised); color: var(--text); font: inherit; }
  .radio-filters { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: 10px; }
  .show-station-map { margin-block-start: 10px; }
  button { min-height: 44px; }
  .station-directory-content { display: grid; gap: 14px; margin-block-start: 12px; align-items: start; }
  .station-map-panel, .station-search-results { min-width: 0; }
  .station-map-panel { scroll-margin-block-start: 8px; }
  .station-map-panel:focus-visible { outline: 2px solid var(--accent); outline-offset: 3px; }
  .map-heading, .station-results-heading { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: 6px 12px; margin-block-end: 8px; }
  .station-results-heading label { flex: 0 1 11rem; }
  h2 { margin: 0; font-size: 15px; color: var(--text); }
  .map-placeholder { display: grid; place-items: center; aspect-ratio: 2; border-radius: var(--button-radius, 8px); background: var(--raised); color: var(--muted); }
  .radio-empty { margin: 0; color: var(--muted); font-size: 13px; line-height: 1.5; }
  .error { padding: 12px; border: 1px solid var(--danger); border-radius: 8px; color: var(--danger); }
  @media (max-width: 420px) { .station-directory-search:not(.has-map) .radio-filters { grid-template-columns: 1fr; } }
  @container station-directory (min-width: 720px) {
    .search-fields { grid-template-columns: minmax(0, 1.2fr) minmax(0, 1fr); align-items: end; }
    .with-map { grid-template-columns: minmax(0, 1.35fr) minmax(0, 1fr); gap: 18px; }
  }
</style>
