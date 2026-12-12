<script lang="ts">
  import { call, capabilities } from "./lib/api";
  import { indicatorLabel, indicatorState, type ShareStatus } from "./lib/network-share";
  import { errorText, partyTool, type PartyHostState } from "./lib/party";
  import PartyPanel from "./PartyPanel.svelte";
  import ShareQrView from "./ShareQrView.svelte";

  /** Poll period while the app is open. */
  let { intervalMs = 15000, onMode }: { intervalMs?: number; onMode?: (mode: ReturnType<typeof indicatorState>) => void } = $props();

  let status = $state<ShareStatus | null>(null);
  let open = $state(false);
  let qrRole = $state<"owner" | "guest" | "party" | null>(null);
  let error = $state("");
  let party = $state<PartyHostState | null>(null);
  let toasts = $state<{ id: number; text: string }[]>([]);
  let lastSeq: number | null = null;

  const mode = $derived(indicatorState(status));
  $effect(() => onMode?.(mode));
  export function showSharing(start = false) {
    open = true;
    if (start && mode === "sharing") void startParty();
  }
  const label = $derived(indicatorLabel(status));
  const isDesktop = $derived(capabilities().tauri);
  const canInviteOwner = $derived(capabilities().guest !== true);
  const connectedCount = $derived(mode === "party" && party?.active ? party.connected ?? 0 : status?.connected ?? 0);

  async function refresh(): Promise<void> {
    if (capabilities().guest) return;
    try {
      status = await call<ShareStatus>("get_network_share");
    } catch {
      status = null;
    }
  }
  $effect(() => {
    void refresh();
    const timer = setInterval(() => void refresh(), intervalMs);
    return () => clearInterval(timer);
  });
  $effect(() => {
    if (open) void refresh();
  });

  /** While a party runs: poll it, and toast the host when a guest adds a track. */
  async function refreshParty(): Promise<void> {
    try {
      const next = await partyTool<PartyHostState>("get_party");
      party = next;
      const adds = next.recentAdds ?? [];
      if (lastSeq === null) {
        lastSeq = adds.reduce((top, add) => Math.max(top, add.seq), 0);
        return;
      }
      for (const add of adds.filter((a) => a.seq > (lastSeq ?? 0))) {
        const id = add.seq;
        toasts = [...toasts, { id, text: `${add.name} added ${add.title}` }];
        setTimeout(() => (toasts = toasts.filter((t) => t.id !== id)), 5000);
      }
      lastSeq = adds.reduce((top, add) => Math.max(top, add.seq), lastSeq ?? 0);
    } catch {
      party = null;
    }
  }
  $effect(() => {
    if (mode !== "party") {
      party = null;
      lastSeq = null;
      return;
    }
    void refreshParty();
    const timer = setInterval(() => void refreshParty(), Math.min(intervalMs, 4000));
    return () => clearInterval(timer);
  });

  async function startParty(): Promise<void> {
    error = "";
    try {
      await partyTool("party_start");
      await refresh();
      qrRole = "party";
    } catch (failure) {
      error = errorText(failure, "Could not start the party.");
    }
  }

  async function endParty(): Promise<void> {
    error = "";
    try {
      await partyTool("party_end");
      party = null;
      await refresh();
    } catch (failure) {
      error = errorText(failure, "Could not end the party.");
    }
  }

  async function stop(): Promise<void> {
    error = "";
    try {
      status = await call<ShareStatus>("set_network_share", { enabled: false });
      open = false;
    } catch (failure) {
      error = typeof failure === "string" ? failure : failure instanceof Error ? failure.message : "Could not stop sharing.";
      await refresh();
    }
  }
</script>

