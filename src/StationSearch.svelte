<script lang="ts" module>
  import type { RadioStation } from "./RadioView.svelte";
  import type { MapProjection, MapView } from "./lib/radio-map";
  export type StationSearchDraft = { query: string; country: string; tag: string; region?: string; mapOpen?: boolean; mapView?: MapView; mapProjection?: MapProjection };
  export type StationSearchState = StationSearchDraft & { /** Null until a search has answered. */ found: RadioStation[] | null };
</script>

<script lang="ts">
  import { onDestroy, untrack, type Snippet } from "svelte";
  import { call } from "./lib/api";
  import { stationCountries } from "./lib/radio-countries";
  import { fitRadioMap, limitMapView, stationPoint, worldView } from "./lib/radio-map";

  let { initial, onFound, onDraft, results, map }: {
    initial?: StationSearchState;
    onFound?: (state: StationSearchState) => void;
    onDraft?: (draft: StationSearchDraft) => void;
    results: Snippet<[RadioStation[]]>;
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
  let mapProjection = $state<MapProjection>(kept?.mapProjection ?? "map");
  let searchResults = $state<RadioStation[]>(kept?.found ?? []);
  let searching = $state(false);
  let searched = $state(Boolean(kept?.found));
  let error = $state("");
  let disposed = false;
  let searchRequest = 0;

  const regions = $derived([...new Set(searchResults.flatMap(row => row.location?.region ? [row.location.region] : []))]
    .sort((a, b) => a.localeCompare(b)));
  const shown = $derived(regionFilter ? searchResults.filter(station => station.location?.region === regionFilter) : searchResults);
  const canSearch = $derived(Boolean(searchQuery.trim() || countryFilter.trim() || tagFilter.trim()));

  onDestroy(() => { disposed = true; searchRequest++; });
  function draft(): StationSearchDraft {
    return {
      query: searchQuery.trim(), country: countryFilter.trim(), tag: tagFilter.trim(),
      ...(regionFilter ? { region: regionFilter } : {}), ...(mapOpen ? { mapOpen: true } : {}),
      ...(mapView !== worldView ? { mapView } : {}),
      ...(mapProjection !== "map" ? { mapProjection } : {}),
    };
  }
  function announceDraft() { onDraft?.(draft()); }

  async function searchStations() {
    if (!canSearch) return;
    const { query, country, tag } = draft();
    const request = ++searchRequest;
    searching = true;
    searched = false;
    error = "";
    try {
      const found = await call<RadioStation[]>("search_radio_stations", { query, country: country || null, tag: tag || null, limit: 20 });
      if (!disposed && request === searchRequest) {
        searchResults = found;
        regionFilter = "";
        mapView = mapOpen && country ? defaultLocationView(found) : worldView;
        searched = true;
        onFound?.({ ...draft(), found });
      }
    } catch (failure) {
      if (!disposed && request === searchRequest) error = String(failure);
    } finally {
      if (!disposed && request === searchRequest) searching = false;
    }
  }
  function defaultLocationView(rows: RadioStation[]): MapView {
    return fitRadioMap(rows.flatMap(station => {
      const point = stationPoint(station.location);
      return point ? [point] : [];
    }), mapProjection);
  }
  function toggleMap() {
    mapOpen = !mapOpen;
    if (mapOpen && mapView === worldView && countryFilter) mapView = defaultLocationView(shown);
    announceDraft();
    if (mapOpen && !searched && !searching && countryFilter) void searchStations();
  }
  const loadMap = () => import("./RadioStationMap.svelte").then(module => module.default);
</script>

<form class="station-search" onsubmit={(event) => { event.preventDefault(); void searchStations(); }}>
  <label>Search internet radio
    <span>
      <input aria-label="Search internet radio" value={searchQuery} oninput={event => { searchQuery = event.currentTarget.value; announceDraft(); }} placeholder="Station name or keyword" maxlength="100" />
      <button class="primary" disabled={searching || !canSearch}>{searching ? "Searching…" : "Search"}</button>
    </span>
  </label>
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
  {#if map}
    <div class="radio-location-tools">
      {#if regions.length}
        <label>Region in results
          <select aria-label="Region in station results" value={regionFilter} onchange={event => { regionFilter = event.currentTarget.value; announceDraft(); }}>
            <option value="">All reported regions</option>
            {#each regions as region}<option value={region}>{region}</option>{/each}
          </select>
        </label>
      {/if}
      <button type="button" aria-expanded={mapOpen} onclick={toggleMap}>{mapOpen ? "Hide station map" : "Show station map"}</button>
    </div>
  {/if}
</form>
{#if map && mapOpen}
  {#await loadMap()}
    <p class="radio-empty" role="status">Loading station map…</p>
  {:then RadioStationMap}
    <RadioStationMap stations={shown} view={mapView} projection={mapProjection}
      onView={view => { mapView = view; announceDraft(); }}
      onProjection={projection => { mapProjection = projection; mapView = limitMapView(mapView, projection); announceDraft(); }}
      onOpen={map.onOpen} onPlay={map.onPlay} />
  {:catch}
    <p role="status" class="radio-empty">The station map is unavailable.</p>
  {/await}
{/if}
{#if shown.length}
  {@render results(shown)}
{:else if searched && !searching}
  <p class="radio-empty">No matching stations yet. Try a country or genre.</p>
{/if}
{#if error}<p role="alert" class="error">{error}</p>{/if}

<style>
  .station-search label { display: grid; gap: 6px; min-width: 0; color: var(--muted); font-size: 12px; }
  .station-search label span { display: flex; gap: 8px; min-width: 0; }
  .station-search label span input { flex: 1; width: 0; }
  .station-search button { flex-shrink: 0; }
  .station-search input, .station-search select { box-sizing: border-box; min-width: 0; width: 100%; min-height: 44px; padding: 9px; border: 1px solid var(--line); border-radius: 7px; background: var(--raised); color: var(--text); font: inherit; }
  .radio-filters { display: grid; grid-template-columns: minmax(0, 1fr) minmax(0, 1fr); gap: 10px; margin-top: 12px; }
  .radio-location-tools { display: flex; flex-wrap: wrap; gap: 10px; align-items: end; margin-top: 12px; }
  .radio-location-tools button { min-height: 44px; }
  .radio-empty { color: var(--muted); font-size: 12px; line-height: 1.5; }
  .error { padding: 12px; border: 1px solid var(--danger); border-radius: 8px; color: var(--danger); }
  @media(max-width: 420px) { .radio-filters { grid-template-columns: 1fr; } }
</style>
