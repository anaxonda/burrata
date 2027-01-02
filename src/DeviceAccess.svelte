<script lang="ts">
  import type { DeviceAccess } from "./lib/network-share";

  /** One paired device's switches, grouped by category. Only the switches this kind of device can hold are shown. */
  let { name, access, busy = false, onchange }: { name: string; access: DeviceAccess; busy?: boolean; onchange: (change: Record<string, unknown>, preset?: "full" | "none") => void } = $props();

  const p = $derived(access.permissions);
  const playlistAccess = [{ value: "none", label: "None" }, { value: "all", label: "All playlists" }];
  const playbackAccess = [{ value: "none", label: "None" }, { value: "full", label: "Full control" }];
  const kindLabel = $derived(access.deviceType === "browser" ? "a web browser" : access.deviceType === "server" ? "a server" : "an app");
  const groups = $derived([
    { title: "Sync", show: access.available.syncLibrary || access.available.syncConnections, rows: [
      { show: access.available.syncLibrary, label: "Sync library, history and settings", checked: Boolean(p.syncLibrary), set: (v: boolean) => ({ syncLibrary: v }) },
      { show: access.available.syncConnections, label: "Sync saved sign-ins and keys", hint: "Turning this off leaves existing copies on the device.", checked: Boolean(p.syncConnections), set: (v: boolean) => ({ syncConnections: v }) },
    ] },
    { title: "Downloads", show: access.available.downloads, rows: [
      { label: "Download on the server", checked: Boolean(p.downloadOnServer), set: (v: boolean) => ({ downloadOnServer: v }) },
    ] },
    { title: "Settings and connections", show: access.available.settings || access.available.connections, rows: [
      { show: access.available.settings, label: "Change settings", checked: Boolean(p.settings), set: (v: boolean) => ({ settings: v }) },
      { show: access.available.connections, label: "Manage sign-ins and sources", checked: Boolean(p.connections), set: (v: boolean) => ({ connections: v }) },
    ] },
    { title: "Deleting", show: access.available.delete, rows: [
      { label: "Allow deleting files and library items", hint: "This device can request deletion of music files and library items when server management is on.", checked: Boolean(p.delete), set: (v: boolean) => ({ delete: v }) },
    ] },
  ]);
</script>

{#snippet level(label: string, value: string | undefined, options: { value: string; label: string }[], legacy: string, choose: (value: string) => void)}
  <label>{label}
    <select disabled={busy} value={value ?? "none"} onchange={(event) => choose(event.currentTarget.value)}>
      {#if value && !options.some((option) => option.value === value)}
        <option value={value} disabled>{legacy}</option>
      {/if}
      {#each options as option (option.value)}
        <option value={option.value}>{option.label}</option>
      {/each}
    </select>
  </label>
{/snippet}

<div class="device-access" role="group" aria-label={`What ${name} may do`} data-testid="device-access">
  <div class="device-access-head">
    <strong>What {name} may do</strong>
    <button type="button" class="secondary" disabled={busy} data-testid="access-full" onclick={() => onchange({}, "full")}>Allow all except deletion</button>
    <button type="button" class="secondary" disabled={busy} onclick={() => onchange({}, "none")}>Nothing</button>
  </div>
  {#if access.available.syncConnections}<small>Allowing all includes saved sign-ins and keys.</small>{/if}
  {#if access.available.library}
    <fieldset data-testid="access-library">
      <legend>Library</legend>
      {@render level("Browse the library", p.library?.mode, [{ value: "none", label: "None" }, { value: "all", label: "Entire library" }], "Legacy selected playlists", (mode) => onchange({ library: { mode, playlists: [] } }))}
      {@render level("Edit playlists", p.editPlaylists?.mode, playlistAccess, "Legacy selected playlists", (mode) => onchange({ editPlaylists: { mode, playlists: [] } }))}
    </fieldset>
  {/if}
  {#if access.available.playback}
    <fieldset data-testid="access-playback">
      <legend>Playback</legend>
      {@render level("Control playback here", p.playback, playbackAccess, "Legacy queue only", (playback) => onchange({ playback }))}
    </fieldset>
  {/if}
  {#each groups.filter((g) => g.show) as group (group.title)}
    <fieldset data-testid={`access-${group.title.split(" ")[0].toLowerCase()}`}>
      <legend>{group.title}</legend>
      {#each group.rows.filter((row) => !("show" in row) || row.show) as row (row.label)}
        <label><input type="checkbox" checked={row.checked} disabled={busy} onchange={(event) => onchange(row.set(event.currentTarget.checked))} /> {row.label}</label>
        {#if "hint" in row}<small>{row.hint}</small>{/if}
      {/each}
    </fieldset>
  {/each}
  {#if !access.available.syncLibrary && !access.available.syncConnections}<p class="settings-group-hint" data-testid="access-no-sync">Sync is not available for {kindLabel}.</p>{/if}
</div>

<style>
  .device-access { display: grid; gap: 0.4rem; }
  .device-access-head { display: flex; flex-wrap: wrap; gap: 0.4rem; align-items: center; }
  .device-access-head button { white-space: normal; max-width: 100%; overflow-wrap: anywhere; }
  fieldset { min-width: 0; border: 1px solid var(--border, #444); border-radius: var(--preset-corner, 8px); margin: 0; padding: 0.3rem 0.5rem; display: grid; gap: 0.2rem; }
  legend { font-size: 0.85rem; opacity: 0.8; }
</style>
