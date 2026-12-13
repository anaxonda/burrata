<script lang="ts">
  import PairCodeField from "./PairCodeField.svelte";
  import { call } from "./lib/api";
  import {
    categoriesLabel, outcomeLabel, peerLine, suggestedHub, syncedViaLine,
    type DeviceSyncStatus, type SyncCandidate, type SyncCategory,
  } from "./lib/device-sync";

  let { intervalMs = 4000 }: { intervalMs?: number } = $props();

  let status = $state<DeviceSyncStatus>({ peers: [], incoming: [], outgoing: [] });
  let available = $state(true);
  let busy = $state(false);
  let error = $state("");
  let picking = $state<SyncCandidate | null>(null);
  // Everything is on by default; each can be switched off for this device.
  let library = $state(true);
  let history = $state(true);
  let settings = $state(true);
  let connections = $state(true);
  let sources = $state(true);
  let codes = $state<Record<string, string>>({});
  // Pair another device that is not in the list yet (its address and one-time code).
  let pairing = $state(false);
  let pairAddress = $state("");
  let pairCode = $state("");

  const message = (failure: unknown, fallback: string) =>
    typeof failure === "string" ? failure : failure instanceof Error ? failure.message : fallback;
  const hub = $derived(suggestedHub(status));
  const via = $derived(syncedViaLine(status));
  const others = $derived((status.candidates ?? []).filter((c) => c !== hub));
  const chosen = $derived<SyncCategory[]>([
    ...(library ? ["library" as const] : []),
    ...(history ? ["history" as const] : []),
    ...(settings ? ["settings" as const] : []),
    ...(connections ? ["connections" as const] : []),
    ...(sources ? ["sources" as const] : []),
  ]);

  async function refresh(): Promise<void> {
    try {
      status = await call<DeviceSyncStatus>("get_device_sync_status");
      available = true;
    } catch {
      available = false;
    }
  }
  $effect(() => {
    void refresh();
    const timer = setInterval(() => void refresh(), intervalMs);
    return () => clearInterval(timer);
  });

  async function run(args: Record<string, unknown>, tool = "start_device_sync"): Promise<void> {
    busy = true;
    error = "";
    try {
      await call(tool, args);
      picking = null;
    } catch (failure) {
      error = message(failure, "Could not change device sync.");
    } finally {
      busy = false;
      await refresh();
    }
  }

  async function pair(): Promise<void> {
    await run({ action: "pairPeer", address: pairAddress.trim(), code: pairCode.trim() });
    if (!error) { pairing = false; pairAddress = ""; pairCode = ""; }
  }

  /** The typed number alone: the host searches this network for the device showing it. */
  async function pairByNumber(code: string): Promise<void> {
    await run({ action: "pairPeer", code });
    if (!error) pairing = false;
  }

  const request = () => picking && run({ action: "request", peer: picking.peer, categories: chosen });
</script>

