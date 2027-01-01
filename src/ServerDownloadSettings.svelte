<script lang="ts">
  import { confirmDialog } from "./lib/confirm.svelte";
  import { approveDeletion } from "./lib/undo-removal.svelte";
  import SettingChoice from "./SettingChoice.svelte";
  import SettingRow from "./SettingRow.svelte";
  import { onMount } from "svelte";
  import { call } from "./lib/api";
  import type { ShareClient, ShareStatus } from "./lib/network-share";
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
    manageIncoming = false,
  }: { autoPick: boolean; onAutoPick: (value: boolean) => void; manageIncoming?: boolean } = $props();

  const availability = destinationAvailability();
  let destination = $state<DownloadDestination>(defaultDestination(availability) ?? "device");

  function choose(next: DownloadDestination) {
    destination = next;
    storeDestination(next);
  }

  let incoming = $state<ShareClient[]>([]);
  let revoking = $state(false);
  let error = $state("");

  onMount(() => {
    if (manageIncoming) {
      void call<ShareStatus>("get_network_share").then(
        ({ clients }) => { incoming = clients?.filter((client) => !client.guest && client.tier === "downloads") ?? []; },
        () => { error = "Could not load download connections."; },
      );
    }
  });

  async function revoke(id: string, name: string): Promise<void> {
    if (!await confirmDialog("It can no longer send downloads to this server. To allow it again, pair it again.", { title: `Remove access for ${name}?`, confirmLabel: "Remove", danger: true })) return;
    revoking = true;
    error = "";
    try {
      await approveDeletion({ tools: ["revoke_paired_device"], target: id }, () => call("revoke_paired_device", { deviceId: id }));
      incoming = incoming.filter((client) => client.id !== id);
    } catch {
      error = "Could not remove the download connection.";
    } finally {
      revoking = false;
    }
  }
</script>

{#if offersDestinationChoice(availability)}
  <SettingRow label="Download to" hint="Where downloads from this app go by default. You can change it for each download." infoLabel="About download destinations" info="This device saves into this app's own music folder. The server downloads on the server and adds the music to its library (and to Lidarr and Jellyfin when those are set up).">
    <SettingChoice id="download-destination-setting" label="Default download destination" value={destination} options={[{value:"device",label:"This device"},{value:"server",label:"The server"}]} onchange={value => choose(value as DownloadDestination)} />
  </SettingRow>
{/if}
<SettingRow label="Pick the source automatically" hint="Download the best matching source without asking." infoLabel="About automatic source picking" info="When on, Download chooses the best source that passes the recording match instead of opening the source picker. Turn it off to choose each source yourself.">
  <input type="checkbox" class="setting-switch" role="switch" id="auto-pick-download-source-setting" checked={autoPick} onchange={(event) => onAutoPick(event.currentTarget.checked)} />
</SettingRow>
{#each incoming as connection (connection.id)}
  <SettingRow label={connection.name} hint="Can send downloads to this server." wrap={false}>
    <button type="button" disabled={revoking} aria-label={`Remove download access for ${connection.name}`} onclick={() => void revoke(connection.id, connection.name)}>Remove</button>
  </SettingRow>
{/each}
{#if error}<p class="settings-error" role="alert">{error}</p>{/if}
