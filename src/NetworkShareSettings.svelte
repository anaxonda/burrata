<script lang="ts">
  import { call } from "./lib/api";
  import { transport } from "./lib/transport";
  import { inAndroidApp } from "./lib/android-app";
  import { requestBatteryExemptionIfNeeded } from "./lib/android-folder";
  import PairedDevices from "./PairedDevices.svelte";
  import { PORT_CHOICES, plainHttpLine, shareStatusLine, type ShareStatus } from "./lib/network-share";
  import ShareQrView from "./ShareQrView.svelte";
  import PartySection from "./PartySection.svelte";
  import PartyPanel from "./PartyPanel.svelte";
  import type { PartyHostState } from "./lib/party";

  /** Refresh period while the section is open (the certificate finishes preparing in the background). */
  let { intervalMs = 3000 }: { intervalMs?: number } = $props();

  let status = $state<ShareStatus>({ running: false });
  let busy = $state(false);
  let error = $state("");
  let confirming = $state(false);
  let pairing = $state(false);
  let party = $state<PartyHostState | null>(null);
  /** The port choice in the Advanced dropdown: "auto", a listed port or "custom". */
  let choice = $state<string>("auto");
  let custom = $state(8787);

  const message = (failure: unknown, fallback: string) =>
    typeof failure === "string" ? failure : failure instanceof Error ? failure.message : fallback;
  const line = $derived(shareStatusLine(status));
  const plainLine = $derived(plainHttpLine(status));
  const canPair = $derived(status.running && status.tls?.state !== "pending");

  function syncChoice(next: ShareStatus): void {
    if (!next.portChosen) return void (choice = "auto");
    const port = next.configuredPort ?? next.port ?? 8787;
    if ((PORT_CHOICES as readonly number[]).includes(port)) choice = String(port);
    else {
      choice = "custom";
      custom = port;
    }
  }

  async function refresh(): Promise<void> {
    try {
      status = await call<ShareStatus>("get_network_share");
      // Do not undo "Custom…" while a number is being typed.
      if (!busy && !(choice === "custom" && !status.portChosen)) syncChoice(status);
    } catch {
      /* the share is not available (older build) */
    }
  }
  $effect(() => {
    void refresh();
    const timer = setInterval(() => void refresh(), intervalMs);
    return () => clearInterval(timer);
  });
  // The certificate takes a moment to settle after sharing starts; show what the server reports.
  $effect(() => {
    if (!status.running || (status.tls?.state && status.tls.state !== "pending")) return;
    const timer = setInterval(() => void refresh(), 2000);
    return () => clearInterval(timer);
  });

  /** Switch sharing. Browsers may not switch a server's sharing; the Android app is its own owner, so it calls the tool directly. */
  async function setShare(args: Record<string, unknown>): Promise<ShareStatus> {
    const direct = inAndroidApp() ? (transport() as { callTool?: <T>(tool: string, args: Record<string, unknown>) => Promise<T> }).callTool : undefined;
    return direct ? await direct.call(transport(), "set_network_share", args) as ShareStatus : await call<ShareStatus>("set_network_share", args);
  }

  /** Guest links over plain HTTP on the local network (Advanced). */
  async function setPlainHttp(on: boolean): Promise<void> {
    busy = true;
    error = "";
    try {
      status = await setShare({ enabled: true, plainHttp: on });
    } catch (failure) {
      error = message(failure, "Could not change guest links.");
      await refresh();
    } finally {
      busy = false;
    }
  }

  async function apply(enabled: boolean, acknowledged = false, port?: number): Promise<void> {
    busy = true;
    error = "";
    try {
      const args = { enabled, acknowledged, ...(port === undefined ? {} : { port }) };
      status = await setShare(args);
      confirming = false;
      if (enabled) requestBatteryExemptionIfNeeded();
      syncChoice(status);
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

  async function setSync(deviceId: string, allowed: boolean): Promise<void> {
    busy = true;
    error = "";
    try {
      await call("set_device_sync_access", { deviceId, allowed });
    } catch (failure) {
      error = message(failure, "Could not change this device's sync access.");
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

  /** A port picked under Advanced restarts the server on it; "Automatic" returns to choosing. */
  function choosePort(value: string): void {
    choice = value;
    if (value === "custom") return;
    const port = value === "auto" ? 0 : Number(value);
    if (status.running || status.enabled) void apply(true, false, port);
    else void apply(false, false, port);
  }
</script>

<section class="settings-group" aria-labelledby="network-share-title">
  <h2 id="network-share-title">Share on network</h2>
  <p class="settings-group-hint">Pair other devices to open and control Burrata from your network.</p>
  <div class="setting-row">
    <label for="network-share-toggle">Share on network</label>
    <input type="checkbox" class="setting-switch" id="network-share-toggle" aria-label="Share on network" disabled={busy || status.offSavePending} checked={status.running} onchange={(event) => toggle(event.currentTarget.checked)} />
  </div>
  {#if status.running}
    <div class="setting-row">
      <span>Pair a device</span>
      <button type="button" data-testid="pair-button" disabled={busy || !canPair} onclick={() => (pairing = true)}>Pair</button>
    </div>
    {#if line}<p class="settings-group-hint" role="status" data-testid="share-status-line">{line}</p>{/if}
    <PartySection running={status.running} {busy} bind:party />
  {/if}
  {#if confirming}
    <div class="network-share-confirm" role="alertdialog" aria-labelledby="network-share-confirm-title">
      <h3 id="network-share-confirm-title">What sharing exposes</h3>
      <ul>
        <li>Devices on your network can connect only after you pair them with a code or QR.</li>
        <li>Paired devices can control playback and the queue and see your library. They cannot change or delete anything.</li>
        <li>Stop sharing here at any time. It also stops when the app closes.</li>
      </ul>
      <button type="button" onclick={() => void apply(true, true)} disabled={busy}>Start sharing</button>
      <button type="button" onclick={() => (confirming = false)}>Cancel</button>
    </div>
  {/if}
  {#if error}<p class="settings-error" role="alert">{error}</p>{/if}
  {#if status.offSavePending}
    {#if !error}<p class="settings-error" role="alert">Sharing is stopped but may restart when Burrata opens.</p>{/if}
    <button type="button" disabled={busy} onclick={() => void apply(false)}>Retry saving Off</button>
  {:else if !status.running && status.enabled && status.error}
    <p class="settings-error" role="alert">Could not start: {status.error}</p>
  {/if}
  {#if status.running && status.error && !error && status.error !== status.plainHttp?.error}<p class="settings-error" role="alert" data-testid="share-warning">{status.error}</p>{/if}
  <details class="network-share-advanced" data-testid="share-advanced">
    <summary>Advanced</summary>
    <div class="setting-row">
      <label for="network-share-port">Port</label>
      <select id="network-share-port" value={choice} disabled={busy} onchange={(event) => choosePort(event.currentTarget.value)}>
        <option value="auto">Automatic{status.running && !status.portChosen && status.port ? ` (${status.port})` : ""}</option>
        {#each PORT_CHOICES as port (port)}<option value={String(port)}>{port}</option>{/each}
        <option value="custom">Custom…</option>
      </select>
      {#if choice === "custom"}
        <input type="number" min="1024" max="65535" bind:value={custom} aria-label="Custom port" disabled={busy} />
        <button type="button" disabled={busy || !(custom >= 1024 && custom <= 65535)} onclick={() => choosePort(String(custom))}>Use</button>
      {/if}
    </div>
    {#if status.running}
      <label class="setting-row network-share-plain" for="network-share-plain-http">
        <span>Use plain HTTP for guest links <small>(guests' phones need no certificate approval; local network only)</small></span>
        <input type="checkbox" class="setting-switch" id="network-share-plain-http" data-testid="plain-http-toggle" disabled={busy} checked={status.plainHttpEnabled !== false} onchange={(event) => void setPlainHttp(event.currentTarget.checked)} />
      </label>
    {/if}
    {#if plainLine}<p class="settings-error" role="alert" data-testid="plain-http-problem">{plainLine}</p>{/if}
    {#if status.running}
      <dl class="network-share-details">
        <dt>Address</dt><dd>{status.url ?? "-"}</dd>
        <dt>Fingerprint</dt><dd class="mono">{status.fingerprint}</dd>
        <dt>Status</dt><dd data-testid="share-status-detail">{status.tls?.message ?? "Running"}</dd>
      </dl>
    {/if}
    {#if status.clients?.length}<PairedDevices clients={status.clients} {busy} onRevoke={revoke} onSync={setSync} />{/if}
    {#if party?.active}<PartyPanel {party} onchange={(next) => (party = next)} />{/if}
  </details>
</section>
{#if pairing}<ShareQrView role="owner" onclose={() => (pairing = false)} />{/if}

<style>
  .mono { font-family: monospace; font-size: 0.8rem; word-break: break-all; }
  .network-share-confirm { border: 1px solid var(--border, #444); border-radius: 8px; padding: 0.8rem; margin: 0.6rem 0; }
  .network-share-details { display: grid; grid-template-columns: auto minmax(0, 1fr); gap: 0.2rem 0.8rem; }
  .network-share-details dd { margin: 0; min-width: 0; overflow-wrap: anywhere; }
  .network-share-advanced { margin-top: 0.6rem; }
</style>
