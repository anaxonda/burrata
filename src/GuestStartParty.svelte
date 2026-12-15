<script lang="ts">
  import PartyHat from "./PartyHat.svelte";
  import type { MyPermissions } from "./lib/my-permissions";

  let { me, start }: { me: MyPermissions | null; start: () => Promise<{ active: boolean }> } = $props();
  const allowed = $derived(me?.kind === "guest" && me.permissions?.canStartParty === true);
  let busy = $state(false);
  let message = $state("");
  let failed = $state(false);

  async function startParty(): Promise<void> {
    if (!allowed || busy) return;
    busy = true;
    message = "";
    failed = false;
    try {
      if ((await start()).active !== true) throw new Error();
      message = "Party started on the host.";
    } catch {
      failed = true;
      message = "Could not start a party. Ask the host to check your access.";
    } finally {
      busy = false;
    }
  }
</script>

{#if allowed}
  <div class="guest-party-action">
    <button type="button" class="secondary" disabled={busy} onclick={() => void startParty()}><PartyHat size={20} /> {busy ? "Starting party…" : "Start a party"}</button>
    {#if message}<span role={failed ? "alert" : "status"}>{message}</span>{/if}
  </div>
{/if}

<style>
  .guest-party-action { display: flex; flex-wrap: wrap; align-items: center; gap: 0.4rem 0.8rem; padding: 0.35rem 0.7rem; }
  button { display: inline-flex; align-items: center; gap: 0.35rem; min-height: 44px; }
</style>
