<script lang="ts">
  // The chosen-playlists control of guest permissions: one summary row, and a searchable list in a sheet. A library can
  // hold hundreds of playlists, so none of them is drawn in the permissions sheet itself.
  import SharingSheet from "./SharingSheet.svelte";
  import ListHeader from "./ListHeader.svelte";
  import { matchesListFilter } from "./lib/list-filter";

  let { stations = false, label, verb, playlists, loaded, loadError, onRetry, selected, onToggle }: {
    /** The permission this list belongs to, e.g. "Share playlists". */
    stations?: boolean; label: string;
    /** "shared" or "editable": completes "3 of 120 …". */
    verb: string;
    playlists: { id: string; name: string; shareable?: boolean }[];
    /** False until the playlists have been read: unknown ids are then not yet "missing". */
    loaded: boolean;
    loadError?: string; onRetry?: () => void;
    selected: string[];
    /** Add or remove one id. Nothing else changes the selection. */
    onToggle: (id: string) => void;
  } = $props();

  const noun = $derived(stations ? "station" : "playlist");
  let open = $state(false);
  let query = $state("");
  const picked = $derived(new Set(selected));
  const byId = $derived(new Map(playlists.map((list) => [list.id, list])));
  const chosen = $derived(selected.map((id) => byId.get(id) ?? {
    id, name: stations ? (loaded ? "Unavailable station" : "Station") : loaded ? "Deleted playlist" : "Playlist",
  }));
  const shown = $derived(playlists.filter((list) => matchesListFilter(query, list.name)));
  const available = $derived(playlists.filter((list) => list.shareable !== false));
  const summary = $derived(!loaded ? `${selected.length} ${verb}` : `${available.filter((list) => picked.has(list.id)).length} of ${available.length} ${verb}`);
</script>

<div class="playlist-reach">
  <span class="playlist-reach-text">
    <span class="playlist-reach-count">{summary}</span>
    {#if chosen.length}<small>{chosen.map((list) => list.name).join(", ")}</small>{/if}
  </span>
  <button type="button" class="secondary" aria-haspopup="dialog" aria-label={`Choose ${noun}s: ${label}`} onclick={() => { query = ""; open = true; }}>Choose</button>
</div>
{#if open}
  <SharingSheet title={label} onclose={() => (open = false)}>
    <div class="playlist-picker" data-testid="playlist-picker">
      <p class="playlist-picker-count" role="status">{summary}</p>
      {#if chosen.length}
        <ul class="playlist-chosen" aria-label={`Chosen ${noun}s`}>
          {#each chosen as list (list.id)}
            <li><button type="button" aria-label={`Remove ${list.name}`} onclick={() => onToggle(list.id)}><span>{list.name}</span><span aria-hidden="true">✕</span></button></li>
          {/each}
        </ul>
      {/if}
      {#if playlists.length}
        <ListHeader bind:value={query} listName={noun + "s"} {noun} resultCount={shown.length} totalCount={playlists.length} />
        <div class="playlist-options">
          {#each shown as list (list.id)}
            <label><input type="checkbox" checked={picked.has(list.id)} disabled={list.shareable === false && !picked.has(list.id)}
                onchange={() => onToggle(list.id)} />
              <span>{list.name}{#if list.shareable === false}<small> · Unavailable to guests</small>{:else if stations && list.shareable === undefined}<small> · Guest availability unverified</small>{/if}</span></label>
          {:else}
            <p class="settings-group-hint">No {noun}s match.</p>
          {/each}
        </div>
      {:else if loadError}
        <p class="settings-group-hint" role="status">{loadError}</p>
        {#if onRetry}<button type="button" class="secondary" onclick={onRetry}>Try again</button>{/if}
      {:else}
        <p class="settings-group-hint">{loaded ? `No ${noun}s yet.` : `Loading ${noun}s…`}</p>
      {/if}
    </div>
    {#snippet footer()}<button type="button" class="primary" onclick={() => (open = false)}>Done</button>{/snippet}
  </SharingSheet>
{/if}

<style>
  .playlist-reach { display: flex; align-items: center; justify-content: space-between; gap: 0.6rem; margin-bottom: 0.35rem; padding: 0.4rem 0.7rem; min-height: 44px; font-size: 0.85rem; }
  .playlist-reach-text { display: grid; min-width: 0; }
  .playlist-reach small { color: var(--muted); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .playlist-reach button { flex: none; }
  .playlist-picker { display: grid; grid-template-columns: minmax(0, 1fr); gap: 0.6rem; min-width: 0; }
  .playlist-picker :global(.list-header.list-header) { position: static; }
  .playlist-picker p { margin: 0; }
  .playlist-picker-count { font-weight: 600; font-size: 0.85rem; }
  .playlist-chosen { display: flex; flex-wrap: wrap; gap: 0.35rem; list-style: none; margin: 0; padding: 0; max-height: min(9.5rem, 20dvh); min-height: 0; overflow-y: auto; }
  .playlist-chosen li { min-width: 0; max-width: 100%; }
  .playlist-chosen button { display: flex; align-items: center; gap: 0.4rem; max-width: 100%; font-size: 0.8rem; }
  .playlist-chosen button span:first-child { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .playlist-options { display: grid; grid-template-columns: minmax(0, 1fr); grid-auto-rows: max-content; align-content: start; height: clamp(8rem, calc(100dvh - 26rem), 20rem); overflow-y: auto; }
  .playlist-options label { display: flex; align-items: center; gap: 0.6rem; min-height: 44px; margin: 0; padding-inline: 0.2rem; font-size: 0.85rem; cursor: pointer; }
  .playlist-options input { flex: none; accent-color: var(--accent); }
  .playlist-options span { min-width: 0; overflow-wrap: anywhere; }
</style>
