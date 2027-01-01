<script lang="ts">
  import { tick } from "svelte";
  import type { RadioStation } from "./RadioView.svelte";
  import { clusterStations, limitMapView, mapPinSize, maxMapZoom, stationPoint, worldView, type MapProjection, type MapView } from "./lib/radio-map";
  import { drawRadioGlobe, drawRadioMap } from "./lib/radio-map-render";

  let { stations, view, projection, onView, onProjection, onOpen, onPlay }: {
    stations: RadioStation[];
    view: MapView;
    projection: MapProjection;
    onProjection: (projection: MapProjection) => void;
    onView: (view: MapView) => void;
    onOpen: (station: RadioStation) => void;
    onPlay?: (station: RadioStation) => void;
  } = $props();

  let canvas = $state<HTMLCanvasElement>();
  let width = $state(0);
  let selectedId = $state("");
  let selectedStations = $state<HTMLUListElement>();
  const selectedStationsId = $props.id();
  const canPan = $derived(view.zoom > 1 || projection === "globe");
  const canReset = $derived(view.zoom !== worldView.zoom || view.x !== worldView.x || view.y !== worldView.y);
  const withLocation = $derived(stations.filter(station => stationPoint(station.location)));
  const clusters = $derived(clusterStations(withLocation, view, width, projection));
  const selected = $derived(clusters.find(cluster => cluster.stations.some(station => station.id === selectedId)));
  let drag: { id: number; x: number; y: number; view: MapView } | null = null;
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
    selectedId = "";
  }
  function zoom(factor: number) {
    const point = stationPoint(selected?.stations[0]?.location);
    changeView({ x: point?.x ?? view.x, y: point?.y ?? view.y, zoom: view.zoom * factor });
  }
  function pan(x: number, y: number) {
    changeView({ ...view, x: view.x + x / view.zoom, y: view.y + y / view.zoom });
  }
  function startDrag(event: PointerEvent) {
    if (drag || event.button !== 0 || !canPan) return;
    event.currentTarget instanceof HTMLCanvasElement && event.currentTarget.setPointerCapture?.(event.pointerId);
    drag = { id: event.pointerId, x: event.clientX, y: event.clientY, view };
  }
  function endDrag(event: PointerEvent) {
    if (drag?.id !== event.pointerId) return;
    drag = null;
    dragging = false;
  }
  async function selectLocation(id: string, fromKeyboard: boolean) {
    selectedId = selected?.stations.some(station => station.id === id) ? "" : id;
    if (!selectedId || !fromKeyboard) return;
    await tick();
    selectedStations?.focus();
  }

  function moveDrag(event: PointerEvent & { currentTarget: HTMLCanvasElement }) {
    if (!drag || drag.id !== event.pointerId) return;
    const { clientWidth, clientHeight } = event.currentTarget;
    if (!clientWidth || !clientHeight) return;
    dragging = true;
    changeView({
      ...drag.view,
      x: drag.view.x - (event.clientX - drag.x) / (clientWidth * drag.view.zoom),
      y: drag.view.y - (event.clientY - drag.y) / (clientHeight * drag.view.zoom),
    });
  }
</script>

