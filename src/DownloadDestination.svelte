<script lang="ts">
  import { destinationAvailability, hostIsThisPhone, offersDestinationChoice, serverLabel, storeDestination, type DownloadDestination } from "./lib/server-downloads";

  let {
    value = $bindable<DownloadDestination>("device"),
    legend = "Where",
    name = "download-destination",
  }: { value?: DownloadDestination; legend?: string; name?: string } = $props();

  const availability = destinationAvailability();
  // The choice is remembered for the next download.
  $effect(() => { if (offersDestinationChoice(availability)) storeDestination(value); });
</script>

{#if offersDestinationChoice(availability)}
  <fieldset class="download-destination">
    <legend>{legend}</legend>
    <label class:on={value === "device"}><input type="radio" {name} value="device" bind:group={value} /> This computer</label>
    <label class:on={value === "server"}><input type="radio" {name} value="server" bind:group={value} /> {serverLabel()}</label>
  </fieldset>
{:else if availability.server}
  <p class="download-destination-note" role="note">{hostIsThisPhone() ? "This download is saved to your library on this phone." : "This download runs on the server and is added to its library."}</p>
{/if}

<style>
  .download-destination { display: flex; flex-wrap: wrap; gap: 6px 16px; align-items: center; margin: 10px 0; padding: 8px 10px; border: 1px solid var(--line); border-radius: var(--preset-corner, 8px); }
  .download-destination legend { padding: 0 4px; color: var(--muted); font-size: 11px; font-weight: 650; }
  .download-destination label { display: flex; gap: 6px; align-items: center; min-height: 34px; padding: 0 12px; border: 1px solid var(--line); border-radius: var(--preset-corner, 99px); font-size: 13px; cursor: pointer; }
  .download-destination label.on { border-color: var(--accent); color: var(--accent); }
  .download-destination label { margin: 0; }
  .download-destination input { accent-color: var(--accent); width: auto; min-height: 0; }
  .download-destination-note { margin: 8px 0; color: var(--muted); font-size: 12px; }
</style>
