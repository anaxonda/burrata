<script lang="ts">
  import { onDestroy, tick } from "svelte";
  import type { RadioStation } from "./RadioView.svelte";
  import { clusterStations, limitMapView, mapPinSize, maxMapZoom, stationPoint, worldView, type MapProjection, type MapView } from "./lib/radio-map";
  import { drawRadioGlobe, drawRadioMap } from "./lib/radio-map-render";

  let { stations, sortedResults, view, projection, expanded = false, selectedId, onSelect, onView, onOpen, onPlay }: {
    stations: RadioStation[];
    /** Sorting rows must not change the map's cluster positions or identities. */
    sortedResults: RadioStation[];
    view: MapView;
    projection: MapProjection;
    expanded?: boolean;
    selectedId: string;
    onSelect: (id: string) => void;
    onView: (view: MapView) => void;
    onOpen: (station: RadioStation) => void;
    onPlay?: (station: RadioStation) => void;
  } = $props();

  let canvas = $state<HTMLCanvasElement>();
  let width = $state(0);
  const globe = $derived(projection === "globe");
  let selectedStations = $state<HTMLUListElement>();
  const selectedStationsId = $props.id();
  const canPan = $derived(view.zoom > 1 || projection === "globe");
  const canReset = $derived(view.zoom !== worldView.zoom || view.x !== worldView.x || view.y !== worldView.y);
  const withLocation = $derived(stations.filter(station => stationPoint(station.location)));
  const clusters = $derived(clusterStations(withLocation, view, width || 360, projection, (width || 360) / (globe ? 1 : 2)));
  const selected = $derived(clusters.find(cluster => cluster.stations.some(station => station.id === selectedId)));
  // The modal makes the normal result rows inert. Keep all loaded stations reachable there,
  // including stations without coordinates and those on the far side of the globe.
  const listed = $derived.by(() => {
    const group = selected;
    if (!group) return expanded ? sortedResults : null;
    if (sortedResults === stations || group.stations.length === 1) return group.stations;
    const ids = new Set(group.stations.map(station => station.id));
    return sortedResults.filter(station => ids.has(station.id));
  });
  const touchDragSlop = 10; // CSS pixels
  let drag: { id: number; x: number; y: number; view: MapView; touch: boolean } | null = null;
  let dragging = $state(false);

  $effect(() => {
    const surface = canvas, current = view, mode = projection, moving = dragging;
    if (!surface) return;
    const context = surface.getContext("2d");
    if (!context) return;
    const frame = requestAnimationFrame(() => {
      if (mode === "map") drawRadioMap(context, current);
      else drawRadioGlobe(context, current, moving);
    });
    return () => cancelAnimationFrame(frame);
  });

  function changeView(next: MapView) {
    onView(limitMapView(next, projection));
  }
  function zoom(factor: number) {
    const point = stationPoint(selected?.stations[0]?.location);
    changeView({ x: point?.x ?? view.x, y: point?.y ?? view.y, zoom: view.zoom * factor });
  }
  function pan(x: number, y: number) {
    changeView({ ...view, x: view.x + x / view.zoom, y: view.y + y / view.zoom });
  }
  function startDrag(event: PointerEvent & { currentTarget: HTMLCanvasElement }) {
    const touch = event.pointerType === "touch";
    if (drag || event.button !== 0 || !canPan || (touch && !event.isPrimary)) return;
    event.currentTarget.setPointerCapture?.(event.pointerId);
    drag = { id: event.pointerId, x: event.clientX, y: event.clientY, view, touch };
    if (touch) window.addEventListener("pointerdown", cancelOnSecondTouch, true);
  }
  function clearDrag() {
    if (drag?.touch) window.removeEventListener("pointerdown", cancelOnSecondTouch, true);
    drag = null;
    dragging = false;
  }
  function cancelOnSecondTouch(event: PointerEvent) {
    // A second contact can land on a pin or outside the map.
    if (event.pointerType === "touch" && !event.isPrimary) clearDrag();
  }
  function endDrag(event: PointerEvent) {
    if (drag?.id === event.pointerId) clearDrag();
  }
  onDestroy(clearDrag);

  async function selectLocation(id: string, fromKeyboard: boolean) {
    const next = selected?.id === id ? "" : id;
    onSelect(next);
    if (!next || !fromKeyboard) return;
    await tick();
    selectedStations?.focus();
  }

  async function showAllStations() {
    onSelect("");
    await tick();
    selectedStations?.focus({ preventScroll: true });
  }

  function moveDrag(event: PointerEvent & { currentTarget: HTMLCanvasElement }) {
    if (!drag || drag.id !== event.pointerId) return;
    const dx = event.clientX - drag.x;
    const dy = event.clientY - drag.y;
    if (drag.touch && !dragging) {
      const sideways = Math.abs(dx);
      const vertical = Math.abs(dy);
      if (Math.max(sideways, vertical) < touchDragSlop) return;
      // Leave vertical gestures to native scrolling before it dispatches pointercancel.
      if (vertical >= sideways) {
        clearDrag();
        return;
      }
    }
    const { clientWidth, clientHeight } = event.currentTarget;
    if (!clientWidth || !clientHeight) return;
    dragging = true;
    changeView({
      ...drag.view,
      x: drag.view.x - dx / (clientWidth * drag.view.zoom),
      y: drag.view.y - dy / (clientHeight * drag.view.zoom),
    });
  }
