<script lang="ts">
  import type { SubsonicStatus } from "./lib/subsonic";
  import SettingRow from "./SettingRow.svelte";

  let { call, status, onStatus, provider = "subsonic" }: {
    call: <T>(command: string, args?: Record<string, unknown>) => Promise<T>;
    status: SubsonicStatus | null;
    onStatus: (status: SubsonicStatus) => void;
    provider?: "subsonic" | "jellyfin";
  } = $props();
  const headingId = $props.id();
  const providerName = $derived(provider === "jellyfin" ? "Jellyfin" : "Subsonic");

  let endpoint = $state("");
  let username = $state("");
  let password = $state("");
  let error = $state("");
  let busy = $state("");
  let editing = $state(false);

  async function run(label: string, command: string, args?: Record<string, unknown>) {
    if (busy) return;
    error = "";
    busy = label;
    try {
      const next = await call<SubsonicStatus | null>(command, args);
      if (next) onStatus(next);
      if (command === `connect_${provider}`) editing = false;
    } catch (failure) {
      error = String(failure);
    } finally {
      busy = "";
    }
  }

  async function connect(event: SubmitEvent) {
    event.preventDefault();
    const currentPassword = password;
    password = "";
    await run("Connecting…", `connect_${provider}`, { endpoint: endpoint.trim(), username: username.trim(), password: currentPassword });
  }

  async function connectWithServerKey() {
    const server = endpoint.trim();
    if (!server) { error = "Enter the server URL first."; return; }
    // The key stays on the machine running Burrata; only the server URL and an optional user name are sent.
    await run("Connecting…", "connect_jellyfin", { endpoint: server, useConfiguredApiKey: true, ...(username.trim() ? { user: username.trim() } : {}) });
  }

  function changePreferences(visible: boolean, allowFallback: boolean) {
    void run("Saving settings…", `set_${provider}_preferences`, { visible, allowFallback });
  }
</script>

<details class="subsonic-settings" aria-labelledby={headingId}>
  <summary><h3 id={headingId}>{providerName}</h3><span class="subsonic-state">{status?.endpoint ? "Connected" : "Not connected"}</span></summary>
  <div class="subsonic-body">
  {#if status?.endpoint && !editing}
    <p>{status.username} · {status.endpoint}{status.usesServerKey ? " · this server's Jellyfin key" : ""}</p>
    <div class="preferences">
      <SettingRow label={`Show ${providerName} in Library`} info={`Hiding ${providerName} keeps its tracks in your Burrata playlists and Liked Songs.`}>
        <input type="checkbox" class="setting-switch" role="switch" checked={status.visible} disabled={Boolean(busy)}
          onchange={event => changePreferences(event.currentTarget.checked, status!.allowFallback)} />
      </SettingRow>
      <SettingRow label="Try other sources if this server fails" info="When the server is unavailable, try another source for the same recording.">
        <input type="checkbox" class="setting-switch" role="switch" checked={status.allowFallback} disabled={Boolean(busy)}
          onchange={event => changePreferences(status!.visible, event.currentTarget.checked)} />
      </SettingRow>
    </div>
    <div class="actions">
      <button type="button" disabled={Boolean(busy)} onclick={() => void run("Refreshing catalog…", `refresh_${provider}`)}>Refresh catalog</button>
      {#if provider === "subsonic" && status.canSeed}
        {#if status.strawberryFound}<button type="button" disabled={Boolean(busy)} onclick={() => void run("Checking Strawberry cache…", "seed_subsonic", { discovered: true })}>Use Strawberry cache</button>{/if}
        <button type="button" disabled={Boolean(busy)} onclick={() => void run("Checking Strawberry cache…", "seed_subsonic", { discovered: false })}>Choose Strawberry database…</button>
      {/if}
      <button type="button" disabled={Boolean(busy)} onclick={() => {
        endpoint = status!.endpoint ?? ""; username = status!.username ?? ""; editing = true;
      }}>Edit connection</button>
      <button type="button" class="danger" disabled={Boolean(busy)} onclick={() => void run("Disconnecting…", `disconnect_${provider}`)}>Disconnect</button>
    </div>
    {#if status.trackCount > 0}<p>{status.trackCount.toLocaleString()} tracks in the {providerName} catalog</p>{/if}
  {:else}
    <form onsubmit={connect}>
      <label>Server URL <input type="url" bind:value={endpoint} required placeholder="https://music.example.com" /></label>
      <label>Username <input bind:value={username} required={!(provider === "jellyfin" && status?.serverKeyAvailable)} autocomplete="username" /></label>
      <label>Password <input type="password" bind:value={password} required={provider === "subsonic"} autocomplete="current-password" /></label>
      <div class="actions">
        {#if editing}<button type="button" onclick={() => { editing = false; password = ""; }} disabled={Boolean(busy)}>Cancel</button>{/if}
        <button class="primary" type="submit" disabled={Boolean(busy)}>Connect</button>
        {#if provider === "jellyfin" && status?.serverKeyAvailable}
          <button type="button" disabled={Boolean(busy)} onclick={() => void connectWithServerKey()}
            title="Browse with the Jellyfin key saved on this server. Enter the server URL, and a user name to browse as (the first administrator otherwise).">Connect with the server’s key</button>
          <small>Without a username, Burrata uses the first Jellyfin administrator’s library.</small>
        {/if}
      </div>
    </form>
  {/if}
  {#if busy}<p role="status">{busy}</p>{/if}
  {#if status?.warning}<p role="status">{status.warning}</p>{/if}
  {#if error}<p role="alert">{error}</p>{/if}
  </div>
</details>

<style>
  .actions button { white-space: normal; max-width: 100%; overflow-wrap: anywhere; }
  .subsonic-settings { min-width: 0; padding: 0; border: 1px solid var(--line); border-radius: var(--preset-corner, 9px); background: var(--surface); }
  .subsonic-settings > summary { display: flex; align-items: center; justify-content: space-between; gap: 8px; padding: 12px; cursor: pointer; }
  .subsonic-settings h3 { margin: 0; font-size: 14px; }
  .subsonic-state { color: var(--muted); font-size: 11px; }
  .subsonic-body { display: grid; gap: .65rem; padding: 0 12px 12px; }
  .subsonic-body p { margin: 0; overflow-wrap: anywhere; color: var(--muted); font-size: 12px; }
  .subsonic-body form, .preferences { display: grid; gap: .5rem; }
  .subsonic-body form > label { display: grid; gap: .25rem; margin: 0; }
  .actions { display: flex; flex-wrap: wrap; gap: .5rem; }
</style>
