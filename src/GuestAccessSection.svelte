<script lang="ts">
  import { call } from "./lib/api";
  import { dismissWhile } from "./lib/dismiss";

  /** Settings → Devices and Sharing → Guests: what a guest who opens your link may do. One row per permission. */
  let { running = false, busy = false, showLink = $bindable(false), ensureSharing }: {
    running?: boolean; busy?: boolean; showLink?: boolean; ensureSharing?: () => Promise<boolean>;
  } = $props();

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
  let saving = $state(false);
  let link = $state<string | null>(null);
  let qrSvg = $state<string | null>(null);
  let admission = $state<{ expiresAt: number | null; code: string | null } | null>(null);
  let copied = $state(false);

  async function refresh(): Promise<void> {
    try {
      const reply = await call<{
        policy: Perms | null; guests: Guest[]; link: string | null; qrSvg: string | null;
        admission: { expiresAt: number | null; code: string | null } | null;
      }>("get_guest_access", {});
      policy = reply.policy ? { ...minimal(), ...reply.policy } : null;
      guests = reply.guests ?? [];
      link = reply.link ?? null;
      qrSvg = reply.qrSvg ?? null;
      admission = reply.admission ?? null;
      const all = await call<{ id: string; name: string; kind?: string }[]>("list_collections", {}).catch(() => []);
      playlists = (Array.isArray(all) ? all : []).filter((c) => !c.kind || c.kind === "playlist");
      loaded = true;
    } catch { loaded = false; }
  }
  $effect(() => {
    if (!running) return;
    void refresh();
    const timer = setInterval(() => void refresh(), 5000);
    return () => clearInterval(timer);
  });

  function openLink(): void {
    copied = false;
    showLink = true;
  }

  async function copyLink(): Promise<void> {
    if (!link) return;
    try {
      await navigator.clipboard.writeText(link);
      copied = true;
    } catch { error = "Copy the guest link from the address shown."; }
  }

  async function save(guestId: string | null, permissions: Perms, changeAdmission?: "start" | "stop"): Promise<void> {
    if (saving) return;
    saving = true;
    error = "";
    try {
      await call("set_guest_access", guestId ? { guestId, permissions } : {
        permissions, ...(changeAdmission ? { admission: changeAdmission } : {}),
      });
      await refresh();
    } catch { error = "Could not save guest access."; }
    finally { saving = false; }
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
  <fieldset disabled={saving || busy}>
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
    <label class="setting-row"><span>Next sharing window</span>
      <select value={p.duration} onchange={(e) => put({ duration: e.currentTarget.value as Perms["duration"] })}>
        <option value="oneHour">1 hour</option><option value="today">Today</option><option value="untilStopped">Until I stop it</option>
      </select></label>
    {@render flag("Ask guests for a code", "requireCode")}
  {/if}
  </fieldset>
{/snippet}

{#if running || ensureSharing}
  <button type="button" disabled={busy} onclick={openLink}>Guest QR &amp; link</button>
{/if}
{#if running && loaded}
  <div class="guest-access" data-testid="guest-access">
    <details class="guest-defaults" data-testid="guest-defaults">
      <summary>Guest permissions</summary>
      {@render editor(policy ?? minimal(), null)}
      <p class="settings-group-hint">Reserve this computer's address in your router to keep the guest link and browser playlists at the same address.</p>
    </details>
    {#if guests.length}
      <h4>Connected guests</h4>
      <ul class="guest-list" data-testid="guest-list">
        {#each guests as guest (guest.id)}
          <li>
            <div class="setting-row">
              <span>{guest.name}{guest.expiresAt ? ` · until ${new Date(guest.expiresAt * 1000).toLocaleString([], { hour: "2-digit", minute: "2-digit", month: "short", day: "numeric" })}` : ""}</span>
              <span class="guest-actions">
                <button type="button" data-testid="guest-edit" onclick={() => (open = open === guest.id ? null : guest.id)}>What they can do</button>
                <button type="button" data-testid="guest-keep" disabled={busy} onclick={() => void act("give_guest_lasting_access", { guestId: guest.id, name: `Guest device ${guest.id.slice(0, 8)}` }, "Could not give lasting access.")}>Give lasting access</button>
                <button type="button" data-testid="guest-remove" disabled={busy} onclick={() => void act("revoke_paired_device", { deviceId: guest.id }, "Could not remove the guest.")}>Remove</button>
              </span>
            </div>
            {#if open === guest.id}{@render editor({ ...minimal(), ...guest.permissions }, guest.id)}{/if}
          </li>
        {/each}
      </ul>
    {/if}
    {#if error}<p class="settings-error" role="alert">{error}</p>{/if}
  </div>
{/if}
{#if showLink}
  <div class="guest-link" role="dialog" aria-modal="true" aria-labelledby="guest-link-title" use:dismissWhile={{ open: true, onDismiss: () => (showLink = false) }}>
    <button class="guest-link-close" type="button" aria-label="Close" onclick={() => (showLink = false)}>✕</button>
    <h2 id="guest-link-title">Guest QR &amp; link</h2>
    {#if !running && ensureSharing}
      <p>Turn on network visibility to share your guest link.</p>
      <button type="button" disabled={busy} onclick={() => {
        showLink = false;
        void ensureSharing().then((started) => { if (started) showLink = true; });
      }}>Turn on network visibility</button>
    {:else}
    {#if qrSvg}<div class="guest-qr">{@html qrSvg}</div>{/if}
    {#if link}
      <a href={link} target="_blank" rel="noreferrer">{link}</a>
      <button type="button" onclick={() => void copyLink()}>{copied ? "Copied" : "Copy link"}</button>
    {:else}<p>Waiting for a browser address.</p>{/if}
    {#if admission}
      <p>{admission.expiresAt ? `Guests can join until ${new Date(admission.expiresAt * 1000).toLocaleString()}.` : "Guests can join until you stop sharing."}</p>
      {#if admission.code}<p>Guest code <strong>{admission.code}</strong></p>{/if}
      <button type="button" disabled={busy || saving} onclick={() => void save(null, policy ?? minimal(), "stop")}>Stop guest sharing</button>
    {:else}
      <p>Guest sharing is closed. This link can be used again when you start sharing.</p>
      <button type="button" data-testid="guest-start" disabled={busy || saving || !link} onclick={() => void save(null, policy ?? minimal(), "start")}>Start guest sharing</button>
    {/if}
    {/if}
    {#if error}<p class="settings-error" role="alert">{error}</p>{/if}
  </div>
{/if}

<style>
  fieldset { border: 0; margin: 0; padding: 0; min-width: 0; }
  .guest-link { position: fixed; inset: 0; z-index: 1000; display: flex; flex-direction: column; align-items: center; justify-content: center; gap: 0.6rem; padding: 1rem; overflow: auto; background: var(--bg, #111); color: var(--text, #eee); text-align: center; }
  .guest-link-close { position: absolute; top: 1rem; right: 1rem; }
  .guest-qr { width: min(60vmin, 400px); background: white; border-radius: 12px; overflow: hidden; }
  .guest-qr :global(svg) { width: 100%; height: auto; display: block; }
  .guest-link a { overflow-wrap: anywhere; }

  .guest-access { display: flex; flex-direction: column; gap: 0.4rem; }
  .guest-list { list-style: none; margin: 0; padding: 0; display: flex; flex-direction: column; gap: 0.4rem; }
  .guest-actions { display: inline-flex; flex-wrap: wrap; gap: 0.4rem; justify-content: flex-end; }
  .guest-pick { display: flex; flex-direction: column; gap: 0.2rem; padding-left: 1rem; }
</style>
