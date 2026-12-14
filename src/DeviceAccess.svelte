<script lang="ts">
  import type { DeviceAccess } from "./lib/network-share";

  /** One paired device's switches, grouped by category. Only the switches this kind of device can hold are shown. */
  let { name, access, busy = false, onchange }: { name: string; access: DeviceAccess; busy?: boolean; onchange: (change: Record<string, unknown>, preset?: "full" | "none") => void } = $props();

  const p = $derived(access.permissions);
  const on = (mode?: string) => mode === "all" || mode === "full";
  const kindLabel = $derived(access.deviceType === "browser" ? "a web browser" : access.deviceType === "server" ? "a server" : "an app");
  const groups = $derived([
    { title: "Library", show: access.available.library, rows: [
      { label: "Browse the library", checked: on(p.library?.mode), set: (v: boolean) => ({ library: { mode: v ? "all" : "none", playlists: [] } }) },
      { label: "Edit playlists", checked: on(p.editPlaylists?.mode), set: (v: boolean) => ({ editPlaylists: { mode: v ? "all" : "none", playlists: [] } }) },
      { label: "Share playlists", checked: Boolean(p.exportPlaylists), set: (v: boolean) => ({ exportPlaylists: v }) },
    ] },
    { title: "Playback", show: access.available.playback, rows: [
      { label: "Add to the queue", checked: p.playback === "queue" || p.playback === "full", set: (v: boolean) => ({ playback: v ? (p.playback === "full" ? "full" : "queue") : "none" }) },
      { label: "Control playback here", checked: p.playback === "full", set: (v: boolean) => ({ playback: v ? "full" : "queue" }) },
    ] },
    { title: "Sync", show: access.available.syncLibrary, rows: [
      { label: "Sync my library", checked: Boolean(p.syncLibrary), set: (v: boolean) => ({ syncLibrary: v }) },
      { label: "Sync connections", checked: Boolean(p.syncConnections), set: (v: boolean) => ({ syncConnections: v }) },
    ] },
    { title: "Downloads", show: access.available.downloads, rows: [
      { label: "Download to this device", checked: Boolean(p.saveToDevice), set: (v: boolean) => ({ saveToDevice: v }) },
      { label: "Download on the server", checked: Boolean(p.downloadOnServer), set: (v: boolean) => ({ downloadOnServer: v }) },
    ] },
    { title: "Settings and connections", show: access.available.settings, rows: [
      { label: "Change settings", checked: Boolean(p.settings), set: (v: boolean) => ({ settings: v }) },
      { label: "Manage sign-ins and sources", checked: Boolean(p.connections), set: (v: boolean) => ({ connections: v }) },
    ] },
    { title: "Deleting", show: access.available.delete, rows: [
      { label: "Delete things", checked: Boolean(p.delete), set: (v: boolean) => ({ delete: v }) },
    ] },
  ]);
</script>

<div class="device-access" role="group" aria-label={`What ${name} may do`} data-testid="device-access">
  <div class="device-access-head">
    <strong>What {name} may do</strong>
    <button type="button" disabled={busy} data-testid="access-full" onclick={() => onchange({}, "full")}>Full access</button>
    <button type="button" disabled={busy} onclick={() => onchange({}, "none")}>Nothing</button>
  </div>
  {#each groups.filter((g) => g.show) as group (group.title)}
    <fieldset data-testid={`access-${group.title.split(" ")[0].toLowerCase()}`}>
      <legend>{group.title}</legend>
      {#each group.rows as row (row.label)}
        <label><input type="checkbox" checked={row.checked} disabled={busy} onchange={(event) => onchange(row.set(event.currentTarget.checked))} /> {row.label}</label>
      {/each}
    </fieldset>
  {/each}
  {#if !access.available.syncLibrary}<p class="settings-group-hint" data-testid="access-no-sync">Sync is not available for {kindLabel}.</p>{/if}
</div>

<style>
  .device-access { display: grid; gap: 0.4rem; }
  .device-access-head { display: flex; flex-wrap: wrap; gap: 0.4rem; align-items: center; }
  fieldset { border: 1px solid var(--border, #444); border-radius: 8px; margin: 0; padding: 0.3rem 0.5rem; display: grid; gap: 0.2rem; }
  legend { font-size: 0.85rem; opacity: 0.8; }
</style>
