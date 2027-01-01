<script lang="ts">
  // The station map: the shared PlaceMap plus the stations of a picked pin (and every result in the large view).
  import { tick } from "svelte";
  import type { RadioStation } from "./RadioView.svelte";
  import { stationPoint, type MapProjection, type MapView } from "./lib/radio-map";
  import PlaceMap from "./PlaceMap.svelte";

  let { stations, sortedResults, view, projection, expanded = false, hideEmptyHint = false, selectedId, onSelect, onView, onOpen, onPlay }: {
    stations: RadioStation[];
    /** Sorting rows must not change the map's cluster positions or identities. */
    sortedResults: RadioStation[];
    view: MapView;
    projection: MapProjection;
    expanded?: boolean;
    hideEmptyHint?: boolean;
    selectedId: string;
    onSelect: (id: string) => void;
    onView: (view: MapView) => void;
    onOpen: (station: RadioStation) => void;
    onPlay?: (station: RadioStation) => void;
  } = $props();

  let selectedStations = $state<HTMLUListElement>();
  const selectedStationsId = $props.id();
  const located = $derived(stations.some(station => stationPoint(station.location)));

  // The modal makes the normal result rows inert. Keep all loaded stations reachable there,
  // including stations without coordinates and those on the far side of the globe.
  function listed(group: RadioStation[] | undefined) {
    if (!group) return expanded ? sortedResults : null;
    if (sortedResults === stations || group.length === 1) return group;
    const ids = new Set(group.map(station => station.id));
    return sortedResults.filter(station => ids.has(station.id));
  }
  async function selectLocation(id: string, fromKeyboard: boolean) {
    onSelect(id);
    if (!id || !fromKeyboard) return;
    await tick();
    selectedStations?.focus();
  }
  async function showAllStations() {
    onSelect("");
    await tick();
    selectedStations?.focus({ preventScroll: true });
  }
</script>

<div class="radio-station-map">
  <PlaceMap places={stations} {view} {projection} {expanded} {selectedId} listId={selectedStationsId}
    pinLabel={station => `Select ${station.name} on map`} groupLabel={count => `${count} stations near this location`}
    controlsLabel="Station map controls" onSelect={selectLocation} {onView}>
    {#snippet below(group)}
      {@const rows = listed(group)}
      {#if !located && (stations.length || !hideEmptyHint)}
        <p class="map-status" role="status">
          {stations.length ? "These stations have not reported map locations." : "Search by station name, country or genre to see reported locations."}
        </p>
      {/if}
      {#if rows?.length}
        {#if expanded || (group && group.length > 1)}
          <div class="map-results-heading">
            <h3>{group ? "At this location" : "Station results"} <span>({rows.length})</span></h3>
            {#if group && expanded}<button type="button" onclick={showAllStations}>Show all stations</button>{/if}
          </div>
        {/if}
        <ul class="map-stations" class:expanded id={selectedStationsId} aria-label={group ? "Stations at selected location" : "Station results"} tabindex="-1" bind:this={selectedStations}>
          {#each rows as station (station.id)}
            <li>
              <button type="button" class="open-station" onclick={() => onOpen(station)}>
                <strong>{station.name}</strong>
                {#if station.location?.region || station.country || station.codec}<small>{[station.location?.region, station.country, station.codec].filter(Boolean).join(" · ")}</small>{/if}
                {#if !onPlay}<span class="station-chevron" aria-hidden="true">›</span>{/if}
              </button>
              {#if onPlay}<button type="button" aria-label={`Play ${station.name} from map`} onclick={() => onPlay?.(station)}>Play</button>{/if}
            </li>
          {/each}
        </ul>
      {/if}
    {/snippet}
  </PlaceMap>
</div>

<style>
  .radio-station-map { min-width: 0; container: radio-map / inline-size; }
  .map-stations button { min-width: 44px; min-height: 44px; padding: 4px 8px; font-size: 13px; }
  .map-status { margin: 6px 0 0; color: var(--muted); font-size: 12px; }
  .map-results-heading { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: 8px; margin-top: 14px; }
  .map-results-heading h3 { margin: 0; font-size: 14px; color: var(--text); }
  .map-results-heading span { color: var(--muted); font-weight: 400; }
  .map-results-heading button { min-height: 44px; font-size: 13px; }
  .map-stations { margin: 8px 0 0; padding: 0; list-style: none; border-top: 1px solid var(--line); }
  .map-stations.expanded { display: grid; grid-template-columns: repeat(auto-fit, minmax(min(100%, 22rem), 1fr)); column-gap: 20px; }
  .map-stations li { display: flex; justify-content: space-between; gap: 8px; align-items: center; padding: 4px 0; border-bottom: 1px solid var(--line); }
  .map-stations .open-station { display: grid; flex: 1; grid-template-columns: minmax(0, 1fr) auto; align-content: center; text-align: start; overflow-wrap: anywhere; background: transparent; min-width: 0; }
  .open-station strong, .open-station small { grid-column: 1; }
  .open-station .station-chevron { grid-column: 2; grid-row: 1 / span 2; align-self: center; margin-inline-start: 8px; color: var(--muted); font-size: 18px; }
  .map-stations .open-station:is(:hover, :focus-visible) { background: var(--button-hover, var(--raised)); }
  .open-station small { color: var(--muted); }
  @media not (any-pointer: coarse) {
    @container radio-map (min-width: 521px) {
      .map-stations button, .map-results-heading button { min-width: 30px; min-height: 30px; }
    }
  }
</style>
