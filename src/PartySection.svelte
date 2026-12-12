<script lang="ts">
  import { capabilities } from "./lib/api";
  import { errorText, partyTool, type PartyHostState } from "./lib/party";
  import PartyPanel from "./PartyPanel.svelte";
  import ShareQrView from "./ShareQrView.svelte";

  /** The Party subsection of Settings → Share on network: start, QR, kiosk view, settings, end. Same on every platform. */
  let { running, intervalMs = 4000, busy = false }: { running: boolean; intervalMs?: number; busy?: boolean } = $props();

  let party = $state<PartyHostState | null>(null);
  let error = $state("");
  let qr = $state(false);
  const canHost = $derived(capabilities().guest !== true);

  async function refresh(): Promise<void> {
    try { party = await partyTool<PartyHostState>("get_party"); } catch { party = null; }
  }
  $effect(() => {
    if (!running) { party = null; return; }
    void refresh();
    const timer = setInterval(() => void refresh(), intervalMs);
    return () => clearInterval(timer);
  });

  async function start(): Promise<void> {
    error = "";
    try { await partyTool("party_start"); await refresh(); qr = true; }
    catch (failure) { error = errorText(failure, "Could not start the party."); }
  }
  async function end(): Promise<void> {
    error = "";
    try { await partyTool("party_end"); party = null; await refresh(); }
    catch (failure) { error = errorText(failure, "Could not end the party."); }
  }
</script>

{#if running && canHost}
  <div class="party-section" data-testid="party-section">
    <div class="setting-row">
      <span>Party</span>
      {#if party?.active}
        <span class="party-actions">
          <button type="button" data-testid="party-qr" onclick={() => (qr = true)}>QR</button>
          <button type="button" data-testid="party-kiosk" onclick={() => window.dispatchEvent(new CustomEvent("burrata:open-kiosk"))}>Show on a screen</button>
          <button type="button" class="party-end" data-testid="party-end" disabled={busy} onclick={() => void end()}>End party</button>
        </span>
      {:else}
        <button type="button" data-testid="party-start" disabled={busy} onclick={() => void start()}>Start a party</button>
      {/if}
    </div>
    <p class="settings-group-hint">Guests scan a QR code to search and add songs to the queue, within the limits below.</p>
    {#if party?.active}<PartyPanel {party} onchange={(next) => (party = next)} />{/if}
    {#if error}<p class="settings-error" role="alert">{error}</p>{/if}
  </div>
{/if}
{#if qr}<ShareQrView role="party" onclose={() => (qr = false)} />{/if}

<style>
  .party-actions { display: inline-flex; flex-wrap: wrap; gap: 0.4rem; justify-content: flex-end; }
  .party-section { margin-top: 0.4rem; }
</style>
