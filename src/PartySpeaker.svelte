<script lang="ts">
  import PartyControls from "./PartyControls.svelte";
  import { onMount } from "svelte";
  import { partyTool } from "./lib/party";
  import { PartySpeaker, type PartyRoles } from "./lib/party-speaker";
  import { transport } from "./lib/transport";
  import type { HttpTransport } from "./lib/http-transport";

  let { starter = false, trackId, beforePlay }: { starter?: boolean; trackId?: string; beforePlay?: () => void } = $props();
  let roles = $state<PartyRoles>();
  let error = $state(false);
  let player: PartySpeaker;
  onMount(() => {
    player = new PartySpeaker(
      (args) => partyTool("party_control", args),
      (id) => (transport() as HttpTransport).signStream(id),
      (value) => { roles = value; error = false; },
      () => { error = true; },
    );
    void player.poll();
    const timer = setInterval(() => void player.poll(), 1800);
    return () => { clearInterval(timer); player.destroy(); };
  });
</script>
{#if roles}
  {#if starter}<PartyControls summary={roles} />{/if}
  {#if starter && trackId}
    <button type="button" onclick={() => void player.poll(false, trackId)}>Add to party</button>
  {/if}
  {#if roles.isSpeaker && roles.playback?.nowPlaying}
    <button type="button" onclick={() => { beforePlay?.(); void player.playHere(); }}>Play party</button>
  {/if}
  {#if roles.output.prepare}
    {@const invitation = roles}
    <button type="button" onclick={() => void player.decline(invitation)}>Not now</button>
  {/if}
  {#if error}<span role="status">Check the party connection and try again.</span>{/if}
{/if}
