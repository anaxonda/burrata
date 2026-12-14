<script lang="ts">
  import { call } from "./lib/api";

  /** Settings → Devices and Sharing → Guests: what a guest who opens your link may do. One row per permission. */
  let { running = false, busy = false }: { running?: boolean; busy?: boolean } = $props();

  type Reach = { mode: "none" | "selected" | "all"; playlists: string[] };
  type Perms = {
    library: Reach; searchOnline: boolean; playback: "none" | "queue" | "full";
    browserPlaylists: boolean; savePlaylistsOnServer: boolean; exportPlaylists: boolean;
    editPlaylists: Reach; saveToDevice: boolean; downloadOnServer: boolean;
    spotify: "off" | "matching" | "search" | "playlists"; youtube: "off" | "playlists";
    duration: "oneHour" | "today" | "untilStopped"; requireCode: boolean;
  };
  type Guest = { id: string; name: string; expiresAt?: number | null; lastUsedAt?: number | null; permissions: Perms | null };

  const minimal = (): Perms => ({
    library: { mode: "none", playlists: [] }, searchOnline: false, playback: "none",
    browserPlaylists: false, savePlaylistsOnServer: false, exportPlaylists: false,
    editPlaylists: { mode: "none", playlists: [] }, saveToDevice: false, downloadOnServer: false,
    spotify: "off", youtube: "off", duration: "today", requireCode: false,
  });

  let policy = $state<Perms | null>(null);
  let guests = $state<Guest[]>([]);
  let playlists = $state<{ id: string; name: string }[]>([]);
  let open = $state<string | null>(null);
  let error = $state("");
  let loaded = $state(false);

  async function refresh(): Promise<void> {
    try {
      const reply = await call<{ policy: Perms | null; guests: Guest[] }>("get_guest_access", {});
      policy = reply.policy ? { ...minimal(), ...reply.policy } : null;
      guests = reply.guests ?? [];
      const all = await call<{ id: string; name: string; kind?: string }[]>("list_collections", {}).catch(() => []);
      playlists = (Array.isArray(all) ? all : []).filter((c) => !c.kind || c.kind === "playlist");
      loaded = true;
    } catch { loaded = false; }
  }
  $effect(() => { if (running) void refresh(); });

  async function save(guestId: string | null, permissions: Perms | null): Promise<void> {
    error = "";
    try {
      await call("set_guest_access", guestId ? { guestId, permissions } : { permissions });
      await refresh();
    } catch (failure) { error = failure instanceof Error ? failure.message : String(failure); }
  }
  async function act(tool: string, args: Record<string, unknown>, message: string): Promise<void> {
    error = "";
    try { await call(tool, args); await refresh(); } catch { error = message; }
  }
  const change = (target: Perms, patch: Partial<Perms>) => ({ ...target, ...patch });
  const toggle = (list: string[], id: string) => (list.includes(id) ? list.filter((x) => x !== id) : [...list, id]);
</script>