{#if isDesktop && status?.offSavePending}
  <button type="button" title="Sharing is stopped but may restart when Burrata opens" onclick={() => void stop()}>Retry saving Off</button>
{:else if mode !== "off" && status}
  <div class="share-indicator" data-state={mode}>
    <button type="button" class="share-indicator-button" aria-label={label} title={label} aria-expanded={open} onclick={() => (open = !open)}>
      <svg viewBox="0 0 16 16" width="14" height="14" aria-hidden="true"><circle cx="8" cy="8" r="2" fill="currentColor"/><path d="M4 4a5.7 5.7 0 0 0 0 8M12 4a5.7 5.7 0 0 1 0 8M1.8 1.8a8.8 8.8 0 0 0 0 12.4M14.2 1.8a8.8 8.8 0 0 1 0 12.4" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linecap="round"/></svg>
      <span class="share-indicator-count">{connectedCount}</span>
    </button>
    {#if open}
      <div class="share-panel" role="dialog" aria-label="Network sharing">
        <h3>{mode === "party" ? "Party mode on" : "Sharing on network"}</h3>
        <dl>
          <dt>Address</dt><dd data-testid="share-address">{status.url ?? "-"}</dd>
          <dt>Fingerprint</dt><dd class="share-fingerprint" data-testid="share-fingerprint">{status.fingerprint ?? "-"}</dd>
          {#if status.tls?.message}<dt>Certificate</dt><dd>{status.tls.message}</dd>{/if}
        </dl>
        <div class="share-panel-actions">
          {#if mode === "party"}
            <button type="button" data-testid="party-qr" onclick={() => (qrRole = "party")}>Party QR</button>
            {#if canInviteOwner}<button type="button" data-testid="party-kiosk" onclick={() => { location.hash = "kiosk"; open = false; }}>Kiosk view</button>{/if}
          {:else}
            <button type="button" onclick={() => (qrRole = "guest")}>Show QR</button>
            {#if canInviteOwner}<button type="button" onclick={() => (qrRole = "owner")}>Pair a device</button>{/if}
            {#if canInviteOwner}<button type="button" data-testid="party-start" onclick={() => void startParty()}>Start a party</button>{/if}
          {/if}
        </div>
        {#if mode === "party"}
          {#if party?.active}<PartyPanel {party} onchange={(next) => (party = next)} />{/if}
          {#if canInviteOwner}<button type="button" class="party-end" data-testid="party-end" onclick={() => void endParty()}>End party</button>{/if}
        {:else}
          <h4>Connected ({status.connected ?? 0})</h4>
          <ul class="share-clients">
            {#each status.clients ?? [] as client (client.id)}
              <li class:connected={client.connected}><span class="dot"></span><span class="client-name">{client.name}</span><small>{client.guest ? "guest" : client.tier}</small></li>
            {:else}
              <li class="none">No devices paired yet</li>
            {/each}
          </ul>
        {/if}
        {#if error}<p class="share-panel-error" role="alert">{error}</p>{/if}
        {#if isDesktop}<button type="button" class="share-stop" onclick={() => void stop()}>Stop sharing</button>{/if}
      </div>
    {/if}
  </div>
{/if}
{#if toasts.length}
  <div class="party-toasts" role="status" aria-live="polite" data-testid="party-toasts">
    {#each toasts as toast (toast.id)}<div class="party-toast">{toast.text}</div>{/each}
  </div>
{/if}
{#if qrRole}<ShareQrView role={qrRole} onclose={() => (qrRole = null)} />{/if}

<style>
  .share-indicator { position: relative; display: inline-flex; --share-colour: var(--accent, #b8ec8c); }
  .share-indicator[data-state="party"] { --share-colour: #e879f9; }
  .share-indicator-button { display: inline-flex; align-items: center; gap: 0.25rem; padding: 0.15rem 0.45rem; border-radius: 999px; background: transparent; color: var(--share-colour); border: 1px solid color-mix(in srgb, var(--share-colour) 50%, transparent); font-size: 0.75rem; opacity: 0.85; }
  .share-indicator-button:hover { opacity: 1; }
  .share-panel { position: absolute; top: calc(100% + 0.4rem); right: 0; z-index: 200; width: 22rem; max-width: 90vw; padding: 0.9rem; border-radius: 10px; background: var(--panel, #1c1c1c); color: var(--text, #eee); border: 1px solid var(--border, #333); box-shadow: 0 8px 28px rgba(0,0,0,.45); text-align: left; }
  .share-panel h3 { margin: 0 0 0.5rem; color: var(--share-colour); font-size: 0.95rem; }
  .share-panel h4 { margin: 0.7rem 0 0.3rem; font-size: 0.8rem; }
  dl { display: grid; grid-template-columns: auto 1fr; gap: 0.2rem 0.6rem; margin: 0; font-size: 0.8rem; }
  dt { opacity: 0.65; }
  dd { margin: 0; word-break: break-all; }
  .share-fingerprint { font-family: monospace; font-size: 0.7rem; }
  .share-panel-actions { display: flex; gap: 0.4rem; margin-top: 0.6rem; }
  .share-clients { list-style: none; margin: 0; padding: 0; max-height: 9rem; overflow: auto; font-size: 0.8rem; }
  .share-clients li { display: grid; grid-template-columns: 7px minmax(0, 1fr) auto; align-items: center; column-gap: 0.5rem; padding: 0.25rem 0; margin: 0; }
  .share-clients .client-name { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .share-clients small { justify-self: end; opacity: 0.6; }
  .share-clients .dot { width: 7px; height: 7px; border-radius: 50%; background: #666; }
  .share-clients .connected .dot { background: var(--share-colour); }
  .share-clients .none { opacity: 0.6; grid-template-columns: 1fr; }
  @media (max-width: 699px), (pointer: coarse) and (max-height: 500px) {
    .share-indicator { position: static; }
    .share-panel { position: fixed; top: calc(env(safe-area-inset-top, 0px) + 64px); left: 8px; right: 8px; width: auto; max-width: none; max-height: calc(100dvh - 140px); overflow-y: auto; box-sizing: border-box; }
  }
  .share-stop { margin-top: 0.7rem; }
  .share-panel-error { color: #ff8a80; font-size: 0.8rem; }
  .party-end { margin-top: 0.7rem; }
  .party-toasts { position: fixed; right: 1rem; bottom: 1rem; z-index: 300; display: grid; gap: 0.4rem; }
  .party-toast { padding: 0.5rem 0.8rem; border-radius: 8px; background: var(--panel, #1c1c1c); color: var(--text, #eee); border: 1px solid #e879f9; font-size: 0.85rem; box-shadow: 0 6px 20px rgba(0,0,0,.4); }
</style>
