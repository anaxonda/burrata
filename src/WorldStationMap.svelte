<script lang="ts">
  // Every located station at once: the shared PlaceMap with one canvas for the stations, and below
  // it those in view, most listened first. Only mounted while the map is open.
  import { onDestroy, onMount, tick } from "svelte";
  import type { RadioStation } from "./RadioView.svelte";
  import MenuIcon from "./MenuIcon.svelte";
  import PlaceMap, { type MapLayer } from "./PlaceMap.svelte";
  import { call } from "./lib/api";
  import { maxMapZoom, type MapProjection, type MapView } from "./lib/radio-map";
  import { drawGroups, groupAt, groupLevel, groupMembers, groupWorld, readWorld, visibleStations, zoomIntoGroup,
    type Group, type World, type WorldStationList } from "./lib/radio-world";

  const stationPageSize = 24;
  let { view, projection, expanded = false, saved = [], savedOnly = false, onView, onOpen, onPlay }: {
    view: MapView;
    projection: MapProjection;
    expanded?: boolean;
    saved?: readonly RadioStation[];
    savedOnly?: boolean;
    onView: (view: MapView) => void;
    onOpen: (station: RadioStation) => void;
    onPlay?: (station: RadioStation) => void;
  } = $props();

  let list = $state.raw<WorldStationList>();
  let failed = $state(false);
  let disposed = false;
  async function load() {
    failed = false;
    try {
      const found = await call<WorldStationList>("search_radio_stations", { query: "", world: true });
      if (!disposed) list = found;
    } catch {
      if (!disposed) failed = true;
    }
  }
  onMount(() => { void load(); });

  const savedIds = $derived(new Set(saved.map(station => station.id)));
  // Until the list arrives (or when it cannot), the saved stations that say where they are.
  const own = $derived.by((): WorldStationList => {
    const placed = saved.filter(station => station.id.startsWith("rb:") && station.id.length === 39 &&
      typeof station.location?.latitude === "number" && typeof station.location.longitude === "number");
    return { fetchedAt: 0, ids: placed.map(station => station.id.slice(3)).join(""),
      names: placed.map(station => station.name.replace(/\s+/g, " ")).join("\n"),
      countries: placed.map(station => (station.location!.countryCode ?? "").padEnd(2).slice(0, 2)).join(""),
      points: placed.flatMap(station => [station.location!.latitude! * 1000, station.location!.longitude! * 1000]) };
  });
  const world = $derived(readWorld(list ?? own, savedIds));
  const include = $derived.by(() => {
    const current = world;
    return savedOnly ? (index: number) => current.saved[index] === 1 : undefined;
  });
  const unplaced = $derived(list ? savedIds.size - world.saved.reduce((sum, value) => sum + value, 0) : 0);

  // Groups are worked out once per zoom step and width, never while dragging.
  const cache = $derived.by(() => { void world; void include; return new Map<string, Group[]>(); });
  function groups(level: number, width: number) {
    const key = `${level}/${Math.round(width / 40)}`;
    let found = cache.get(key);
    if (!found) cache.set(key, found = groupWorld(world, level, width, include));
    return found!;
  }
  // The other zoom steps are worked out one per task once the list is in, so no zoom waits for them.
  let preparing: ReturnType<typeof setTimeout> | undefined;
  function prepare(level = 1) {
    preparing = setTimeout(() => {
      if (!size.width) return;
      groups(level, size.width);
      if (level < maxMapZoom) prepare(level * 2);
    }, 50);
  }
  $effect(() => { void cache; if (list) prepare(); return () => clearTimeout(preparing); });

  let size = { width: 0, height: 0 };
  const layer: MapLayer = $derived.by(() => {
    const current = world;
    void include;
    return (context, at, mode, width, height) => {
      if (size.width !== width) { size = { width, height }; settle(); } else size = { width, height };
      const style = getComputedStyle(context.canvas);
      drawGroups(context, groups(groupLevel(at.zoom), width), at, mode, width, height, {
        pin: style.getPropertyValue("--map-pin") || "#3d8bfd",
        ink: style.color || "#fff",
        edge: style.getPropertyValue("--map-pin-edge") || "#000",
      });
    };
  });

  // The list follows the map only once it rests, and reads nothing from the network.
  let shown = $state.raw<number[]>([]);
  let limit = $state(stationPageSize);
  let picked = $state.raw<number[]>();
  let timer: ReturnType<typeof setTimeout> | undefined;
  onDestroy(() => { disposed = true; clearTimeout(timer); });
  function settle(wait = 0) {
    clearTimeout(timer);
    timer = setTimeout(() => {
      shown = size.width ? visibleStations(world, view, projection, size.width, size.height, include) : [];
      limit = stationPageSize;
    }, wait);
  }
  $effect(() => { void view; void projection; settle(150); });
  $effect(() => { void world; void include; picked = undefined; settle(); });

  let pickedList = $state<HTMLUListElement>();
  async function tap(x: number, y: number, width: number, height: number) {
    const level = groupLevel(view.zoom);
    const group = groupAt(groups(level, width), x, y, view, projection, width, height);
    if (!group) { picked = undefined; return; }
    const members = groupMembers(world, group, level, width, include);
    const closer = zoomIntoGroup(world, group, members, view, width);
    if (closer) { picked = undefined; onView(closer); return; }
    picked = members;
    await tick();
    pickedList?.scrollIntoView?.({ block: "nearest" });
  }

  let asking = $state("");
  let missing = $state("");
  /** One station's address and details, asked for only when it is chosen. */
  async function choose(current: World, index: number, action: (station: RadioStation) => void) {
    const id = `rb:${current.id(index)}`;
    asking = id;
    missing = "";
    try {
      const [station] = await call<RadioStation[]>("search_radio_stations", { query: "", stationId: id });
      if (disposed || asking !== id) return;
      if (!station) missing = "This station is no longer listed.";
      else action({ ...station, location: { countryCode: current.country(index) || undefined, ...current.position(index) } });
    } catch {
      if (!disposed && asking === id) missing = "Could not load this station. Try again.";
    } finally {
      if (!disposed && asking === id) asking = "";
    }
  }
  const rows = $derived(picked ?? shown.slice(0, limit));
  const count = $derived(picked?.length ?? shown.length);
  const countryNames = typeof Intl.DisplayNames === "function" ? new Intl.DisplayNames(undefined, { type: "region" }) : undefined;
  function country(code: string) {
    if (!code) return "";
    try { return countryNames?.of(code) ?? code; } catch { return code; }
  }
