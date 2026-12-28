<script lang="ts">
  import { capabilities } from "./lib/api";
  import { sharingText, errorText, partyTool, type PartyHostState, type PartyStartWith } from "./lib/party";
  import { confirmEndParty } from "./lib/party-confirm";
  import SharingSheet from "./SharingSheet.svelte";
  import PartyControls from "./PartyControls.svelte";
  import PartyPanel from "./PartyPanel.svelte";
  import PartyHat from "./PartyHat.svelte";
  import ShareQrView from "./ShareQrView.svelte";

  /** Party actions in Settings → Devices and Sharing. */
  let { running, active = true, intervalMs = 4000, busy = false, party = $bindable(null), ensureSharing, onPermissions }: { onPermissions?: () => void; running: boolean; active?: boolean; intervalMs?: number; busy?: boolean; party?: PartyHostState | null; ensureSharing?: () => Promise<boolean> } = $props();

  let error = $state("");
  let starting = $state(false);
  let permissions = $state(false);
  let dirty = $state(false);
  let startWith = $state<PartyStartWith>("currentQueue");
  let qr = $state(false);
  const canHost = $derived(capabilities().guest !== true);
  const canStart = $derived(capabilities().hostPlaybackEngine !== false);

  async function refresh(): Promise<void> {
    try { party = await partyTool<PartyHostState>("get_party"); } catch { party = null; }
  }
  $effect(() => {
    if (!canHost) { party = null; return; }
    if (!active) return;
    void refresh();
    if (!running) return;
    const timer = setInterval(() => void refresh(), intervalMs);
    return () => clearInterval(timer);
  });

  async function start(): Promise<void> {
    if (starting) return;
    starting = true;
    error = "";
    try {
      // Starting a party turns sharing on first.
      if (!running && ensureSharing && !(await ensureSharing())) return;
      await partyTool("party_start", { startWith }); await refresh(); qr = true;
    }
    catch (failure) { error = errorText(failure, "Could not start the party."); }
    finally { starting = false; }
  }
  async function end(): Promise<void> {
    const answer = await confirmEndParty(party?.partyName);
    if (!answer) return;
    error = "";
    try { await partyTool("party_end", answer); party = null; await refresh(); }
    catch (failure) { error = errorText(failure, "Could not end the party."); }
  }
</script>

{#if (running || ensureSharing) && canHost}
  <div class="sharing-title" data-testid="party-section">
    <PartyHat /> <h3>Party</h3>
    {#if party?.active}
      <button type="button" class="secondary kiosk" data-testid="party-kiosk" aria-label="Show party screen" title="Show party screen" onclick={() => window.dispatchEvent(new CustomEvent("burrata:open-kiosk"))}>
        <svg width="18" height="18" aria-hidden="true" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7"><rect x="2" y="4" width="20" height="13" rx="2"/><path d="M12 17v4m-5 0h10"/></svg>
      </button>
      <button type="button" class="danger" data-testid="party-end" disabled={busy} onclick={() => void end()}>End party</button>
    {:else}
      <small>Off</small>
    {/if}
  </div>
  <p class="settings-group-hint">One queue, one speaker.</p>
  {#if party?.settings}
    <small class="party-summary">See what’s playing · Add to queue<br />{sharingText(party.settings.sharing)} · Play next {party.settings.allowPlayNext ? "on" : "off"} · {party.settings.skipMode === "vote" ? "Vote to skip" : party.settings.skipMode === "direct" ? "Skip without voting" : "Skipping off"}</small>
  {/if}
  <div class="sharing-actions">
    {#if party?.active}
      {#if party.roles}<PartyControls owner summary={party.roles} onchange={refresh} />{/if}
      <button type="button" class="primary" data-testid="party-qr" onclick={() => (qr = true)}>Party QR &amp; link</button>
    {:else if canStart}
      <label class="party-start-with">Start with
        <select data-testid="party-start-with" bind:value={startWith} disabled={busy || starting}>
          <option value="currentQueue">Current queue (shown to guests as Host)</option>
          <option value="empty">Empty queue</option>
        </select>
      </label>
      <button type="button" class="primary" data-testid="party-start" disabled={busy || starting} onclick={() => void start()}>Start a party</button>
    {:else}
      <span>Start a party on a device with playback.</span>
    {/if}
    <button type="button" class="secondary" aria-label="Party permissions" data-testid="party-permissions" onclick={() => onPermissions ? onPermissions() : permissions = true}>Permissions</button>
  </div>
  {#if error && !permissions}<p class="settings-error" role="alert">{error}</p>{/if}
  {#if permissions}
    <SharingSheet title="Party permissions" {dirty} onclose={() => (permissions = false)}>
      {#if party?.settings}
        <PartyPanel {party} bind:dirty onchange={(next) => (party = next)} onclose={() => (permissions = false)} />
      {:else}
        <p class="settings-group-hint">Party permissions are unavailable.</p>
      {/if}
      {#if error}<p class="settings-error" role="alert">{error}</p>{/if}
    </SharingSheet>
  {/if}
{/if}
{#if qr}<ShareQrView role="party" onclose={() => (qr = false)} />{/if}

<style>
  .sharing-title small { margin-inline-start: auto; color: var(--muted); }
  .sharing-title .kiosk { margin-inline-start: auto; padding: 0 8px; }
  .party-summary { color: var(--muted); }
</style>
