<script lang="ts">
  import { call, capabilities } from "./lib/api";
  import { indicatorLabel, indicatorState, type ShareStatus } from "./lib/network-share";
  import ShareQrView from "./ShareQrView.svelte";

  /** Poll period while the app is open. */
  let { intervalMs = 15000 }: { intervalMs?: number } = $props();

  let status = $state<ShareStatus | null>(null);
  let open = $state(false);
  let qrRole = $state<"owner" | "guest" | null>(null);
  let error = $state("");

  const mode = $derived(indicatorState(status));
  const label = $derived(indicatorLabel(status));
  const isDesktop = $derived(capabilities().tauri);
  const canInviteOwner = $derived(capabilities().guest !== true);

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

  async function stop(): Promise<void> {
    error = "";
    try {
      status = await call<ShareStatus>("set_network_share", { enabled: false });
      open = false;
    } catch (failure) {
      error = typeof failure === "string" ? failure : failure instanceof Error ? failure.message : "Could not stop sharing.";
    }
  }
</script>

{#if mode !== "off" && status}
  <div class="share-indicator" data-state={mode}>
    <button type="button" class="share-indicator-button" aria-label={label} title={label} aria-expanded={open} onclick={() => (open = !open)}>
      <svg viewBox="0 0 16 16" width="14" height="14" aria-hidden="true"><circle cx="8" cy="8" r="2" fill="currentColor"/><path d="M4 4a5.7 5.7 0 0 0 0 8M12 4a5.7 5.7 0 0 1 0 8M1.8 1.8a8.8 8.8 0 0 0 0 12.4M14.2 1.8a8.8 8.8 0 0 1 0 12.4" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linecap="round"/></svg>
      <span class="share-indicator-count">{status.connected ?? 0}</span>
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
          <button type="button" onclick={() => (qrRole = "guest")}>Show QR</button>
          {#if canInviteOwner}<button type="button" onclick={() => (qrRole = "owner")}>Pair a device</button>{/if}
        </div>
        <h4>Connected ({status.connected ?? 0})</h4>
        <ul class="share-clients">
          {#each status.clients ?? [] as client (client.id)}
            <li class:connected={client.connected}><span class="dot"></span>{client.name}<small>{client.guest ? "guest" : client.tier}</small></li>
          {:else}
            <li class="none">No devices paired yet</li>
          {/each}
        </ul>
        {#if error}<p class="share-panel-error" role="alert">{error}</p>{/if}
        {#if isDesktop}<button type="button" class="share-stop" onclick={() => void stop()}>Stop sharing</button>{/if}
      </div>
    {/if}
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
  .share-clients li { display: flex; align-items: center; gap: 0.4rem; padding: 0.1rem 0; }
  .share-clients small { margin-left: auto; opacity: 0.6; }
  .share-clients .dot { width: 7px; height: 7px; border-radius: 50%; background: #666; }
  .share-clients .connected .dot { background: var(--share-colour); }
  .share-clients .none { opacity: 0.6; }
  .share-stop { margin-top: 0.7rem; }
  .share-panel-error { color: #ff8a80; font-size: 0.8rem; }
</style>
