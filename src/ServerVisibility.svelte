<script lang="ts">
  import { call } from "./lib/api";

  /** "Visible on: Tailscale · Local network" for a headless server, with the guest page. Hidden where the host has no such setting (the desktop and phone have Share on network). */
  type Visibility = {
    visibleOn: { tailscale: boolean; localNetwork: boolean };
    guestHttp: { enabled: boolean; port: number };
    available: { tailscale: string | null; localNetwork: string | null };
    running: { guestHttp: string | null };
    canRestart: boolean;
    note?: string;
    restarting?: boolean;
    warnings?: string[];
  };
  let { name = "", onresolved, onchanged }: { name?: string; onresolved?: (shown: boolean) => void; onchanged?: () => void } = $props();

  let vis = $state<Visibility | null>(null);
  let busy = $state(false);
  let error = $state("");
  let notice = $state("");
  let confirming = $state<null | { tailscale?: boolean; localNetwork?: boolean; guestHttp?: boolean }>(null);

  async function load(): Promise<void> {
    try { vis = await call<Visibility>("get_server_visibility"); } catch { vis = null; }
    onresolved?.(vis !== null);
  }
  $effect(() => { void load(); });

  async function apply(change: Partial<{ tailscale: boolean; localNetwork: boolean; guestHttp: boolean; acknowledged: boolean }>): Promise<void> {
    busy = true;
    confirming = null;
    error = "";
    notice = "";
    try {
      const result = await call<Visibility>("set_server_visibility", change);
      vis = result;
      onchanged?.();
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
      else void apply({ localNetwork: false, guestHttp: false });
    } else {
      void apply({ [key]: on });
    }
  }
</script>

{#if vis}
  <div class="server-visibility" data-testid="server-visibility">
    <p class="settings-group-hint">
      {#if name}<strong>{name}</strong> · {/if}Visible on:
      <label><input type="checkbox" checked={vis.visibleOn.tailscale} disabled={busy || (!vis.available.tailscale && !vis.visibleOn.tailscale)} onchange={(event) => toggle(event.currentTarget, "tailscale")} /> Tailscale</label>
      <label><input type="checkbox" checked={vis.visibleOn.localNetwork} disabled={busy || (!vis.available.localNetwork && !vis.visibleOn.localNetwork)} onchange={(event) => toggle(event.currentTarget, "localNetwork")} aria-label="Local network" /> Local network <span aria-hidden="true">· {vis.visibleOn.localNetwork ? "On" : "Off"}</span></label>
    </p>
    {#if confirming}
      <div class="settings-confirm" role="alertdialog" aria-label="Confirm visibility">
        <p>{#if confirming.localNetwork}Everyone on this local network can reach the sign-in page for {name || "this server"}.{:else}People on the selected network can reach the sign-in page for {name || "this server"}.{/if} Access still requires pairing or an invitation.</p>
        {#if vis.canRestart && confirming.localNetwork}<p>The server may restart. This page will reconnect.</p>{/if}
        <button type="button" class="primary" disabled={busy} onclick={() => void apply({ ...confirming, acknowledged: true })}>Turn on</button>
        <button type="button" class="secondary" onclick={() => (confirming = null)}>Cancel</button>
      </div>
    {/if}
    {#if vis.visibleOn.localNetwork}
      <p class="settings-group-hint">
        <label><input type="checkbox" checked={vis.guestHttp.enabled} disabled={busy} onchange={(event) => toggle(event.currentTarget, "guestHttp")} /> Guest page on the local network (plain HTTP, listening only to party guests, port {vis.guestHttp.port})</label>
        {#if vis.running.guestHttp}<span data-testid="guest-address"> · http://{vis.running.guestHttp}</span>{/if}
      </p>
      {#if vis.available.localNetwork}<p class="settings-group-hint">This server's local address is {vis.available.localNetwork}. Guests' browsers remember their sign-in per address, so reserve this address for the machine in your router before sharing the guest link.</p>{/if}
    {/if}
    {#if !vis.canRestart}<p class="settings-group-hint">This server is not run by a service manager, so it cannot restart itself: restart it after a change.</p>{/if}
    {#if notice}<p class="settings-group-hint" role="status">{notice}</p>{/if}
    {#if error}<p class="settings-error" role="alert">{error}</p>{/if}
  </div>
{/if}