</script>

<div class="radio-station-map" class:globe class:expanded>
  <div class="map-viewport" bind:clientWidth={width} style:--pin-size={`${mapPinSize}px`}>
    <canvas bind:this={canvas} width={globe ? 600 : 1200} height="600" class:can-drag={canPan} aria-hidden="true"
      onpointerdown={startDrag} onpointermove={moveDrag} onpointerup={endDrag}
      onpointercancel={endDrag} onlostpointercapture={endDrag}></canvas>
    {#if globe}
      <span class="globe-shade" aria-hidden="true" style:--radius={`${view.zoom * 50}%`}></span>
    {/if}
    {#each clusters as cluster (cluster.id)}
      {@const single = cluster.stations.length === 1 ? cluster.stations[0] : undefined}
      <button type="button" class="map-pin" class:pin-single={Boolean(single)} class:pin-active={selected?.id === cluster.id}
        aria-label={single ? `Select ${single.name} on map` : `${cluster.stations.length} stations near this location`}
        aria-pressed={selected?.id === cluster.id} aria-controls={selected?.id === cluster.id ? selectedStationsId : undefined} title={single?.name}
        style:left={`clamp(${mapPinSize / 2}px, ${cluster.x * 100}%, calc(100% - ${mapPinSize / 2}px))`}
        style:top={`clamp(${mapPinSize / 2}px, ${cluster.y * 100}%, calc(100% - ${mapPinSize / 2}px))`}
        onclick={event => void selectLocation(cluster.id, event.detail === 0)}>
        <span aria-hidden="true">{single ? "" : cluster.stations.length}</span>
      </button>
    {/each}
  </div>
  <div class="map-tools">
  <p class="map-status" role="status">
    {#if withLocation.length}{withLocation.length} of {stations.length} stations have a reported location.
    {:else if stations.length}These stations have not reported map locations.
    {:else}Search by station name, country or genre to see reported locations.{/if}
  </p>
  <div class="map-controls" role="group" aria-label="Station map controls">
    <div class="map-control-group" role="group" aria-label="Zoom">
      <button type="button" aria-label="Zoom in" disabled={view.zoom >= maxMapZoom} onclick={() => zoom(2)}>+</button>
      <button type="button" aria-label="Zoom out" disabled={view.zoom === 1} onclick={() => zoom(0.5)}>−</button>
    </div>
    {#if canPan}
      <div class="map-control-group" role="group" aria-label={projection === "globe" ? "Turn globe" : "Pan map"}>
        <button type="button" aria-label="Pan west" onclick={() => pan(-0.25, 0)}>←</button>
        <button type="button" aria-label="Pan north" onclick={() => pan(0, -0.25)}>↑</button>
        <button type="button" aria-label="Pan south" onclick={() => pan(0, 0.25)}>↓</button>
        <button type="button" aria-label="Pan east" onclick={() => pan(0.25, 0)}>→</button>
      </div>
    {/if}
    {#if canReset}
      <button type="button" onclick={() => changeView(worldView)}>Reset view</button>
    {/if}
  </div>
  </div>
  {#if listed?.length}
    {#if expanded}
      <div class="map-results-heading">
        <h3>{selected ? "At this location" : "Station results"} <span>({listed.length})</span></h3>
        {#if selected}<button type="button" onclick={showAllStations}>Show all stations</button>{/if}
      </div>
    {/if}
    <ul class="map-stations" id={selectedStationsId} aria-label={selected ? "Stations at selected location" : "Station results"} tabindex="-1" bind:this={selectedStations}>
      {#each listed as station (station.id)}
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
</div>

<style>
  .radio-station-map { min-width: 0; container: radio-map / inline-size; }
  .map-tools { display: flex; flex-wrap: wrap; justify-content: space-between; align-items: center; gap: 6px 12px; margin-block-start: 8px; }
  .map-controls, .map-control-group { display: flex; flex-wrap: wrap; gap: 4px; }
  .map-controls button, .map-stations button { min-width: 44px; min-height: 44px; padding: 4px 8px; font-size: 13px; }
  .map-viewport { position: relative; aspect-ratio: 2; width: 100%; border: 1px solid var(--line); box-sizing: border-box; border-radius: var(--preset-corner, var(--button-radius, 9px)); overflow: hidden; background: var(--map-water, #172c39); }
  .globe .map-viewport { aspect-ratio: 1; width: min(100%, 66dvh); margin-inline: auto; }
  .expanded.globe .map-viewport { width: min(100%, max(80dvh, calc(100dvh - 7rem))); }
  :global(.app-shell[data-print-palette]) .map-viewport { --radio-map-water: var(--raised); }
  /* The colours lib/radio-map-render.ts draws with, resolved by the browser from the theme's map tokens. */
  canvas { display: block; width: 100%; height: 100%; color: var(--map-land); border-color: var(--map-coast); caret-color: var(--map-water); }
  canvas.can-drag { cursor: grab; touch-action: pan-y pinch-zoom; }
  canvas.can-drag:active { cursor: grabbing; }
  .globe-shade { opacity: var(--globe-shade, 1);
    position: absolute;
    inset: 0;
    pointer-events: none;
    background: radial-gradient(ellipse var(--radius) var(--radius),
      rgb(202 234 255 / 8%), transparent 65%, rgb(3 16 27 / 22%) 94%,
      rgb(161 217 235 / 16%) 99%, rgb(196 238 250 / 38%) 99.7%, transparent 100%);
  }
  .map-pin { position: absolute; display: grid; place-items: center; width: var(--pin-size); min-width: var(--pin-size); height: var(--pin-size); min-height: var(--pin-size); padding: 0; transform: translate(-50%, -50%); border: 0; border-radius: 50%; background: transparent; }
  .map-pin span { display: grid; place-items: center; width: 24px; height: 24px; border: 2px solid var(--map-pin-ink); border-radius: 50%; background: var(--map-pin); box-shadow: 0 0 0 1px var(--map-pin-edge); color: var(--map-pin-ink); font-size: 11px; font-weight: 750; }
  .map-pin.pin-single span { width: 9px; height: 9px; }
  .map-pin.pin-active span { background: var(--map-pin-ink); color: var(--map-pin); border-color: var(--map-pin); outline: 2px solid var(--map-pin-ink); }
  .map-pin:focus-visible { outline: 2px solid var(--text); outline-offset: -4px; }
  .map-status { margin: 0; color: var(--muted); font-size: 12px; }
  .map-results-heading { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: 8px; margin-top: 14px; }
  .map-results-heading h3 { margin: 0; font-size: 14px; color: var(--text); }
  .map-results-heading span { color: var(--muted); font-weight: 400; }
  .map-results-heading button { min-height: 44px; font-size: 13px; }
  .map-stations { margin: 8px 0 0; padding: 0; list-style: none; border-top: 1px solid var(--line); }
  .expanded .map-stations { display: grid; grid-template-columns: repeat(auto-fit, minmax(min(100%, 22rem), 1fr)); column-gap: 20px; }
  .map-stations li { display: flex; justify-content: space-between; gap: 8px; align-items: center; padding: 4px 0; border-bottom: 1px solid var(--line); }
  .map-stations .open-station { display: grid; flex: 1; grid-template-columns: minmax(0, 1fr) auto; align-content: center; text-align: start; overflow-wrap: anywhere; background: transparent; min-width: 0; }
  .open-station strong, .open-station small { grid-column: 1; }
  .open-station .station-chevron { grid-column: 2; grid-row: 1 / span 2; align-self: center; margin-inline-start: 8px; color: var(--muted); font-size: 18px; }
  .map-stations .open-station:is(:hover, :focus-visible) { background: var(--button-hover, var(--raised)); }
  .open-station small { color: var(--muted); }
  @media not (any-pointer: coarse) {
    @container radio-map (min-width: 521px) {
      .map-controls button, .map-stations button, .map-results-heading button { min-width: 30px; min-height: 30px; }
    }
  }
  @media (forced-colors: active) {
    .map-pin span { background: ButtonFace; color: ButtonText; border: 2px solid ButtonText; }
    .map-pin.pin-active span { background: Highlight; border-color: Highlight; color: HighlightText; }
    .map-pin:focus-visible { outline-color: Highlight; }
  }
</style>
