<script lang="ts">
  import { capabilities } from "./lib/api";
  import { errorText, partyTool, type PartyHostState } from "./lib/party";
  import SharingSheet from "./SharingSheet.svelte";
  import PartyPanel from "./PartyPanel.svelte";
  import PartyHat from "./PartyHat.svelte";
  import ShareQrView from "./ShareQrView.svelte";

  /** Party actions in Settings → Devices and Sharing. */
  let { running, active = true, intervalMs = 4000, busy = false, party = $bindable(null), ensureSharing }: { running: boolean; active?: boolean; intervalMs?: number; busy?: boolean; party?: PartyHostState | null; ensureSharing?: () => Promise<boolean> } = $props();

  let error = $state("");
  let starting = $state(false);
  let permissions = $state(false);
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
      await partyTool("party_start"); await refresh(); qr = true;
    }
    catch (failure) { error = errorText(failure, "Could not start the party."); }
    finally { starting = false; }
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
  <p class="settings-group-hint">Guests add songs. One queue plays on this device.</p>
  {#if party?.settings}
    <small class="party-summary">{party.settings.shareLibrary ? "Online search and your library" : "Online search only"} · Play next {party.settings.allowPlayNext ? "on" : "off"} · {party.settings.skipMode === "vote" ? "Vote to skip" : party.settings.skipMode === "direct" ? "Skip without voting" : "Skipping off"}</small>
  {/if}
  <div class="sharing-actions">
    {#if party?.active}
      <button type="button" class="primary" data-testid="party-qr" onclick={() => (qr = true)}>Party QR &amp; link</button>
    {:else if canStart}
      <button type="button" class="primary" data-testid="party-start" disabled={busy || starting} onclick={() => void start()}>Start a party</button>
    {:else}
      <span>Start a party on a device with playback.</span>
    {/if}
    <button type="button" class="secondary" aria-label="Party permissions" data-testid="party-permissions" onclick={() => (permissions = true)}>Permissions</button>
  </div>
  {#if error && !permissions}<p class="settings-error" role="alert">{error}</p>{/if}
  {#if permissions}
    <SharingSheet title="Party permissions" onclose={() => { permissions = false; nameDraft = null; }}>
      {#if party?.settings}
        <PartyPanel {party} onchange={(next) => (party = next)} />
        <div class="setting-row">
          <label for="party-host-name">Party name</label>
          <input id="party-host-name" type="text" maxlength="40" data-testid="party-host-name" placeholder={party.partyName ?? "Your device's name"} value={nameDraft ?? party.settings.hostName ?? ""} oninput={(event) => (nameDraft = event.currentTarget.value)} onchange={() => void saveName()} />
        </div>
        <p class="settings-group-hint">Shown on the party screen and guest page. Leave blank to use this device’s name.</p>
      {:else if !running && ensureSharing}
        <p class="settings-group-hint">Turn on network visibility to load Party permissions. This won’t start a party.</p>
        <button type="button" class="primary" disabled={busy} onclick={async () => {
          permissions = false;
          if (await ensureSharing?.()) permissions = true;
        }}>Turn on network visibility</button>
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
