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
  let { name = "" }: { name?: string } = $props();

  let state = $state<Visibility | null>(null);
  let busy = $state(false);
  let error = $state("");
  let notice = $state("");
  let confirming = $state<null | { tailscale: boolean; localNetwork: boolean; guestHttp: boolean }>(null);

  async function load(): Promise<void> {
    try { state = await call<Visibility>("get_server_visibility"); } catch { state = null; }
  }
  $effect(() => { void load(); });

  async function apply(change: Partial<{ tailscale: boolean; localNetwork: boolean; guestHttp: boolean }>): Promise<void> {
    busy = true;
    error = "";
    notice = "";
    try {
      const result = await call<Visibility>("set_server_visibility", change);
      state = result;
      notice = result.restarting
        ? "Saved. The server is restarting to apply this; this page reconnects in a moment."
        : (result.note ?? "Saved.");
      if (result.warnings?.length) notice += ` ${result.warnings.join(". ")}.`;
    } catch (failure) {
      error = failure instanceof Error ? failure.message : "That did not work.";
    } finally {
      busy = false;
      confirming = null;
    }
  }
  /** Turning the local network on exposes this server beyond the tailnet: say so first. */
  function toggleLocal(on: boolean): void {
    if (on) confirming = { tailscale: state!.visibleOn.tailscale, localNetwork: true, guestHttp: state!.guestHttp.enabled };
    else void apply({ localNetwork: false, guestHttp: false });
  }
</script>

{#if state}
  <div class="server-visibility" data-testid="server-visibility">
    <p class="settings-group-hint">
      {#if name}<strong>{name}</strong> · {/if}Visible on:
      <label><input type="checkbox" checked={state.visibleOn.tailscale} disabled={busy || (!state.available.tailscale && !state.visibleOn.tailscale)} onchange={(event) => void apply({ tailscale: event.currentTarget.checked })} /> Tailscale</label>
      <label><input type="checkbox" checked={state.visibleOn.localNetwork} disabled={busy || (!state.available.localNetwork && !state.visibleOn.localNetwork)} onchange={(event) => toggleLocal(event.currentTarget.checked)} /> Local network</label>
    </p>
    {#if confirming}
      <div class="settings-confirm" role="alertdialog" aria-label="Turn on the local network">
        <p>Everyone on this network will be able to reach this server's sign-in page. Devices still need a pairing code or an owner's invitation, and all access uses HTTPS.</p>
        <button type="button" disabled={busy} onclick={() => void apply({ localNetwork: true })}>Turn on</button>
        <button type="button" onclick={() => (confirming = null)}>Cancel</button>
      </div>
    {/if}
    {#if state.visibleOn.localNetwork}
      <p class="settings-group-hint">
        <label><input type="checkbox" checked={state.guestHttp.enabled} disabled={busy} onchange={(event) => void apply({ guestHttp: event.currentTarget.checked })} /> Guest page on the local network (plain HTTP, listening only to party guests, port {state.guestHttp.port})</label>
        {#if state.running.guestHttp}<span data-testid="guest-address"> · http://{state.running.guestHttp}</span>{/if}
      </p>
      {#if state.available.localNetwork}<p class="settings-group-hint">This server's local address is {state.available.localNetwork}. Guests' browsers remember their sign-in per address, so reserve this address for the machine in your router before sharing the guest link.</p>{/if}
    {/if}
    {#if !state.canRestart}<p class="settings-group-hint">This server is not run by a service manager, so it cannot restart itself: restart it after a change.</p>{/if}
    {#if notice}<p class="settings-group-hint" role="status">{notice}</p>{/if}
    {#if error}<p class="settings-error" role="alert">{error}</p>{/if}
  </div>
{/if}
