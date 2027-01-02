<script lang="ts" module>
  import type { StationLocation } from "./lib/radio-map";
  /** Anything with a position: a radio station, a country, a venue. */
  export type MapPlace = { id: string; name: string; location?: StationLocation | null };
  /** Many points drawn on one canvas instead of a pin element each. A new value redraws it. */
  export type MapLayer = (context: CanvasRenderingContext2D, view: MapView, projection: MapProjection, width: number, height: number) => void;
</script>

<script lang="ts" generics="Place extends MapPlace">
  // The one map and globe: pins and groups, gestures, wheel, keys, zoom buttons and place names.
  // It knows nothing about what the places are; the page supplies the words and lists a group.
  import { onDestroy, type Snippet } from "svelte";
  import { clusterStations, limitMapView, mapLabels, mapPinSize, maxMapZoom, stationPoint, worldView, zoomMapAt, zoomToGroup,
    type MapProjection, type MapView } from "./lib/radio-map";
  import MenuIcon from "./MenuIcon.svelte";
  import { drawRadioGlobe, drawRadioMap } from "./lib/radio-map-render";
  import { installMapGestures } from "./lib/radio-map-gestures";
  import labelData from "./lib/radio-map-labels.json";

  let { places, view, projection, expanded = false, selectedId, listId, pinLabel, groupLabel, controlsLabel, onSelect, onView, below,
    layer, onPoint }: {
    places: Place[];
    view: MapView;
    projection: MapProjection;
    expanded?: boolean;
    /** A member of the listed group, or "". */
    selectedId: string;
    /** The element `below` lists the selected group in. */
    listId?: string;
    pinLabel: (place: Place) => string;
    groupLabel: (count: number) => string;
    controlsLabel: string;
    /** A single pin, or a group that zooming cannot pull apart. "" closes the list. */
    onSelect: (id: string, fromKeyboard: boolean) => void;
    onView: (view: MapView) => void;
    below?: Snippet<[Place[] | undefined]>;
    layer?: MapLayer;
    /** A click or tap beside every pin, in CSS pixels of a picture of this size. */
    onPoint?: (x: number, y: number, width: number, height: number) => void;
  } = $props();

  let canvas = $state<HTMLCanvasElement>();
  let viewport = $state<HTMLDivElement>();
  let width = $state(0);
  let dragging = $state(false);
  const globe = $derived(projection === "globe");
  const size = $derived(width || 360);
  const height = $derived(size / (globe ? 1 : 2));
  const canPan = $derived(view.zoom > 1 || globe);
  const canReset = $derived(view.zoom !== worldView.zoom || view.x !== worldView.x || view.y !== worldView.y);
  const clusters = $derived(clusterStations(places.filter(place => stationPoint(place.location)), view, size, projection, height));
  const selected = $derived(clusters.find(cluster => cluster.stations.some(place => place.id === selectedId)));
  // Names stay clear of the corner buttons: the page's own on the left, zoom and reset on the right.
  const covered = $derived([{ x: 22, y: 22, half: 22, tall: 44 }, { x: size - 64, y: 22, half: 64, tall: 44 }]);
  const labels = $derived(dragging ? [] : mapLabels(labelData, view, projection, size, height, clusters, covered));

  $effect(() => {
    const surface = canvas, current = view, mode = projection, moving = dragging;
    if (!surface) return;
    const context = surface.getContext("2d");
    if (!context) return;
    const frame = requestAnimationFrame(() => {
      if (mode === "map") drawRadioMap(context, current, moving);
      else drawRadioGlobe(context, current, moving);
    });
    return () => cancelAnimationFrame(frame);
  });

  let points = $state<HTMLCanvasElement>();
  const ratio = Math.min(2, globalThis.devicePixelRatio || 1);
  $effect(() => {
    const surface = points, draw = layer, current = view, mode = projection, wide = size, tall = height;
    const context = surface?.getContext("2d");
    if (!context || !draw) return;
    const frame = requestAnimationFrame(() => {
      context.setTransform(ratio, 0, 0, ratio, 0, 0);
      draw(context, current, mode, wide, tall);
    });
    return () => cancelAnimationFrame(frame);
  });
  // The wheel has no "released": the map counts as moving until it has rested a moment.
  let rest: ReturnType<typeof setTimeout> | undefined;
  onDestroy(() => clearTimeout(rest));
  function point(at: { x: number; y: number }) {
    onPoint?.(at.x * size, at.y * height, size, height);
  }
  let pressed: { x: number; y: number } | undefined;

  $effect(() => {
    const surface = canvas, element = viewport, mode = projection, modal = expanded;
    if (!surface || !element) return;
    return installMapGestures(element, surface, {
      projection: mode,
      expanded: modal,
      getView: () => view,
      onView: next => onView(next),
      onMoving: moving => { dragging = moving; },
      onTapPin: id => tapPin(id, false),
      onTap: point,
    });
  });

  // The wheel zooms at the pointer. When it cannot zoom further the page scrolls as usual.
  $effect(() => {
    const element = viewport, surface = canvas;
    if (!element || !surface) return;
    const wheel = (event: WheelEvent) => {
      const rect = surface.getBoundingClientRect();
      if (!rect.width || !rect.height || !event.deltaY) return;
      const at = { x: (event.clientX - rect.left) / rect.width, y: (event.clientY - rect.top) / rect.height };
      const factor = Math.exp(-event.deltaY * (event.deltaMode === 1 ? 0.05 : 0.002));
      const next = zoomMapAt(view, view.zoom * factor, at, at, projection, rect.width / rect.height);
      if (next.zoom === view.zoom) return;
      event.preventDefault();
      clearTimeout(rest);
      dragging = true;
      rest = setTimeout(() => { dragging = false; }, 150);
      onView(next);
    };
    element.addEventListener("wheel", wheel, { passive: false });
    return () => element.removeEventListener("wheel", wheel);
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
  function keys(event: KeyboardEvent) {
    if (event.target !== event.currentTarget || event.ctrlKey || event.metaKey || event.altKey) return;
    const move: Record<string, () => void> = {
      ArrowLeft: () => pan(-0.25, 0), ArrowRight: () => pan(0.25, 0), ArrowUp: () => pan(0, -0.25), ArrowDown: () => pan(0, 0.25),
      "+": () => zoom(2), "=": () => zoom(2), "-": () => zoom(0.5), "0": () => changeView(worldView),
    };
    if (!move[event.key]) return;
    event.preventDefault();
    move[event.key]!();
  }
  function tapPin(id: string, fromKeyboard: boolean) {
    const cluster = clusters.find(item => item.id === id);
    if (!cluster) return;
    if (selected?.id === id) { onSelect("", fromKeyboard); return; }
    const closer = cluster.stations.length > 1 ? zoomToGroup(cluster.stations, view, size, projection, height) : null;
    if (closer) {
      if (selectedId) onSelect("", fromKeyboard);
      onView(closer);
    } else onSelect(id, fromKeyboard);
  }
</script>

<div class="place-map" class:globe class:expanded>
  <div class="map-frame">
    <!-- svelte-ignore a11y_no_noninteractive_tabindex, a11y_no_noninteractive_element_interactions -->
    <div class="map-viewport" role="group" aria-label="Map. Arrow keys move, plus and minus zoom." tabindex="0" onkeydown={keys}
      bind:this={viewport} bind:clientWidth={width} style:--pin-size={`${mapPinSize}px`}>
      <canvas bind:this={canvas} width={globe ? 600 : 1200} height="600" class:can-drag={canPan} aria-hidden="true"></canvas>
      {#if layer}
        <canvas class="map-points" bind:this={points} width={Math.round(size * ratio)} height={Math.round(height * ratio)} aria-hidden="true"
          onpointerdown={event => { pressed = { x: event.clientX, y: event.clientY }; }}
          onclick={event => {
            // A mouse click; touches arrive through the gestures.
            if (("pointerType" in event && event.pointerType === "touch") || !pressed || Math.hypot(event.clientX - pressed.x, event.clientY - pressed.y) > 5) return;
            const rect = event.currentTarget.getBoundingClientRect();
            if (rect.width && rect.height) point({ x: (event.clientX - rect.left) / rect.width, y: (event.clientY - rect.top) / rect.height });
          }}></canvas>
      {/if}
      {#if globe}
        <span class="globe-shade" aria-hidden="true" style:--radius={`${view.zoom * 50}%`}></span>
      {/if}
      {#each labels as label (`${label.city}:${label.name}:${label.x}`)}
        <span class="map-label" class:city={label.city} aria-hidden="true" style:left={`${label.x * 100}%`} style:top={`${label.y * 100}%`}>{label.name}</span>
      {/each}
      {#each clusters as cluster (cluster.id)}
        {@const single = cluster.stations.length === 1 ? cluster.stations[0] : undefined}
        <button type="button" class="map-pin" class:pin-single={Boolean(single)} class:pin-active={selected?.id === cluster.id}
          data-location-id={cluster.id}
          aria-label={single ? pinLabel(single) : groupLabel(cluster.stations.length)}
          aria-pressed={selected?.id === cluster.id} aria-controls={selected?.id === cluster.id ? listId : undefined} title={single?.name}
          style:left={`clamp(${mapPinSize / 2}px, ${cluster.x * 100}%, calc(100% - ${mapPinSize / 2}px))`}
          style:top={`clamp(${mapPinSize / 2}px, ${cluster.y * 100}%, calc(100% - ${mapPinSize / 2}px))`}
          onclick={event => tapPin(cluster.id, event.detail === 0)}>
          <span aria-hidden="true">{single ? "" : cluster.stations.length}</span>
        </button>
      {/each}
    </div>
    <div class="map-controls" role="group" aria-label={controlsLabel}>
      <button type="button" aria-label="Zoom in" title="Zoom in" disabled={view.zoom >= maxMapZoom} onclick={() => zoom(2)}>+</button>
      <button type="button" aria-label="Zoom out" title="Zoom out" disabled={view.zoom === 1} onclick={() => zoom(0.5)}>−</button>
      {#if canReset}<button type="button" aria-label="Reset view" title="Reset view" onclick={() => changeView(worldView)}><MenuIcon name="reset" size="1em" /></button>{/if}
    </div>
  </div>
  {#if expanded && canPan}
    <div class="map-pan" role="group" aria-label={globe ? "Turn globe" : "Pan map"}>
      <button type="button" aria-label="Pan west" onclick={() => pan(-0.25, 0)}>←</button>
      <button type="button" aria-label="Pan north" onclick={() => pan(0, -0.25)}>↑</button>
      <button type="button" aria-label="Pan south" onclick={() => pan(0, 0.25)}>↓</button>
      <button type="button" aria-label="Pan east" onclick={() => pan(0.25, 0)}>→</button>
    </div>
  {/if}
  {@render below?.(selected?.stations)}
</div>

<style>
  .place-map { min-width: 0; }
  .map-frame { position: relative; }
  .map-viewport { position: relative; aspect-ratio: 2; width: 100%; border: 1px solid var(--line); box-sizing: border-box; border-radius: var(--preset-corner, var(--button-radius, 9px)); overflow: hidden; background: var(--map-water, #172c39); touch-action: pan-y; }
  .globe .map-viewport { aspect-ratio: 1; width: min(100%, 66dvh); margin-inline: auto; }
  .expanded.globe .map-viewport { width: min(100%, max(80dvh, calc(100dvh - 7rem))); }
  .expanded .map-viewport { touch-action: none; }
  :global(.app-shell[data-print-palette]) .map-viewport { --radio-map-water: var(--raised); }
  /* The colours lib/radio-map-render.ts draws with, resolved by the browser from the theme's map tokens. */
  canvas { display: block; width: 100%; height: 100%; color: var(--map-land); border-color: var(--map-coast); caret-color: var(--map-water); }
  .map-points { position: absolute; inset: 0; color: var(--map-pin-ink); }
  canvas.can-drag, .can-drag + .map-points { cursor: grab; }
  canvas.can-drag:active { cursor: grabbing; }
  .globe-shade { opacity: var(--globe-shade, 1);
    position: absolute;
    inset: 0;
    pointer-events: none;
    background: radial-gradient(ellipse var(--radius) var(--radius),
      rgb(202 234 255 / 8%), transparent 65%, rgb(3 16 27 / 22%) 94%,
      rgb(161 217 235 / 16%) 99%, rgb(196 238 250 / 38%) 99.7%, transparent 100%);
  }
  .map-label { position: absolute; transform: translate(-50%, -50%); pointer-events: none; white-space: nowrap; color: var(--text); font-size: 11px; font-weight: 700; line-height: 1; text-shadow: 0 0 3px var(--map-water), 0 0 2px var(--map-water); }
  .map-label.city { font-size: 10px; font-weight: 500; }
  .map-pin { position: absolute; display: grid; place-items: center; width: var(--pin-size); min-width: var(--pin-size); height: var(--pin-size); min-height: var(--pin-size); padding: 0; transform: translate(-50%, -50%); border: 0; border-radius: 50%; background: transparent; }
  .map-pin span { display: grid; place-items: center; width: 24px; height: 24px; border: 2px solid var(--map-pin-ink); border-radius: 50%; background: var(--map-pin); box-shadow: 0 0 0 1px var(--map-pin-edge); color: var(--map-pin-ink); font-size: 11px; font-weight: 750; }
  .map-pin.pin-single span { width: 9px; height: 9px; }
  .map-pin.pin-active span { background: var(--map-pin-ink); color: var(--map-pin); border-color: var(--map-pin); outline: 2px solid var(--map-pin-ink); }
  .map-pin:focus-visible { outline: 2px solid var(--text); outline-offset: -4px; }
  .map-controls { position: absolute; z-index: 1; top: 4px; right: 4px; display: flex; gap: 4px; }
  .map-controls button, .map-pan button { display: grid; place-items: center; width: 36px; min-width: 36px; height: 36px; min-height: 36px; padding: 0; font-size: 17px; line-height: 1; }
  .map-controls button { background: color-mix(in srgb, var(--surface) 88%, transparent); color: var(--text); }
  .map-pan { display: flex; justify-content: center; gap: 4px; margin-block-start: 6px; }
  .map-pan button { width: 44px; min-width: 44px; height: 44px; min-height: 44px; }
  @media (forced-colors: active) {
    .map-pin span { background: ButtonFace; color: ButtonText; border: 2px solid ButtonText; }
    .map-pin.pin-active span { background: Highlight; border-color: Highlight; color: HighlightText; }
    .map-pin:focus-visible { outline-color: Highlight; }
    .map-label { color: CanvasText; text-shadow: none; }
  }
</style>
