<script lang="ts">
  import { call } from "./lib/api";
  import { transport } from "./lib/transport";
  import { inAndroidApp } from "./lib/android-app";
  import { requestBatteryExemptionIfNeeded } from "./lib/android-folder";
  import type { ShareStatus } from "./lib/network-share";
  import PairedDevices from "./PairedDevices.svelte";

  let status = $state<ShareStatus>({ running: false });
  let port = $state(8787);
  let busy = $state(false);
  let error = $state("");
  let confirming = $state(false);

  const message = (failure: unknown, fallback: string) =>
    typeof failure === "string" ? failure : failure instanceof Error ? failure.message : fallback;

  async function refresh(): Promise<void> {
    try {
      status = await call<ShareStatus>("get_network_share");
      port = status.port ?? status.configuredPort ?? port;
    } catch {
      /* the share is not available (older build) */
    }
  }
  $effect(() => {
    void refresh();
  });
  // The certificate takes a moment to settle after sharing starts; show what the server reports.
  $effect(() => {
    if (!status.running || (status.tls?.state && status.tls.state !== "pending")) return;
    const timer = setInterval(() => void refresh(), 2000);
    return () => clearInterval(timer);
  });

  async function apply(enabled: boolean, acknowledged = false): Promise<void> {
    busy = true;
    error = "";
    try {
      const args = { enabled, port, acknowledged };
      // Browsers may not switch a server's sharing; the Android app is its own owner, so it calls the tool directly.
      const direct = inAndroidApp() ? (transport() as { callTool?: <T>(tool: string, args: Record<string, unknown>) => Promise<T> }).callTool : undefined;
      status = direct ? await direct.call(transport(), "set_network_share", args) as ShareStatus : await call<ShareStatus>("set_network_share", args);
      confirming = false;
      if (enabled) requestBatteryExemptionIfNeeded();
    } catch (failure) {
      error = message(failure, "Could not change sharing.");
      confirming = false;
      await refresh();
    } finally {
      busy = false;
    }
  }

  async function revoke(deviceId: string): Promise<void> {
    busy = true;
    error = "";
    try {
      await call("revoke_paired_device", { deviceId });
    } catch (failure) {
      error = message(failure, "Could not revoke the device.");
    } finally {
      busy = false;
      await refresh();
    }
  }

  function toggle(on: boolean): void {
    if (!on) return void apply(false);
    // First time: explain what is exposed before anything listens.
    if (!status.acknowledged) confirming = true;
    else void apply(true);
  }
</script>

<section class="settings-group" aria-labelledby="network-share-title">
  <h2 id="network-share-title">Share on network</h2>
  <p class="settings-group-hint">Lets devices on your home network or tailnet that you pair open Burrata in a browser and control this app.</p>
  <div class="setting-row">
    <label for="network-share-toggle">Share on network</label>
    <input type="checkbox" class="setting-switch" id="network-share-toggle" aria-label="Share on network" disabled={busy || status.offSavePending} checked={status.running} onchange={(event) => toggle(event.currentTarget.checked)} />
  </div>
  <div class="setting-row">
    <label for="network-share-port">Port</label>
    <input id="network-share-port" type="number" min="1024" max="65535" bind:value={port} disabled={busy || status.running} />
  </div>
  {#if confirming}
    <div class="network-share-confirm" role="alertdialog" aria-labelledby="network-share-confirm-title">
      <h3 id="network-share-confirm-title">What sharing exposes</h3>
      <ul>
        <li>This app starts a secure (HTTPS) web server on port {port}, reachable only from your local network and tailnet.</li>
        <li>Nothing can connect until you pair a device with a one-time code or QR. Guests you invite can browse and play, not change anything.</li>
        <li>Paired devices control this app's playback and queue and can read your library. They cannot manage or delete anything unless you separately allow remote management.</li>
        <li>You can stop sharing any time here or from the indicator in the top bar. Sharing stops when the app closes and returns when you reopen it.</li>
      </ul>
      <button type="button" onclick={() => void apply(true, true)} disabled={busy}>Start sharing</button>
      <button type="button" onclick={() => (confirming = false)}>Cancel</button>
    </div>
  {/if}
  {#if error}<p class="settings-error" role="alert">{error}</p>{/if}
  {#if status.running}
    <p class="settings-group-hint">Hosting a get-together? Start a party from the sharing indicator in the top bar: guests scan a QR, search and add tracks to the queue within limits you set, and you can end it any time.</p>
    <dl class="network-share-details">
      <dt>Address</dt><dd>{status.url}</dd>
      <dt>Fingerprint</dt><dd class="mono">{status.fingerprint}</dd>
      <dt>Status</dt><dd>{status.tls?.message ?? "Running"}</dd>
    </dl>
  {:else if status.offSavePending}
    {#if !error}<p class="settings-error" role="alert">Sharing is stopped but may restart when Burrata opens.</p>{/if}
    <button type="button" disabled={busy} onclick={() => void apply(false)}>Retry saving Off</button>
  {:else if status.enabled && status.error}
    <p class="settings-error" role="alert">Could not start: {status.error}</p>
  {/if}
  {#if status.clients}
    <PairedDevices clients={status.clients} {busy} onRevoke={revoke} />
  {/if}
</section>

<style>
  .mono { font-family: monospace; font-size: 0.8rem; word-break: break-all; }
  .network-share-confirm { border: 1px solid var(--border, #444); border-radius: 8px; padding: 0.8rem; margin: 0.6rem 0; }
  .network-share-details { display: grid; grid-template-columns: auto minmax(0, 1fr); gap: 0.2rem 0.8rem; }
  .network-share-details dd { margin: 0; min-width: 0; overflow-wrap: anywhere; }
</style>