{#snippet editor(p: Perms, guestId: string | null)}
  {@const put = (patch: Partial<Perms>) => void save(guestId, change(p, patch))}
  {#snippet reach(label: string, key: "library" | "editPlaylists", options: string)}
    <label class="setting-row"><span>{label}</span>
      <select value={p[key].mode} onchange={(e) => put({ [key]: { mode: e.currentTarget.value, playlists: p[key].playlists } } as Partial<Perms>)}>
        <option value="none">None</option><option value="selected">{options}</option><option value="all">All</option>
      </select></label>
    {#if p[key].mode === "selected"}
      <div class="guest-pick">{#each playlists as list (list.id)}
        <label><input type="checkbox" checked={p[key].playlists.includes(list.id)} onchange={() => put({ [key]: { mode: "selected", playlists: toggle(p[key].playlists, list.id) } } as Partial<Perms>)} /> {list.name}</label>
      {/each}{#if !playlists.length}<span class="settings-group-hint">No playlists yet.</span>{/if}</div>
    {/if}
  {/snippet}
  {#snippet flag(label: string, key: keyof Perms)}
    <label class="setting-row"><span>{label}</span>
      <input type="checkbox" checked={Boolean(p[key])} onchange={(e) => put({ [key]: e.currentTarget.checked } as Partial<Perms>)} /></label>
  {/snippet}
  {@render reach("Your library", "library", "Selected playlists")}
  {@render flag("Search online", "searchOnline")}
  <label class="setting-row"><span>Your playback</span>
    <select value={p.playback} onchange={(e) => put({ playback: e.currentTarget.value as Perms["playback"] })}>
      <option value="none">None</option><option value="queue">Add to the queue</option><option value="full">Full control</option>
    </select></label>
  {@render flag("Own playlists in their browser", "browserPlaylists")}
  {@render flag("Save their playlists on your server", "savePlaylistsOnServer")}
  {@render flag("Export playlists", "exportPlaylists")}
  {@render reach("Edit your playlists", "editPlaylists", "Selected playlists")}
  {@render flag("Save songs to their device", "saveToDevice")}
  {@render flag("Download on your server", "downloadOnServer")}
  <label class="setting-row"><span>Your Spotify account</span>
    <select value={p.spotify} onchange={(e) => put({ spotify: e.currentTarget.value as Perms["spotify"] })}>
      <option value="off">Off</option><option value="matching">Use for matching and details</option>
      <option value="search">Also Spotify search</option><option value="playlists">Also my Spotify playlists</option>
    </select></label>
  <label class="setting-row"><span>Your YouTube account</span>
    <select value={p.youtube} onchange={(e) => put({ youtube: e.currentTarget.value as Perms["youtube"] })}>
      <option value="off">Off</option><option value="playlists">Also my YouTube playlists</option>
    </select></label>
  {#if !guestId}
    <label class="setting-row"><span>Guests stay for</span>
      <select value={p.duration} onchange={(e) => put({ duration: e.currentTarget.value as Perms["duration"] })}>
        <option value="oneHour">1 hour</option><option value="today">Today</option><option value="untilStopped">Until I stop it</option>
      </select></label>
    {@render flag("Ask guests for a code", "requireCode")}
  {/if}
{/snippet}

{#if running && loaded}
  <div class="guest-access" data-testid="guest-access">
    <div class="setting-row">
      <span>Let guests listen</span>
      <input type="checkbox" data-testid="guest-switch" checked={policy !== null} disabled={busy} onchange={(e) => void save(null, e.currentTarget.checked ? minimal() : null)} />
    </div>
    <p class="settings-group-hint">Guests open your link in a browser. They start with nothing; turn on only what you want. They can never delete, change settings, use sign-ins you have not shared, see your history or other guests.</p>
    {#if policy}
      <div class="guest-defaults" data-testid="guest-defaults">
        <strong>New guests can</strong>
        {@render editor(policy, null)}
        <p class="settings-group-hint">Tip: reserve this computer's address in your router (a DHCP reservation). Guests' browser playlists are kept per address, so a changed address starts them empty.</p>
      </div>
      {#if guests.length}
        <strong>Guests now</strong>
        <ul class="guest-list" data-testid="guest-list">
          {#each guests as guest (guest.id)}
            <li>
              <div class="setting-row">
                <span>{guest.name}{guest.expiresAt ? ` · until ${new Date(guest.expiresAt * 1000).toLocaleString([], { hour: "2-digit", minute: "2-digit", month: "short", day: "numeric" })}` : ""}</span>
                <span class="guest-actions">
                  <button type="button" data-testid="guest-edit" onclick={() => (open = open === guest.id ? null : guest.id)}>What they can do</button>
                  <button type="button" data-testid="guest-keep" disabled={busy} onclick={() => void act("give_guest_lasting_access", { guestId: guest.id, name: "Guest device" }, "Could not give lasting access.")}>Give lasting access</button>
                  <button type="button" data-testid="guest-remove" disabled={busy} onclick={() => void act("revoke_paired_device", { deviceId: guest.id }, "Could not remove the guest.")}>Remove</button>
                </span>
              </div>
              {#if open === guest.id && guest.permissions}{@render editor({ ...minimal(), ...guest.permissions }, guest.id)}{/if}
            </li>
          {/each}
        </ul>
      {/if}
    {/if}
    {#if error}<p class="settings-error" role="alert">{error}</p>{/if}
  </div>
{/if}

<style>
  .guest-access { display: flex; flex-direction: column; gap: 0.4rem; }
  .guest-list { list-style: none; margin: 0; padding: 0; display: flex; flex-direction: column; gap: 0.4rem; }
  .guest-actions { display: inline-flex; flex-wrap: wrap; gap: 0.4rem; justify-content: flex-end; }
  .guest-pick { display: flex; flex-direction: column; gap: 0.2rem; padding-left: 1rem; }
</style>
