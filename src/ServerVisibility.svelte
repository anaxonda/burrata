<script lang="ts">
  import { copyText } from "./lib/copy-text";
  import type { Snippet } from "svelte";
  import { call } from "./lib/api";

  /** Owner HTTPS visibility and the separate LAN Party listener. */
  type Visibility = {
    visibleOn: { tailscale: boolean; localNetwork: boolean };
    guestHttp: { enabled: boolean; port: number; allowOrdinaryGuests?: boolean };
    available: { tailscale: string | null; localNetwork: string | null };
    running: { localNetwork: boolean; tailscale: boolean; guestHttp: string | null; ordinaryLanGuests?: boolean };
    canRestart: boolean;
    note?: string;
    localNetworkHint?: string;
    restarting?: boolean;
    warnings?: string[];
  };
  let { name = "", editable = true, fallback, advanced, onchanged }: { name?: string; editable?: boolean; fallback?: Snippet; advanced?: Snippet<[boolean]>; onchanged?: () => void } = $props();

  let vis = $state<Visibility | null>(null);
  let busy = $state(false);
  let error = $state("");
  let notice = $state("");
  let confirming = $state<Change | null>(null);
  /** The address guests type: with `#guest` once ordinary LAN guests are allowed (Party links carry their own code). */
  const guestLink = $derived(vis?.running.guestHttp ? `http://${vis.running.guestHttp}${vis.guestHttp.allowOrdinaryGuests ? "/#guest" : ""}` : "");
  async function copyGuestLink() {
    try { await copyText(guestLink); notice = "Guest link copied."; } catch { error = "Could not copy the link."; }
  }

  async function load(): Promise<void> {
    try { vis = await call<Visibility>("get_server_visibility"); } catch { vis = null; }
  }
  $effect(() => { void load(); });

  type Change = Partial<{ tailscale: boolean; localNetwork: boolean; guestHttp: boolean; ordinaryLanGuests: boolean; acknowledged: boolean }>;
  let pending = $state<Change | null>(null);

  // The save response describes the old listeners. Verify only the requested
  // switches, allowing for a temporarily unreachable daemon during restart.
  $effect(() => {
    const change = pending;
    if (!change) return;
    const delays = [2500, 2500, 5000, 8000, 12000];
    let attempt = 0;
    let stopped = false;
    let timer = setTimeout(check, delays[attempt]);
    async function check() {
      try {
        const current = await call<Visibility>("get_server_visibility");
        if (stopped) return;
        vis = current;
        if ((change?.localNetwork === undefined || current.running.localNetwork === change.localNetwork)
          && (change?.tailscale === undefined || current.running.tailscale === change.tailscale)
          && (change?.guestHttp === undefined || Boolean(current.running.guestHttp) === change.guestHttp)
          && (change?.ordinaryLanGuests === undefined || current.running.ordinaryLanGuests === change.ordinaryLanGuests)) {
          pending = null;
          notice = "Server reconnected. " + (current.warnings ?? []).join(". ");
          onchanged?.();
          return;
        }
      } catch { /* Expected while the service restarts. */ }
      if (stopped) return;
      if (++attempt < delays.length) timer = setTimeout(check, delays[attempt]);
      else {
        pending = null;
        notice = "";
        error = "Saved, but the network change could not be confirmed. Check the server and reload this page.";
      }
    }
    return () => { stopped = true; clearTimeout(timer); };
  });

  async function apply(change: Change): Promise<void> {
    busy = true;
    confirming = null;
    error = "";
    notice = "";
    try {
      const result = await call<Visibility>("set_server_visibility", change);
      vis = result;
      if (result.restarting) pending = change;
      else onchanged?.();
      notice = result.restarting
        ? "Saved. The server is restarting. This page will reconnect."
        : (result.note ?? "Saved.");
      if (result.warnings?.length) notice += ` ${result.warnings.join(". ")}.`;
    } catch (failure) {
      const message = failure instanceof Error ? failure.message : "That did not work.";
      // A computer or phone asks once before it is visible to anyone: show the confirmation, then retry.
      if (!change.acknowledged && /acknowledged/i.test(message)) {
        confirming = change;
        return;
      }
      error = message;
    } finally {
      busy = false;
    }
  }
  function toggle(input: HTMLInputElement, key: "tailscale" | "localNetwork" | "guestHttp"): void {
    const on = input.checked;
    // Display the saved state until the server confirms the change.
    input.checked = !on;
    if (key === "localNetwork") {
      if (on) confirming = { localNetwork: true };
      else void apply({ localNetwork: false });
    } else {
      void apply({ [key]: on });
    }
  }
</script>

