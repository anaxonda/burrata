<script lang="ts">
  import type { RadioStation } from "./RadioView.svelte";
  import { clusterStations, limitMapView, maxMapZoom, stationPoint, worldView, type MapProjection, type MapView } from "./lib/radio-map";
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
  const withLocation = $derived(stations.filter(station => stationPoint(station.location)));
  const clusters = $derived(clusterStations(withLocation, view, width, projection));
  const selected = $derived(clusters.find(cluster => cluster.stations.some(station => station.id === selectedId)));
  let drag: { id: number; x: number; y: number; view: MapView } | null = null;

  $effect(() => {
    const surface = canvas, current = view, mode = projection;
    if (!surface) return;
    const context = surface.getContext("2d");
    if (!context) return;
    if (mode === "map") drawRadioMap(context, current);
    else {
      const frame = requestAnimationFrame(() => drawRadioGlobe(context, current));
      return () => cancelAnimationFrame(frame);
    }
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
    if (event.button !== 0 || view.zoom === 1 && projection === "map") return;
    event.currentTarget instanceof HTMLCanvasElement && event.currentTarget.setPointerCapture?.(event.pointerId);
    drag = { id: event.pointerId, x: event.clientX, y: event.clientY, view };
  }
  function moveDrag(event: PointerEvent & { currentTarget: HTMLCanvasElement }) {
    if (!drag || drag.id !== event.pointerId) return;
    const { clientWidth, clientHeight } = event.currentTarget;
    changeView({
      ...drag.view,
      x: drag.view.x - (event.clientX - drag.x) / (clientWidth * drag.view.zoom),
      y: drag.view.y - (event.clientY - drag.y) / (clientHeight * drag.view.zoom),
    });
  }
</script>

<section class="radio-station-map" aria-label="Station map">
  <div class="map-controls" role="group" aria-label="Station map controls">
      <button type="button" aria-pressed={projection === "map"} onclick={() => { selectedId = ""; onProjection("map"); }}>Map</button>
      <button type="button" aria-pressed={projection === "globe"} onclick={() => { selectedId = ""; onProjection("globe"); }}>Globe</button>
      <button type="button" aria-label="Zoom in" disabled={view.zoom >= maxMapZoom} onclick={() => zoom(2)}>+</button>
      <button type="button" aria-label="Zoom out" disabled={view.zoom === 1} onclick={() => zoom(0.5)}>−</button>
      <button type="button" aria-label="Pan west" disabled={view.zoom === 1 && projection === "map"} onclick={() => pan(-0.25, 0)}>←</button>
      <button type="button" aria-label="Pan north" disabled={view.zoom === 1 && projection === "map"} onclick={() => pan(0, -0.25)}>↑</button>
      <button type="button" aria-label="Pan south" disabled={view.zoom === 1 && projection === "map"} onclick={() => pan(0, 0.25)}>↓</button>
      <button type="button" aria-label="Pan east" disabled={view.zoom === 1 && projection === "map"} onclick={() => pan(0.25, 0)}>→</button>
      <button type="button" onclick={() => changeView(worldView)}>Reset view</button>
    </div>
    <div class="map-viewport" bind:clientWidth={width}>
      <canvas bind:this={canvas} width="1200" height="600" class:can-drag={view.zoom > 1 || projection === "globe"} aria-hidden="true"
        onpointerdown={startDrag} onpointermove={moveDrag} onpointerup={() => drag = null} onpointercancel={() => drag = null} />
      {#each clusters as cluster (cluster.stations[0]!.id)}
        {@const single = cluster.stations.length === 1 ? cluster.stations[0] : undefined}
        <button type="button" class="map-pin" class:pin-active={selected?.id === cluster.id}
          aria-label={single ? `Select ${single.name} on map` : `${cluster.stations.length} stations near this location`}
          aria-pressed={selected?.id === cluster.id} title={single?.name}
          style:left={`clamp(17px, ${cluster.x * 100}%, calc(100% - 17px))`} style:top={`clamp(17px, ${cluster.y * 100}%, calc(100% - 17px))`}
          onclick={() => selectedId = selected?.id === cluster.id ? "" : cluster.stations[0]!.id}>
          {single ? "•" : cluster.stations.length}
        </button>
      {/each}
    </div>
    <p class="map-status" role="status">
      {#if withLocation.length}{withLocation.length} of {stations.length} stations have a reported location.
      {:else if stations.length}These stations have not reported map locations.
      {:else}Search a country or station to see reported locations.{/if}
      {#if projection === "globe"} Turn the globe to see the other hemisphere.{/if}
    </p>
    {#if selected}
      <ul class="map-stations" aria-label="Stations at selected location">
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
</section>

<style>
  .radio-station-map { margin: 14px 0; }
  .map-controls { display: flex; flex-wrap: wrap; gap: 6px; margin-bottom: 8px; }
  .map-controls button { min-width: 44px; min-height: 44px; }
  .map-controls button[aria-pressed="true"] { border-color: var(--accent); color: var(--accent); }
  .map-viewport { position: relative; aspect-ratio: 2; border-radius: 9px; overflow: hidden; background: #172c39; }
  canvas { display: block; width: 100%; height: 100%; }
  canvas.can-drag { cursor: grab; touch-action: none; }
  canvas.can-drag:active { cursor: grabbing; }
  .map-pin { position: absolute; min-width: 34px; height: 34px; padding: 0 6px; transform: translate(-50%, -50%); border: 1px solid #e6f8f3; border-radius: 999px; background: #184638; color: #fff; font-weight: 700; }
  .map-pin.pin-active { background: #e6f8f3; color: #184638; }
  .map-pin:focus-visible { z-index: 1; outline: 2px solid #fff; outline-offset: 2px; }
  .map-status { margin: 8px 0; color: var(--muted); font-size: 12px; }
  .map-stations { margin: 0; padding: 0; list-style: none; }
  .map-stations li { display: flex; justify-content: space-between; gap: 8px; align-items: center; }
  .map-stations button { min-height: 44px; }
  .open-station { display: grid; text-align: start; overflow-wrap: anywhere; }
  .open-station small { color: var(--muted); }
</style>
