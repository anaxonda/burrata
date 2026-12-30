<script lang="ts">
  import PartyControls from "./PartyControls.svelte";
  import { onMount } from "svelte";
  import { errorText, partyTool } from "./lib/party";
  import { PartySpeaker, type PartyRoles } from "./lib/party-speaker";
  import { transport } from "./lib/transport";
  import type { HttpTransport } from "./lib/http-transport";

  let { starter = false, onGone, trackId, beforePlay, panel }: { panel?: import("svelte").Snippet<[import("svelte").Snippet]>; starter?: boolean; onGone?: () => void; trackId?: string; beforePlay?: () => void } = $props();
  let roles = $state<PartyRoles>();
  let aiMatched = $state(false);
  let error = $state(false);
  let adding = $state(false);
  let addError = $state("");
  let player: PartySpeaker;
  onMount(() => {
    player = new PartySpeaker(
      (args) => partyTool("party_control", args),
      (id, options) => (transport() as HttpTransport).signStream(id, options),
      (value, matched) => { roles = value; aiMatched = matched; error = false; },
      (gone) => { if (gone) { roles = undefined; clearInterval(timer); onGone?.(); } else error = true; },
    );
    void player.poll();
    const timer = setInterval(() => void player.poll(), 1800);
    return () => { clearInterval(timer); player.destroy(); };
  });
  async function add(id: string) {
    if (adding) return;
    adding = true;
    addError = "";
    try {
      await player.add(id);
    } catch (failure) {
      addError = (failure as { code?: string } | null)?.code === "NOT_FOUND"
        ? "This song can’t be added. The server owner may not share it with the party."
        : errorText(failure, "The song could not be added. Try again.");
    } finally {
      adding = false;
    }
  }
  $effect(() => { void trackId; addError = ""; });
</script>
{#snippet controls(roles: PartyRoles)}
  {#if starter}<PartyControls summary={roles} />{/if}
  {#if starter && trackId}
    <button type="button" disabled={adding} onclick={() => void add(trackId)}>Add to party</button>
  {/if}
  {#if roles.isSpeaker && roles.playback?.nowPlaying}
    <button type="button" onclick={() => { beforePlay?.(); void player.playHere(); }}>Play party</button>
    {#if aiMatched}<span>Matched by AI, not verified</span>{/if}
  {/if}
  {#if roles.output.prepare}
    {@const invitation = roles}
    <button type="button" onclick={() => void player.decline(invitation)}>Not now</button>
  {/if}
  {#if error}<span role="status">Check the party connection and try again.</span>{/if}
{/snippet}
{#if panel}
  {#snippet buttons()}{#if roles}{@render controls(roles)}{/if}{/snippet}
  {@render panel(buttons)}
{:else if roles}
  {#if starter}
    <div class="banner" data-party-speaker data-testid="party-starter-bar">{@render controls(roles)}{#if addError}<span role="alert">{addError}</span>{/if}</div>
  {:else}{@render controls(roles)}{/if}
{/if}
<style>
  .banner { flex: none; flex-wrap: wrap; justify-content: flex-start; margin-top: 10px; }
  .banner > span { flex: 1 1 100%; }
  .banner :global(button) { min-height: 44px; }
</style>