{#if vis}
  <div class="server-visibility" data-testid="server-visibility">
    <p class="settings-group-hint visibility-options">
      <span>{#if name}<strong>{name}</strong>{" · "}{/if}Visible on:</span>
      <label class="visibility-option"><input type="checkbox" checked={vis.visibleOn.tailscale} disabled={!editable || busy || !!pending || (!vis.available.tailscale && !vis.visibleOn.tailscale)} onchange={(event) => toggle(event.currentTarget, "tailscale")} /> <span>Tailscale</span></label>
      <label class="visibility-option"><input type="checkbox" checked={vis.visibleOn.localNetwork} disabled={!editable || busy || !!pending || (!vis.available.localNetwork && !vis.visibleOn.localNetwork)} onchange={(event) => toggle(event.currentTarget, "localNetwork")} aria-label="Local network" /> <span>Local network <span aria-hidden="true">· {vis.running.localNetwork ? "On" : "Off"}</span></span></label>
    </p>
    {#if !vis.available.localNetwork && vis.localNetworkHint}
      <p class="settings-group-hint">{vis.localNetworkHint}</p>
    {/if}
    {#if !editable}<p class="settings-group-hint">This device can view network settings. Changes require management access on the server.</p>{/if}
    {#if confirming}
      <div class="settings-confirm" role="alertdialog" aria-label="Confirm visibility">
        <p>{#if confirming.ordinaryLanGuests}Only enable this on a trusted local network. Guest traffic is unencrypted. Owner access still uses HTTPS.{:else}{#if confirming.localNetwork}Everyone on this local network can reach the sign-in page for {name || "this server"}.{:else if confirming.guestHttp}People on this local network can reach the Party guest page for {name || "this server"}.{:else}People on the selected network can reach the sign-in page for {name || "this server"}.{/if} Access still requires pairing or an invitation.{/if}</p>
        {#if vis.canRestart && confirming.localNetwork}<p>The server may restart. This page will reconnect.</p>{/if}
        <button type="button" class="primary" disabled={busy} onclick={() => void apply({ ...confirming, acknowledged: true })}>Turn on</button>
        <button type="button" class="secondary" onclick={() => (confirming = null)}>Cancel</button>
      </div>
    {/if}
    {#if !vis.canRestart}<p class="settings-group-hint">This server is not run by a service manager, so it cannot restart itself: restart it after a change.</p>{/if}
    {#if notice}<p class="settings-group-hint" role="status">{notice}</p>{/if}
    {#if error}<p class="settings-error" role="alert">{error}</p>{/if}
  </div>
{:else}
  {@render fallback?.()}
{/if}

<details class="network-share-advanced" data-testid="share-advanced">
  <summary>Advanced</summary>
  {#if vis}
    <p class="settings-group-hint visibility-options">
      <label class="visibility-option">
        <input type="checkbox" aria-label="LAN Party guest page" checked={vis.guestHttp.enabled}
          disabled={!editable || busy || !!pending || (!vis.available.localNetwork && !vis.guestHttp.enabled)}
          onchange={(event) => toggle(event.currentTarget, "guestHttp")} />
        <span>LAN Party guest page</span>
      </label>
      {#if vis.running.guestHttp}
        <span data-testid="guest-address">Listening at {guestLink}</span>
        <button type="button" data-testid="guest-address-copy" onclick={copyGuestLink}>Copy link</button>
      {:else if !vis.available.localNetwork}
        <span>No local network address available</span>
      {:else if vis.guestHttp.enabled}
        <span>Enabled · waiting for listener on port {vis.guestHttp.port}</span>
      {:else}
        <span>Off</span>
      {/if}
    </p>
    <p class="settings-group-hint">LAN guest traffic is unencrypted. Use this on a trusted local network.</p>
    {#if vis.guestHttp.allowOrdinaryGuests !== undefined}
      <label class="visibility-option">
        <input type="checkbox" checked={vis.guestHttp.allowOrdinaryGuests}
          disabled={!editable || busy || !!pending || (!vis.available.localNetwork && !vis.guestHttp.allowOrdinaryGuests)}
          onchange={(event) => {
            const enable = event.currentTarget.checked;
            event.currentTarget.checked = !enable;
            if (enable) confirming = { guestHttp: true, ordinaryLanGuests: true };
            else void apply({ ordinaryLanGuests: false });
          }} />
        <span>Allow ordinary guests on this network</span>
      </label>
      <p class="settings-group-hint">Guests can use the unencrypted local link even outside parties.</p>
    {/if}
    {#if vis.available.localNetwork}
      <p class="settings-group-hint">Reserve this device’s local address in your router to keep the Party link stable.</p>
    {/if}
  {/if}
  {@render advanced?.(vis !== null)}
</details>

<style>
  .network-share-advanced { margin-top: 0.6rem; }
  .visibility-options { display: flex; align-items: center; flex-wrap: wrap; gap: 4px 12px; }
  .visibility-option { display: inline-flex; flex-direction: row; align-items: center; gap: 5px; margin: 0; min-width: 0; min-height: 2.75rem; font-size: inherit; }
  .visibility-option input { flex: none; margin: 0; }
</style>
