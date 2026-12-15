<script lang="ts">
  import { capabilities } from "./lib/api";
  import { errorText, partyTool, type PartyHostState } from "./lib/party";
    import ShareQrView from "./ShareQrView.svelte";

  /** The Party subsection of Settings → Devices and Sharing: start, guest QR and link, show on a screen, end. Guest limits live under Advanced. Same on every platform. */
  let { running, intervalMs = 4000, busy = false, party = $bindable(null), ensureSharing }: { running: boolean; intervalMs?: number; busy?: boolean; party?: PartyHostState | null; ensureSharing?: () => Promise<boolean> } = $props();

  let error = $state("");
  let qr = $state(false);
  const canHost = $derived(capabilities().guest !== true);
  const canStart = $derived(capabilities().hostPlaybackEngine !== false);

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
    try {
      // Starting a party turns sharing on first.
      if (!running && ensureSharing && !(await ensureSharing())) return;
      await partyTool("party_start"); await refresh(); qr = true;
    }
    catch (failure) { error = errorText(failure, "Could not start the party."); }
  }
  let nameDraft = $state<string | null>(null);
  async function saveName(): Promise<void> {
    if (nameDraft === null) return;
    error = "";
    try { await partyTool("set_party_settings", { hostName: nameDraft }); nameDraft = null; await refresh(); }
    catch (failure) { error = errorText(failure, "Could not save the party name."); }
  }
  async function end(): Promise<void> {
    error = "";
    try { await partyTool("party_end"); party = null; await refresh(); }
    catch (failure) { error = errorText(failure, "Could not end the party."); }
  }
</script>

{#if (running || ensureSharing) && canHost}
  <div class="party-section" data-testid="party-section">
    <div class="setting-row">
      <span>Party</span>
      {#if party?.active}
        <span class="party-actions">
          <button type="button" class="secondary" data-testid="party-qr" onclick={() => (qr = true)}>Party QR &amp; link</button>
          <button type="button" class="secondary" data-testid="party-kiosk" onclick={() => window.dispatchEvent(new CustomEvent("burrata:open-kiosk"))}>Show party screen</button>
          <button type="button" class="party-end danger" data-testid="party-end" disabled={busy} onclick={() => void end()}>End party</button>
        </span>
      {:else if canStart}
        <button type="button" class="primary" data-testid="party-start" disabled={busy} onclick={() => void start()}>Start a party</button>
      {:else}
        <span>Start a party on a device with playback.</span>
      {/if}
    </div>
    {#if party?.settings}<div class="setting-row">
      <label for="party-host-name">Party name</label>
      <input id="party-host-name" type="text" maxlength="40" data-testid="party-host-name" placeholder={party?.partyName ?? "Your device's name"} value={nameDraft ?? party?.settings?.hostName ?? ""} oninput={(event) => (nameDraft = event.currentTarget.value)} onchange={() => void saveName()} />
    </div>{/if}
    {#if party?.settings}<p class="settings-group-hint">Shown on the party screen and the guest page, for example "Lena's party". Empty uses this device's name.</p>{/if}
    <p class="settings-group-hint">Guests queue songs. You play them.</p>
    {#if error}<p class="settings-error" role="alert">{error}</p>{/if}
  </div>
{/if}
{#if qr}<ShareQrView role="party" onclose={() => (qr = false)} />{/if}

<style>
  .party-actions { display: inline-flex; flex-wrap: wrap; gap: 0.4rem; justify-content: flex-end; }
  .party-section { margin-top: 0.4rem; }
</style>
