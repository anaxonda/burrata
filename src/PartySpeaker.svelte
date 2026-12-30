<script lang="ts">
  import PartyControls from "./PartyControls.svelte";
  import { onMount, type Snippet } from "svelte";
  import { errorText, partyTool, type PartyGuestState } from "./lib/party";
  import { PartySpeaker, type PartyRoles } from "./lib/party-speaker";
  import { transport } from "./lib/transport";
  import type { HttpTransport } from "./lib/http-transport";

  let { starter = false, onGone, trackId, beforePlay, children, guest, connected = true, fullscreen = false,
    onchange, waiting = $bindable(false), height = $bindable(0) }: {
    starter?: boolean; onGone?: () => void; trackId?: string; beforePlay?: () => void;
    children?: Snippet; guest?: PartyGuestState | null; connected?: boolean; fullscreen?: boolean;
    onchange?: () => void; waiting?: boolean; height?: number;
  } = $props();
  let sheet: PartyControls;
  export function show() { sheet.show(); }
  let roles = $state<PartyRoles>();
  let aiMatched = $state(false);
  let error = $state(false);
  let needsTap = $state(true);
  let adding = $state(false);
  let addError = $state("");
  let player: PartySpeaker;
  // The guest summary omits request names and output errors. Only the host and speaker need the full state.
  const monitor = $derived(starter || !!guest?.roles?.isHost || !!guest?.speakerAvailable);
  onMount(() => {
    player = new PartySpeaker(
      (args) => partyTool("party_control", args),
      (id, options) => (transport() as HttpTransport).signStream(id, options),
      (value, matched) => {
        if (roles?.partyId === value.partyId && value.revision < roles.revision) return;
        roles = value; aiMatched = matched; error = false;
      },
      (gone) => { if (gone) { roles = undefined; clearInterval(timer); onGone?.(); } else error = true; },
    );
    async function poll() {
      // Poll once more after losing the assignment so the player can release its stream.
      if (!monitor && !roles?.isSpeaker) return;
      await player.poll();
      needsTap = player.needsTap;
    }
    void poll();
    const timer = setInterval(poll, 1800);
    return () => { clearInterval(timer); player.destroy(); };
  });
  async function play() {
    beforePlay?.();
    await player.playHere();
    needsTap = player.needsTap;
  }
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

  const summary = $derived(starter ? roles : guest?.roles);
  const pending = $derived(!!summary?.isHost && !!(summary.pending || summary.request));
  $effect(() => { waiting = pending; });
  const request = $derived(pending ? roles?.request : null);
  let dismissed = $state<string | null>(null);
  $effect(() => { if (request !== dismissed) dismissed = null; });
  function controlsChanged(action: string, result: Pick<PartyRoles, "partyId" | "revision">) {
    if (action === "refuse" && roles?.partyId === result.partyId && roles.revision <= result.revision) {
      // Retire the old poll result even if the same person asks again before the next poll.
      roles = { ...roles, revision: result.revision, request: null, pending: false };
      dismissed = null;
    }
    onchange?.();
  }
  const requester = $derived(request && request !== dismissed && roles?.members?.find(m => m.id === request)?.name);
  const offline = $derived(!connected || (starter && !roles) || (monitor && error));
  let connecting = $state(false);
  $effect(() => {
    if (!offline) { connecting = false; return; }
    const timer = setTimeout(() => connecting = true, 2000);
    return () => clearTimeout(timer);
  });
  const playable = $derived(monitor && roles?.playback?.nowPlaying && (roles.isSpeaker || roles.output.prepare));
  const sound = $derived(playable && needsTap);
  const problem = $derived((monitor && roles?.outputError) || (summary?.speakerName === null ? "Speaker disconnected." : ""));
  const message = $derived(connecting ? "Connecting to the party…" : sound ? "Start sound on this device." :
    problem || (requester ? `${requester} wants to be host.` : ""));
  $effect(() => { height = message && !fullscreen ? 44 : 0; });
</script>

{#snippet playButton()}
  <button type="button" onclick={play}>Play party</button>
{/snippet}
{#if starter}<span hidden data-party-speaker></span>{/if}
{#if message && !fullscreen}
  <div class="party-bar party-session" role="status">
    <strong>{message}</strong>
    {#if !connecting}
      {#if sound || (problem && playable)}
        {@render playButton()}
      {:else}
        <button type="button" onclick={show}>View</button>
        {#if !problem}<button type="button" aria-label="Close" onclick={() => dismissed = request ?? null}>×</button>{/if}
      {/if}
    {/if}
  </div>
{/if}
<PartyControls bind:this={sheet} external integrated={!starter} {summary} name={guest?.partyName || guest?.settings?.hostName || roles?.settings?.hostName || "Party"} onchange={controlsChanged}>
  {@render children?.()}
  {#if starter && trackId}
    {@const id = trackId}
    <button type="button" disabled={adding} onclick={() => void add(id)}>Add to party</button>
  {/if}
  {#if playable}
    {@render playButton()}
    {#if aiMatched}<span>Matched by AI, not verified</span>{/if}
  {/if}
  {#if roles?.output.prepare}
    {@const invitation = roles}
    <button type="button" onclick={() => void player.decline(invitation)}>Not now</button>
  {/if}
  {#if offline}<span role="status">Connecting to the party…</span>{/if}
  {#if addError}<span role="alert">{addError}</span>{/if}
</PartyControls>
<style>
  .party-session { flex: none; display: flex; height: 44px; box-sizing: border-box; align-items: center; gap: .5rem; padding-inline: .75rem; background: color-mix(in srgb, var(--party) 12%, var(--base)); }
  .party-session strong { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .party-session button { flex: none; min-width: 44px; min-height: 44px; }
</style>