{#if available}
<section class="settings-group" aria-labelledby="device-sync-title" data-testid="device-sync">
  <h2 id="device-sync-title">Sync with another device</h2>
  <p class="settings-group-hint">Keeps your library data and, if you choose, your source connections the same on devices you have paired as owner. Downloaded files are not copied; they stay where they are and stream from there.</p>
  {#if via}<p class="settings-group-hint" data-testid="synced-via">{via}</p>{/if}

  {#each status.incoming as request (request.peerId)}
    <div class="sync-request" role="alertdialog" aria-label={`Sync request from ${request.name}`}>
      <strong>{request.name}</strong> wants to sync: {categoriesLabel(request.categories)}.
      {#if request.accepted}
        <p>Enter this code on {request.name}: <code data-testid="sync-code">{request.code}</code></p>
      {:else}
        <button type="button" disabled={busy} onclick={() => void run({ action: "accept", peer: request.peerId })}>Accept</button>
        <button type="button" disabled={busy} onclick={() => void run({ action: "decline", peer: request.peerId })}>Decline</button>
      {/if}
    </div>
  {/each}

  {#each status.outgoing as waiting (waiting.peerId)}
    <div class="sync-request" data-testid="awaiting-code">
      <p>Accept the request on <strong>{waiting.name}</strong>, then type the code it shows.</p>
      <input inputmode="numeric" maxlength="6" aria-label={`Code from ${waiting.name}`} bind:value={codes[waiting.peerId]} />
      <button type="button" disabled={busy || (codes[waiting.peerId] ?? "").length < 6}
        onclick={() => void run({ action: "confirm", peer: waiting.peerId, code: codes[waiting.peerId] })}>Confirm</button>
    </div>
  {/each}

  <ul class="sync-peers">
    {#each status.peers as peer (peer.peerId)}
      <li data-testid="sync-peer">
        <span class="sync-name">{peer.name}</span>
        {#if peer.hub}<span class="sync-badge" data-testid="hub-badge">hub</span>{/if}
        <small>{categoriesLabel(peer.categories)}</small>
        <small data-testid="peer-line">{peerLine(peer)}</small>
        {#if peer.lastError && peer.state !== "stopped"}<small class="settings-error">{peer.lastError}</small>{/if}
        {#if peer.state !== "stopped"}
          <button type="button" disabled={busy} onclick={() => void run({ peer: peer.peerId }, "stop_device_sync")}>Turn off</button>
          <button type="button" disabled={busy} onclick={() => void run({ action: "removeDevice", peer: peer.peerId })}>Remove from group</button>
        {/if}
      </li>
    {/each}
  </ul>

  {#if status.fingerprint}<small data-testid="own-fingerprint">This device's key fingerprint: <code>{status.fingerprint}</code></small>{/if}
  {#each status.pendingApproval ?? [] as device (device.deviceId)}
    <div class="sync-suggest" data-testid="pending-approval">
      <span><strong>{device.name}</strong> joined your devices through a server. Check that its key fingerprint on that device reads <code data-testid="pending-fingerprint">{device.fingerprint}</code>, then approve it here before connections are shared with it.</span>
      <button type="button" disabled={busy} onclick={() => run({ action: "approveDevice", peer: device.deviceId })}>Approve {device.name}</button>
    </div>
  {/each}
  {#if status.connections?.length}
    <ul class="sync-outcomes" data-testid="connection-outcomes">
      {#each status.connections as item (item.provider)}<li>{outcomeLabel(item.provider, item.outcome)}</li>{/each}
    </ul>
  {/if}
  {#if status.trash?.length}
    <details data-testid="sync-trash">
      <summary>Trash ({status.trash.length}) · kept 30 days on every device</summary>
      <ul>
        {#each status.trash as item (item.kind + item.key)}
          <li>{item.label} <small>{item.kind}</small>
            <button type="button" disabled={busy} onclick={() => void run({ action: "restore", kind: item.kind, key: item.key })}>Restore</button></li>
        {/each}
      </ul>
    </details>
  {/if}
  <p class="settings-group-hint">YouTube sign-in is never copied: sign in to YouTube on each device.</p>

  {#if hub && !picking}
    <div class="sync-suggest" data-testid="hub-suggestion">
      <span>Your server <strong>{hub.name}</strong> can keep everything in step, even when your devices are not online together.</span>
      <button type="button" disabled={busy} onclick={() => (picking = hub)}>Sync through {hub.name}</button>
    </div>
  {/if}

  {#if picking}
    <div class="sync-pick" role="group" aria-label={`Sync with ${picking.name}`}>
      <h3>Sync with {picking.name}</h3>
      <label><input type="checkbox" bind:checked={library} /> Library data (playlists, saved items, radio, bookmarks, notes)</label>
      <label><input type="checkbox" bind:checked={history} /> Play history</label>
      <label><input type="checkbox" bind:checked={settings} /> Shared settings (not audio device, folders or window)</label>
      <label><input type="checkbox" bind:checked={connections} /> Connections (Jellyfin, Navidrome, Spotify, Lidarr, slskd; never YouTube)</label>
      <label><input type="checkbox" bind:checked={sources} /> Source matches (confirmed matches for saved tracks, so a first play elsewhere skips matching; no passwords or file paths)</label>
      <button type="button" disabled={busy || chosen.length === 0} onclick={() => void request()}>Send request</button>
      <button type="button" onclick={() => (picking = null)}>Cancel</button>
    </div>
  {:else if others.length}
    <div class="setting-row">
      <span>Sync with another device</span>
      {#each others as candidate (candidate.peer)}
        <button type="button" disabled={busy || !candidate.reachable} onclick={() => (picking = candidate)}>
          {candidate.name}{candidate.hub ? " (hub)" : ""}{candidate.reachable ? "" : " (offline)"}
        </button>
      {/each}
    </div>
  {/if}
  {#if pairing}
    <div class="sync-pair" role="group" aria-label="Pair another device">
      <PairCodeField {busy} onComplete={pairByNumber} hint="On the other device open Settings, Share on network, Pair, and type the number it shows. It pairs when the last digit is in." />
      <details data-testid="sync-pair-advanced">
        <summary>Advanced</summary>
        <p class="settings-group-hint">Use this when the other device is not on this network: its address and pairing code.</p>
        <input aria-label="Other device address" placeholder="https://192.168.1.5:7878" bind:value={pairAddress} autocomplete="off" spellcheck="false" />
        <input aria-label="Pairing code" placeholder="Pairing code" bind:value={pairCode} autocomplete="off" spellcheck="false" />
        <button type="button" disabled={busy || !pairAddress.trim() || !pairCode.trim()} onclick={() => void pair()}>Pair</button>
      </details>
      <button type="button" onclick={() => (pairing = false)}>Cancel</button>
    </div>
  {:else}
    <button type="button" onclick={() => (pairing = true)}>Pair another device</button>
  {/if}
  {#if error}<p class="settings-error" role="alert">{error}</p>{/if}
</section>
{/if}

<style>
  .sync-peers, .sync-outcomes { list-style: none; padding: 0; margin: 0.4rem 0; }
  .sync-peers li { display: flex; flex-wrap: wrap; gap: 0.5rem; align-items: baseline; padding: 0.25rem 0; }
  .sync-badge { font-size: 0.7rem; border: 1px solid currentColor; border-radius: 4px; padding: 0 0.3rem; text-transform: uppercase; }
  .sync-request, .sync-pick, .sync-suggest { border: 1px solid var(--border, #444); border-radius: 8px; padding: 0.6rem; margin: 0.5rem 0; }
  .sync-pick label { display: block; margin: 0.3rem 0; }
</style>
