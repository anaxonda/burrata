<script lang="ts">
  import SettingRow from "./SettingRow.svelte";
  import {
    defaultDestination,
    destinationAvailability,
    offersDestinationChoice,
    storeDestination,
    type DownloadDestination,
  } from "./lib/server-downloads";

  let {
    autoPick,
    onAutoPick,
  }: { autoPick: boolean; onAutoPick: (value: boolean) => void } = $props();

  const availability = destinationAvailability();
  let destination = $state<DownloadDestination>(defaultDestination(availability) ?? "device");

  function choose(next: DownloadDestination) {
    destination = next;
    storeDestination(next);
  }
</script>

{#if offersDestinationChoice(availability)}
  <SettingRow label="Download to" hint="Where downloads from this app go by default. You can change it for each download." infoLabel="About download destinations" info="This device saves into this app's own music folder. The server downloads on the server and adds the music to its library (and to Lidarr and Jellyfin when those are set up).">
    <select id="download-destination-setting" aria-label="Default download destination" value={destination} onchange={(event) => choose(event.currentTarget.value as DownloadDestination)}>
      <option value="device">This device</option>
      <option value="server">The server</option>
    </select>
  </SettingRow>
{/if}
<SettingRow label="Pick the source automatically" hint="Download the best matching source without asking." infoLabel="About automatic source picking" info="When on, Download chooses the best source that passes the recording match instead of opening the source picker. Turn it off to choose each source yourself.">
  <input type="checkbox" class="setting-switch" id="auto-pick-download-source-setting" checked={autoPick} onchange={(event) => onAutoPick(event.currentTarget.checked)} />
</SettingRow>