</script>

<div class="world-map">
  <PlaceMap places={[]} {view} {projection} {expanded} selectedId="" {layer} onPoint={tap}
    pinLabel={() => ""} groupLabel={() => ""} controlsLabel="Station map controls" onSelect={() => {}} {onView} />
  {#if failed}
    <p class="world-status" role="alert">Could not load the stations. <button type="button" onclick={() => void load()}>Retry</button></p>
  {:else if !list}
    <p class="world-status" role="status">Loading stations around the world…</p>
  {/if}
  {#if list || world.count}
    <div class="world-heading">
      <h2>{count.toLocaleString()} {count === 1 ? "station" : "stations"} {picked ? "here" : "in view"}</h2>
      {#if picked}<button type="button" onclick={() => { picked = undefined; }}>Show all in view</button>{/if}
    </div>
    {#if unplaced > 0}<p class="world-status">{unplaced} saved {unplaced === 1 ? "station has" : "stations have"} no location</p>{/if}
    {#if missing}<p class="world-status" role="alert">{missing}</p>{/if}
    <ul bind:this={pickedList} aria-label={picked ? "Stations at selected location" : "Stations in view"}>
      {#each rows as index (world.id(index))}
        <li>
          <button type="button" class="open-station" disabled={asking === `rb:${world.id(index)}`} onclick={() => void choose(world, index, onOpen)}>
            <strong>{#if world.saved[index]}<span class="saved" role="img" aria-label="Saved"><MenuIcon name="heart-fill" size="1em" /></span> {/if}{world.name(index)}</strong>
            {#if world.country(index)}<small>{country(world.country(index))}</small>{/if}
          </button>
          {#if onPlay}<button type="button" aria-label={`Play ${world.name(index)} from map`} onclick={() => void choose(world, index, onPlay)}>Play</button>{/if}
        </li>
      {/each}
    </ul>
    {#if !picked && limit < shown.length}<button type="button" onclick={() => { limit += stationPageSize; }}>Show more stations</button>{/if}
  {/if}
</div>

<style>
  .world-map { min-width: 0; }
  .world-status { margin: 6px 0 0; color: var(--muted); font-size: 12px; }
  .world-heading { display: flex; align-items: center; justify-content: space-between; gap: 8px; margin-top: 8px; }
  h2 { margin: 0; font-size: 14px; color: var(--text); }
  ul { margin: 6px 0 0; padding: 0; list-style: none; border-top: 1px solid var(--line); }
  li { display: flex; justify-content: space-between; gap: 8px; align-items: center; padding: 4px 0; border-bottom: 1px solid var(--line); }
  button { min-width: 44px; min-height: 44px; font-size: 13px; }
  .open-station { display: grid; flex: 1; min-width: 0; align-content: center; padding: 4px 8px; text-align: start; overflow-wrap: anywhere; background: transparent; }
  small { color: var(--muted); }
  .saved { color: var(--accent); }
</style>
