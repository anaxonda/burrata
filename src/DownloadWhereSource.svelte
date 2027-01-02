<script lang="ts">
  import { DOWNLOAD_SOURCES, type Destination, type DownloadSourceChoice } from "./lib/download-link.svelte";

  // The "Where" and "Source" choices of the Download sheet, shared by every client.
  let {
    destination = $bindable<Destination>("device"),
    source = $bindable<DownloadSourceChoice>("best"),
    serverName,
  }: { destination?: Destination; source?: DownloadSourceChoice; serverName: string } = $props();
</script>

<fieldset class="where">
  <legend>Where</legend>
  <label><input type="radio" name="download-where" value="device" bind:group={destination} /> This computer</label>
  <label><input type="radio" name="download-where" value="server" bind:group={destination} /> On {serverName}</label>
</fieldset>
<label class="source">Source
  <select aria-label="Download source" bind:value={source}>
    {#each DOWNLOAD_SOURCES as option (option.id)}<option value={option.id}>{option.label}</option>{/each}
  </select>
</label>

<style>
  fieldset { display: flex; flex-wrap: wrap; gap: 6px 16px; margin: 8px 0; padding: 8px 10px; border: 1px solid var(--line); border-radius: var(--preset-corner, 8px); }
  legend { padding: 0 4px; color: var(--muted); font-size: 11px; font-weight: 650; }
  label { display: flex; gap: 6px; align-items: center; font-size: 13px; }
  .source { display: grid; justify-items: start; gap: 4px; margin: 8px 0; color: var(--muted); }
  .source select { min-width: 9rem; width: auto; }
  fieldset input[type="radio"] { width: auto; min-height: 0; padding: 0; margin: 0; }
</style>
