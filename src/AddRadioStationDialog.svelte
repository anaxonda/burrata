<script lang="ts">
  import Tabs from "./Tabs.svelte";
  import { modalDialog } from "./lib/modal-dialog";
  import { onDestroy } from "svelte";
  import { call } from "./lib/api";
  import type { RadioStation } from "./RadioView.svelte";
  import StationSearch, { type StationSearchState } from "./StationSearch.svelte";
  let {onStationsChanged, onClose, initialSearch}: {onStationsChanged: (stations: RadioStation[]) => void; onClose: () => void; initialSearch?: StationSearchState} = $props();
  let addMode = $state<"search" | "url">("search");
  let addingStationId = $state(""), stationName = $state(""), stationUrl = $state(""), saving = $state(false), error = $state("");
  let disposed = false;
  onDestroy(() => { disposed = true; });
  function stationTags(station: RadioStation, max = 3) { return (station.tags ?? "").split(/[;,]/).map(tag => tag.trim()).filter(Boolean).slice(0,max); }
  function activate(node: HTMLDialogElement) {
    const modal = modalDialog(node, onClose);
    node.querySelector<HTMLInputElement>("input")?.focus();
    return modal;
  }
  async function addSearchStation(station: RadioStation) {
    if (saving) return;
    saving = true; addingStationId = station.id; error = "";
    try { const stations = await call<RadioStation[]>("add_radio_station", {station}); onStationsChanged(stations); if (!disposed) onClose(); }
    catch (failure) { if (!disposed) error = String(failure); }
    finally { saving = false; addingStationId = ""; }
  }
  async function addCustomStation() {
    if (saving || !stationName.trim() || !stationUrl.trim()) return;
    saving = true; error = "";
    try { const stations = await call<RadioStation[]>("add_custom_radio_station", {name:stationName.trim(), url:stationUrl.trim()}); onStationsChanged(stations); if (!disposed) onClose(); }
    catch (failure) { if (!disposed) error = String(failure); }
    finally { saving = false; }
  }
</script>

<dialog class="add-radio-dialog" aria-labelledby="add-radio-title" aria-modal="true" use:activate>
  <header><h2 id="add-radio-title">Add radio station</h2><button type="button" aria-label="Close add radio station" onclick={onClose}>×</button></header>
  <Tabs class="add-tabs" label="Add station method" value={addMode} items={[{ id: "search", label: "Search" }, { id: "url", label: "Stream URL" }]} onchange={id => (addMode = id as typeof addMode)} />
      <div hidden={addMode !== "search"}><StationSearch initial={initialSearch}>{#snippet results(found)}<ul class="search-results" aria-label="Station search results">{#each found as station (station.id)}<li><div><strong>{station.name}</strong><small>{[station.country, stationTags(station, 3).join(" · "), station.codec, (station.bitrateKbps ?? station.bitrate) ? `${station.bitrateKbps ?? station.bitrate} kbps` : ""].filter(Boolean).join(" · ") || "Internet radio"}</small></div><button disabled={Boolean(addingStationId)} onclick={() => void addSearchStation(station)}>{addingStationId === station.id ? "Adding…" : "Add"}</button></li>{/each}</ul>{/snippet}</StationSearch></div>
      {#if addMode === "url"}
        <form class="station-search custom-station" onsubmit={(event) => { event.preventDefault(); void addCustomStation(); }}><label>Station name<input aria-label="Station name" bind:value={stationName} /></label><label>Stream URL<input aria-label="Stream URL" type="url" bind:value={stationUrl} placeholder="https://…" /></label><button class="primary" disabled={saving || !stationName.trim() || !stationUrl.trim()}>Add stream</button><small>Use a direct audio stream URL. HLS playlists are supported when the app can play them.</small></form>
      {/if}
      {#if error}<p role="alert" class="error">{error}</p>{/if}

</dialog>

<style>
  .add-radio-dialog{box-sizing:border-box;width:min(620px,calc(100vw - 32px));max-width:calc(100vw - 32px);max-height:calc(100svh - 32px - var(--sai-top));overflow:auto;padding:22px;border:1px solid var(--line);border-radius:var(--preset-corner, 12px);background:var(--surface);color:var(--text)}
  .add-radio-dialog::backdrop{background:#0009}header{display:flex;align-items:center;justify-content:space-between;gap:16px;margin-bottom:18px}h2{margin:0;font-size:20px}:global(.add-tabs){margin-bottom:16px}.station-search label{display:grid;gap:6px;min-width:0;color:var(--muted);font-size:12px}.station-search input{box-sizing:border-box;min-width:0;width:100%;padding:9px;border:1px solid var(--line);border-radius:var(--preset-corner, 7px);background:var(--raised);color:var(--text);font:inherit}.custom-station{display:grid;gap:14px}.custom-station>button{justify-self:start}.custom-station small{color:var(--muted);font-size:12px;line-height:1.5}.search-results{list-style:none;padding:0;margin:16px 0 0}.search-results li{display:flex;align-items:center;justify-content:space-between;gap:12px;padding:12px 0;border-top:1px solid var(--line)}.search-results li div{display:grid;gap:4px;min-width:0;overflow-wrap:anywhere}.search-results small{color:var(--muted);font-size:12px}.error{padding:12px;border:1px solid var(--danger);border-radius:var(--preset-corner, 8px);color:var(--danger)}@media(max-width:420px){.add-radio-dialog{padding:16px}}
</style>