<div class="radio-station-map">
  <div class="map-viewport" bind:clientWidth={width} style:--pin-size={`${mapPinSize}px`}>
    <canvas bind:this={canvas} width="1200" height="600" class:can-drag={canPan} aria-hidden="true"
      onpointerdown={startDrag} onpointermove={moveDrag} onpointerup={endDrag}
      onpointercancel={endDrag} onlostpointercapture={endDrag}></canvas>
    {#each clusters as cluster (cluster.id)}
      {@const single = cluster.stations.length === 1 ? cluster.stations[0] : undefined}
      <button type="button" class="map-pin" class:pin-active={selected?.id === cluster.id}
        aria-label={single ? `Select ${single.name} on map` : `${cluster.stations.length} stations near this location`}
        aria-pressed={selected?.id === cluster.id} aria-controls={selected?.id === cluster.id ? selectedStationsId : undefined} title={single?.name}
        style:left={`clamp(${mapPinSize / 2}px, ${cluster.x * 100}%, calc(100% - ${mapPinSize / 2}px))`}
        style:top={`clamp(${mapPinSize / 2}px, ${cluster.y * 100}%, calc(100% - ${mapPinSize / 2}px))`}
        onclick={event => void selectLocation(cluster.id, event.detail === 0)}>
        <span>{single ? "•" : cluster.stations.length}</span>
      </button>
    {/each}
  </div>
  <p class="map-status" role="status">
    {#if withLocation.length}{withLocation.length} of {stations.length} stations have a reported location.
    {:else if stations.length}These stations have not reported map locations.
    {:else}Search a country or station to see reported locations.{/if}
  </p>
  <div class="map-controls" role="group" aria-label="Station map controls">
    <div class="map-control-group" role="group" aria-label="Map view">
      <button type="button" aria-pressed={projection === "map"} onclick={() => { selectedId = ""; onProjection("map"); }}>Map</button>
      <button type="button" aria-pressed={projection === "globe"} onclick={() => { selectedId = ""; onProjection("globe"); }}>Globe</button>
    </div>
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
  {#if selected}
    <ul class="map-stations" id={selectedStationsId} aria-label="Stations at selected location" tabindex="-1" bind:this={selectedStations}>
      {#each selected.stations as station (station.id)}
        <li>
          <button type="button" class="open-station" onclick={() => onOpen(station)}>
            {station.name}{#if station.location?.region || station.country}<small>{[station.location?.region, station.country].filter(Boolean).join(", ")}</small>{/if}
          </button>
          {#if onPlay}<button type="button" aria-label={`Play ${station.name} from map`} onclick={() => onPlay?.(station)}>Play</button>{/if}
        </li>
      {/each}
    </ul>
  {/if}
</div>

<style>
  .map-controls, .map-control-group { display: flex; flex-wrap: wrap; gap: 6px; }
  .map-controls { margin-block-start: 8px; }
  .map-controls button { min-width: 44px; min-height: 44px; }
  .map-controls button[aria-pressed="true"] { border-color: var(--accent); color: var(--accent); }
  .map-viewport { position: relative; aspect-ratio: 2; border-radius: var(--button-radius, 9px); overflow: hidden; background: var(--radio-map-water, #172c39); }
  :global(.app-shell.light) .map-viewport { --radio-map-water: #d5e5e7; }
  :global(.app-shell[data-print-palette]) .map-viewport { --radio-map-water: var(--raised); }
  canvas { display: block; width: 100%; height: 100%; }
  canvas.can-drag { cursor: grab; touch-action: pan-y pinch-zoom; }
  canvas.can-drag:active { cursor: grabbing; }
  .map-pin { position: absolute; display: grid; place-items: center; width: var(--pin-size); height: var(--pin-size); padding: 0; transform: translate(-50%, -50%); border: none; border-radius: 50%; background: transparent; }
  .map-pin span { display: grid; place-items: center; width: 34px; height: 34px; border: 1px solid #e6f8f3; border-radius: 50%; background: #184638; color: #fff; font-weight: 700; }
  .map-pin.pin-active span { background: #e6f8f3; color: #184638; }
  .map-pin:focus-visible span { outline: 2px solid #fff; outline-offset: 2px; }
  .map-status { margin: 8px 0; color: var(--muted); font-size: 12px; }
  .map-stations { margin: 8px 0 0; padding: 0; list-style: none; }
  .map-stations li { display: flex; justify-content: space-between; gap: 8px; align-items: center; }
  .map-stations button { min-height: 44px; }
  .open-station { display: grid; text-align: start; overflow-wrap: anywhere; }
  .open-station small { color: var(--muted); }
</style>
