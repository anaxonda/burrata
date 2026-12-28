<script lang="ts" module>
  import type { RadioStation } from "./RadioView.svelte";
  export type StationSearchState = { query: string; country: string; tag: string; /** Null until a search has answered. */ found: RadioStation[] | null };
</script>

<script lang="ts">
  /** The public station directory: its search form, then `results` with what was found. */
  import { onDestroy, untrack, type Snippet } from "svelte";
  import { call } from "./lib/api";
  let { initial, onFound, results }: {
    /** The search to show again when the page returns. */
    initial?: StationSearchState;
    onFound?: (state: StationSearchState) => void;
    results: Snippet<[RadioStation[]]>;
  } = $props();
  const kept = untrack(() => initial);
  let searchQuery = $state(kept?.query ?? ""), countryFilter = $state(kept?.country ?? ""), tagFilter = $state(kept?.tag ?? "");
  let searchResults = $state<RadioStation[]>(kept?.found ?? []), searching = $state(false), searched = $state(Boolean(kept?.found)), error = $state("");
  let disposed = false, searchRequest = 0;
  onDestroy(() => { disposed = true; searchRequest++; });
  async function searchStations() {
    const query = searchQuery.trim(), country = countryFilter.trim(), tag = tagFilter.trim();
    if (!query && !country && !tag) return;
    const request = ++searchRequest;
    searching = true; searched = false; error = "";
    try {
      const found = await call<RadioStation[]>("search_radio_stations", {query, country: country || null, tag: tag || null, limit: 20});
      if (!disposed && request === searchRequest) { searchResults = found; searched = true; onFound?.({ query, country, tag, found }); }
    } catch (failure) { if (!disposed && request === searchRequest) error = String(failure); }
    finally { if (!disposed && request === searchRequest) searching = false; }
  }
</script>

<form class="station-search" onsubmit={(event) => { event.preventDefault(); void searchStations(); }}><label>Search internet radio <span><input aria-label="Search internet radio" bind:value={searchQuery} placeholder="Station name or keyword" /><button class="primary" disabled={searching || (!searchQuery.trim() && !countryFilter.trim() && !tagFilter.trim())}>{searching ? "Searching…" : "Search"}</button></span></label><div class="radio-filters"><label>Country<input aria-label="Station country filter" bind:value={countryFilter} placeholder="Any country" /></label><label>Genre<input aria-label="Station genre filter" bind:value={tagFilter} placeholder="Any genre" /></label></div></form>
{#if searchResults.length}{@render results(searchResults)}{:else if searched && !searching}<p class="radio-empty">No matching stations yet. Try a country or genre.</p>{/if}
{#if error}<p role="alert" class="error">{error}</p>{/if}

<style>
  .station-search label{display:grid;gap:6px;min-width:0;color:var(--muted);font-size:12px}.station-search label span{display:flex;gap:8px;min-width:0}.station-search label span input{flex:1;width:0}.station-search button{flex-shrink:0}.station-search input{box-sizing:border-box;min-width:0;width:100%;padding:9px;border:1px solid var(--line);border-radius:7px;background:var(--raised);color:var(--text);font:inherit}.radio-filters{display:grid;grid-template-columns:minmax(0,1fr) minmax(0,1fr);gap:10px;margin-top:12px}.radio-empty{color:var(--muted);font-size:12px;line-height:1.5}.error{padding:12px;border:1px solid var(--danger);border-radius:8px;color:var(--danger)}@media(max-width:420px){.radio-filters{grid-template-columns:1fr}}
</style>
