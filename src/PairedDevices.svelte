<script lang="ts">
  import type { ShareClient } from "./lib/network-share";

  let {
    clients,
    busy = false,
    onRevoke,
    onSync,
  }: {
    clients: ShareClient[];
    busy?: boolean;
    onRevoke: (id: string) => void | Promise<void>;
    /** Accept or decline a sync request, or stop an allowed device from syncing. */
    onSync?: (id: string, allowed: boolean) => void | Promise<void>;
  } = $props();

  let confirmingId = $state<string | null>(null);

  function lastSeen(client: ShareClient, nowMs = Date.now()): string {
    if (client.connected) return "Connected now";
    if (client.lastUsedAt == null) return "Never used";
    const seconds = Math.max(0, Math.floor(nowMs / 1000 - client.lastUsedAt));
    if (seconds < 90) return "Last seen just now";
    if (seconds < 3600) return `Last seen ${Math.round(seconds / 60)} min ago`;
    if (seconds < 86400) return `Last seen ${Math.round(seconds / 3600)} h ago`;
    return `Last seen ${Math.round(seconds / 86400)} d ago`;
  }

  async function confirm(id: string): Promise<void> {
    confirmingId = null;
    await onRevoke(id);
  }
</script>

<div class="paired-devices" aria-labelledby="paired-devices-title">
  <h3 id="paired-devices-title">Paired devices ({clients.length})</h3>
  {#if clients.length === 0}
    <p class="settings-group-hint">No device is paired. Use Pair a device from the sharing indicator.</p>
  {:else}
    <ul>
      {#each clients as client (client.id)}
        <li>
          <div class="paired-device-info">
            <span class="paired-device-name">{client.name}</span>
            <span class="paired-device-meta">{client.tier} · {lastSeen(client)}</span>
          </div>
          {#if client.syncRequested && !client.guest}
            <div class="paired-device-confirm" role="alertdialog" aria-label={`Sync request from ${client.name}`}>
              <span>Allow {client.name} (device {client.id}) to sync your library and connections?</span>
              <button type="button" disabled={busy} onclick={() => void onSync?.(client.id, true)}>Accept</button>
              <button type="button" disabled={busy} onclick={() => void onSync?.(client.id, false)}>Decline</button>
            </div>
          {/if}
          {#if client.syncAllowed}
            <div class="paired-device-info">
              <span class="paired-device-meta">Allowed to sync</span>
              <button type="button" disabled={busy} aria-label={`Stop syncing ${client.name}`} onclick={() => void onSync?.(client.id, false)}>Stop syncing</button>
            </div>
          {/if}
          {#if confirmingId === client.id}
            <div class="paired-device-confirm" role="alertdialog" aria-label={`Revoke ${client.name}`}>
              <span>Revoke {client.name}? It stops working at once and must be paired again. If this is the device you are using, you will be signed out.</span>
              <button type="button" class="danger" disabled={busy} onclick={() => void confirm(client.id)}>Revoke</button>
              <button type="button" onclick={() => (confirmingId = null)}>Cancel</button>
            </div>
          {:else}
            <button type="button" disabled={busy} aria-label={`Revoke ${client.name}`} onclick={() => (confirmingId = client.id)}>Revoke</button>
          {/if}
        </li>
      {/each}
    </ul>
  {/if}
</div>

<style>
  .paired-devices ul { list-style: none; margin: 0; padding: 0; display: grid; gap: 0.5rem; }
  .paired-devices li { display: grid; grid-template-columns: minmax(0, 1fr) auto; gap: 0.4rem 0.8rem; align-items: center; }
  .paired-device-info { display: grid; min-width: 0; }
  .paired-device-name { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .paired-device-meta { opacity: 0.7; font-size: 0.85em; }
  .paired-device-confirm { grid-column: 1 / -1; display: flex; flex-wrap: wrap; gap: 0.5rem; align-items: center; border: 1px solid var(--border, #444); border-radius: 8px; padding: 0.6rem; }
  .paired-device-confirm span { flex: 1 1 100%; }
</style>
