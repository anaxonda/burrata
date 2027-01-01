<script lang="ts">
  import type { RadioStation } from "./RadioView.svelte";
  import { clusterStations, limitMapView, mapPosition, maxMapZoom, stationPoint, worldView, type MapView } from "./lib/radio-map";
  import land from "./lib/radio-map-land.json";

  let { stations, view, onView, onOpen, onPlay }: {
    stations: RadioStation[];
    view: MapView;
    onView: (view: MapView) => void;
    onOpen: (station: RadioStation) => void;
    onPlay: (station: RadioStation) => void;
  } = $props();

  let canvas = $state<HTMLCanvasElement>();
  let width = $state(0);
  let selectedId = $state("");
  const withLocation = $derived(stations.filter(station => stationPoint(station.location)));
  const clusters = $derived(clusterStations(withLocation, view, width));
  const selected = $derived(clusters.find(cluster => cluster.stations.some(station => station.id === selectedId)));
  let drag: { id: number; x: number; y: number; view: MapView } | null = null;

  $effect(() => {
    const surface = canvas, current = view;
    if (!surface) return;
    const context = surface.getContext("2d");
    if (!context) return;
    const { width, height } = surface;
    context.clearRect(0, 0, width, height);
    context.fillStyle = "#547263";
    context.strokeStyle = "#759183";
    context.lineWidth = 0.75;
    context.beginPath();
    for (const polygon of land) {
      for (const ring of polygon) {
        for (let i = 0; i < ring.length; i += 2) {
          const { x, y } = mapPosition({ x: ring[i]! / 3600, y: ring[i + 1]! / 1800 }, current);
          if (i) context.lineTo(x * width, y * height);
          else context.moveTo(x * width, y * height);
        }
        context.closePath();
      }
    }
    context.fill("evenodd");
    context.stroke();
  });

  function changeView(next: MapView) {
    onView(limitMapView(next));
    selectedId = "";
  }
  function zoom(factor: number) {
    const anchor = selected ?? { x: 0.5, y: 0.5 };
    changeView({ x: view.x + (anchor.x - 0.5) / view.zoom, y: view.y + (anchor.y - 0.5) / view.zoom, zoom: view.zoom * factor });
  }
  function pan(x: number, y: number) {
    changeView({ ...view, x: view.x + x / view.zoom, y: view.y + y / view.zoom });
  }
  function startDrag(event: PointerEvent) {
    if (event.button !== 0 || view.zoom === 1) return;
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
  {#if withLocation.length}
    <div class="map-controls" role="group" aria-label="Station map controls">
      <button type="button" aria-label="Zoom in" disabled={view.zoom >= maxMapZoom} onclick={() => zoom(2)}>+</button>
      <button type="button" aria-label="Zoom out" disabled={view.zoom === 1} onclick={() => zoom(0.5)}>−</button>
      <button type="button" aria-label="Pan west" disabled={view.zoom === 1} onclick={() => pan(-0.25, 0)}>←</button>
      <button type="button" aria-label="Pan north" disabled={view.zoom === 1} onclick={() => pan(0, -0.25)}>↑</button>
      <button type="button" aria-label="Pan south" disabled={view.zoom === 1} onclick={() => pan(0, 0.25)}>↓</button>
      <button type="button" aria-label="Pan east" disabled={view.zoom === 1} onclick={() => pan(0.25, 0)}>→</button>
      <button type="button" disabled={view.zoom === 1} onclick={() => changeView(worldView)}>Reset map</button>
    </div>
    <div class="map-viewport" bind:clientWidth={width}>
      <canvas bind:this={canvas} width="1200" height="600" class:can-drag={view.zoom > 1} aria-hidden="true"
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
    <p class="map-status" role="status">{withLocation.length} of {stations.length} stations have a reported location.</p>
    {#if selected}
      <ul class="map-stations" aria-label="Stations at selected location">
        {#each selected.stations as station (station.id)}
          <li>
            <button type="button" class="open-station" onclick={() => onOpen(station)}>
              {station.name}{#if station.location?.region || station.country}<small>{[station.location?.region, station.country].filter(Boolean).join(", ")}</small>{/if}
            </button>
            <button type="button" aria-label={`Play ${station.name} from map`} onclick={() => onPlay(station)}>Play</button>
          </li>
        {/each}
      </ul>
    {/if}
  {:else}
    <p class="map-status" role="status">{stations.length ? "These stations have not reported map locations." : "Search a country or station to see reported locations."}</p>
  {/if}
</section>

<style>
  .radio-station-map { margin: 14px 0; }
  .map-controls { display: flex; flex-wrap: wrap; gap: 6px; margin-bottom: 8px; }
  .map-controls button { min-width: 44px; min-height: 44px; }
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
