<script lang="ts">
  import SharingSheet from "./SharingSheet.svelte";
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
    duration: "oneHour" | "today" | "untilStopped"; requireCode: boolean; canStartParty: boolean;
  };
  type Guest = { id: string; name: string; expiresAt?: number | null; lastUsedAt?: number | null; permissions: Perms | null };

  const minimal = (): Perms => ({
    library: { mode: "none", playlists: [] }, searchOnline: false, playback: "none",
    browserPlaylists: false, savePlaylistsOnServer: false, exportPlaylists: false,
    editPlaylists: { mode: "none", playlists: [] }, saveToDevice: false, downloadOnServer: false,
    spotify: "off", youtube: "off", duration: "today", requireCode: false, canStartParty: false,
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
  let permissionsOpen = $state(false);
  const saved = $derived(policy ?? minimal());
  const libraryLabel = $derived(saved.library.mode === "all" ? "All music" : saved.library.mode === "selected"
    ? saved.library.playlists.length === 1
      ? playlists.find((list) => list.id === saved.library.playlists[0])?.name ?? "Selected playlist"
      : saved.library.playlists.length + " playlists"
    : "Off");

  function closePermissions() {
    permissionsOpen = false;
    open = null;
    defaultsChanged = false;
    defaultsDraft = { ...saved };
  }

  async function enablePermissions() {
    closePermissions();
    if (await ensureSharing?.()) permissionsOpen = true;
  }

  async function refresh(): Promise<void> {
    try {
      const reply = await call<{
        policy: Perms | null; guests: Guest[]; link: string | null; qrSvg: string | null;
        admission: { expiresAt: number | null; code: string | null } | null;
      }>("get_guest_access", {});
      policy = reply.policy ? { ...minimal(), ...reply.policy } : null;
      if (!defaultsChanged) defaultsDraft = policy ? { ...minimal(), ...policy } : minimal();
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
    if (!running) { loaded = false; admission = null; return; }
    void refresh();
    const timer = setInterval(() => void refresh(), 5000);
    return () => clearInterval(timer);
  });

  // Follow the saved policy until the owner edits this invitation. An ordinary
  // listening invitation must never inherit legacy control of host playback.
  let invitationOverride = $state<Perms | null>(null);
  const draft = $derived<Perms>(invitationOverride ?? { ...saved, playback: "none" });
  let defaultsDraft = $state(minimal());
  let defaultsChanged = $state(false);
  $effect(() => {
    if (!showLink || admission) invitationOverride = null;
    if (!showLink) {
      copied = false;
    }
  });

  async function copyLink(): Promise<void> {
    if (!link) return;
    try {
      await navigator.clipboard.writeText(link);
      copied = true;
    } catch { error = "Copy the guest link from the address shown."; }
  }

  async function save(guestId: string | null, permissions: Perms, changeAdmission?: "start" | "stop"): Promise<boolean> {
    if (saving) return false;
    saving = true;
    error = "";
    try {
      await call("set_guest_access", guestId ? { guestId, permissions } : {
        permissions, ...(changeAdmission ? { admission: changeAdmission } : {}),
      });
      await refresh();
      return true;
    } catch { error = "Could not save guest access."; return false; }
    finally { saving = false; }
  }
  async function act(tool: string, args: Record<string, unknown>, message: string): Promise<void> {
    error = "";
    try { await call(tool, args); await refresh(); } catch { error = message; }
  }
  const change = (target: Perms, patch: Partial<Perms>) => ({ ...target, ...patch });
  const toggle = (list: string[], id: string) => (list.includes(id) ? list.filter((x) => x !== id) : [...list, id]);
</script>

{#snippet editor(p: Perms, guestId: string | null, onChange?: (next: Perms) => void)}
  {@const put = (patch: Partial<Perms>) => {
    if (guestId) void save(guestId, change(p, patch));
    else if (onChange) onChange(change(p, patch));
    else invitationOverride = change(draft, patch);
  }}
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
  <h4>Library</h4>
  {@render reach("Your library", "library", "Selected playlists")}
  {@render flag("Search online", "searchOnline")}
  {#if guestId && p.playback !== "none"}
    <h4>Playback</h4>
    <button type="button" class="danger" onclick={() => put({ playback: "none" })}>Remove host playback access</button>
  {/if}
  <h4>Party</h4>
  {@render flag("Allow guests to start a party", "canStartParty")}
  <p class="settings-group-hint">A guest can start a party using your saved Party permissions. Party guests can search your library if you enabled library access for the party.</p>
  <details><summary>Playlists, downloads and sign-ins</summary>
  <h4>Playlists</h4>
  {@render flag("Own playlists in their browser", "browserPlaylists")}
  {@render flag("Save their playlists on your server", "savePlaylistsOnServer")}
  {@render flag("Export playlists", "exportPlaylists")}
  {@render reach("Edit your playlists", "editPlaylists", "Selected playlists")}
  <h4>Downloads</h4>
  {@render flag("Save songs to their device", "saveToDevice")}
  {@render flag("Download on your server", "downloadOnServer")}
  <h4>Your sign-ins</h4>
  {#if p.spotify !== "off" || p.youtube !== "off"}
    <p>Guests can use what you allow. They never receive your credentials.</p>
  {/if}
  <label class="setting-row"><span>Your Spotify account</span>
    <select value={p.spotify} onchange={(e) => put({ spotify: e.currentTarget.value as Perms["spotify"] })}>
      <option value="off">Off</option><option value="matching">Use for matching and details</option>
      <option value="search">Also Spotify search</option><option value="playlists">Also my Spotify playlists</option>
    </select></label>
  <label class="setting-row"><span>Your YouTube account</span>
    <select value={p.youtube} onchange={(e) => put({ youtube: e.currentTarget.value as Perms["youtube"] })}>
      <option value="off">Off</option><option value="playlists">Also my YouTube playlists</option>
    </select></label>
  </details>
  </fieldset>
{/snippet}
{#if running && loaded}
  <small class="guest-summary">
    {admission ? "Access on" : "Saved permissions"} · Library {libraryLabel} · Search {saved.searchOnline ? "on" : "off"}<br />
    {saved.duration === "oneHour" ? "1 hour" : saved.duration === "untilStopped" ? "Until stopped" : "Today"} · {saved.requireCode ? "Code required" : "No code"}{saved.canStartParty ? " · Can start a party" : ""}
  </small>
{:else if !running}
  <small class="guest-summary">Guest access off</small>
{:else}
  <small class="guest-summary">Guest permissions unavailable</small>
{/if}
<div class="sharing-actions">
  <button type="button" class="primary" disabled={busy} onclick={async () => {
    if (running || await ensureSharing?.()) showLink = true;
  }}>{admission ? "Show invite" : "Invite guests"}</button>
  <button type="button" class="secondary" data-testid="guest-permissions" aria-label="Guest permissions" onclick={() => (permissionsOpen = true)}>Permissions</button>
</div>
{#if permissionsOpen}
  <SharingSheet title="Guest permissions" onclose={closePermissions}>
  {#if !running && ensureSharing}
    <p class="settings-group-hint">Turn on network visibility to load guest permissions. Guests still need an invitation.</p>
    <button type="button" class="primary" disabled={busy} onclick={() => void enablePermissions()}>Turn on network visibility</button>
  {:else if running && loaded}
  <div class="guest-access" data-testid="guest-access">
    <div class="setting-row">
      <span>{admission ? "Guest access on" : "Guest access off"}</span>
      {#if admission && !showLink}
        <button type="button" class="danger" disabled={busy || saving} onclick={() => void save(null, policy ?? minimal(), "stop")}>Stop guest sharing</button>
      {/if}
    </div>
    <details open class="guest-defaults" data-testid="guest-defaults">
      <summary>Guest permissions · {defaultsDraft.duration === "oneHour" ? "1 hour" : defaultsDraft.duration === "untilStopped" ? "Until stopped" : "Today"} · {defaultsDraft.requireCode ? "Code required" : "No code"}{defaultsDraft.canStartParty ? " · Can start a party" : ""}</summary>
      <p class="settings-group-hint">{admission ? "Stop guest sharing to change defaults." : "Applies to new guests."}</p>
      <fieldset disabled={saving || busy || Boolean(admission)}>
        <label class="setting-row"><span>Link duration</span>
          <select value={defaultsDraft.duration} onchange={(e) => {
            defaultsDraft = change(defaultsDraft, { duration: e.currentTarget.value as Perms["duration"] });
            defaultsChanged = true;
          }}>
            <option value="oneHour">1 hour</option><option value="today">Today</option><option value="untilStopped">Until I stop it</option>
          </select>
        </label>
        <label class="setting-row"><span>Require a code</span><input type="checkbox" checked={defaultsDraft.requireCode} onchange={(e) => {
          defaultsDraft = change(defaultsDraft, { requireCode: e.currentTarget.checked });
          defaultsChanged = true;
        }} /></label>
        {@render editor(defaultsDraft, null, (next) => { defaultsDraft = next; defaultsChanged = true; })}
      </fieldset>
      <button type="button" class="primary" data-testid="guest-defaults-save" disabled={saving || busy || Boolean(admission) || !defaultsChanged} onclick={async () => {
        if (await save(null, defaultsDraft)) defaultsChanged = false;
      }}>Save permissions</button>
    </details>
    {#if guests.length}
      <h4>Connected guests</h4>
      <ul class="guest-list" data-testid="guest-list">
        {#each guests as guest (guest.id)}
          <li>
            <div class="setting-row">
              <span>{guest.name}{guest.expiresAt ? ` · until ${new Date(guest.expiresAt * 1000).toLocaleString([], { hour: "2-digit", minute: "2-digit", month: "short", day: "numeric" })}` : ""}{guest.permissions?.canStartParty ? " · Can start a party" : ""}</span>
              <span class="guest-actions">
                <button type="button" class="secondary" data-testid="guest-edit" onclick={() => (open = open === guest.id ? null : guest.id)}>What they can do</button>
                <button type="button" class="secondary" data-testid="guest-keep" disabled={busy} onclick={() => {
                  if (window.confirm(`Give ${guest.name} lasting access as one of your devices?`)) {
                    void act("give_guest_lasting_access", { guestId: guest.id, name: `Guest device ${guest.id.slice(0, 8)}` }, "Could not give lasting access.");
                  }
                }}>Give lasting access</button>
                <button type="button" class="danger" data-testid="guest-remove" disabled={busy} onclick={() => void act("revoke_paired_device", { deviceId: guest.id }, "Could not remove the guest.")}>Remove</button>
              </span>
            </div>
            {#if open === guest.id}{@render editor({ ...minimal(), ...guest.permissions }, guest.id)}{/if}
          </li>
        {/each}
      </ul>
    {/if}
    {#if error}<p class="settings-error" role="alert">{error}</p>{/if}
  </div>
  {:else}
    <p class="settings-group-hint">Guest permissions are unavailable.</p>
  {/if}
  </SharingSheet>
{/if}
{#if showLink}
  <div class="guest-link" role="dialog" aria-modal="true" aria-labelledby="guest-link-title" use:dismissWhile={{ open: true, onDismiss: () => (showLink = false) }}>
    <button class="guest-link-close icon-button" type="button" aria-label="Close" onclick={() => (showLink = false)}>✕</button>
    <h2 id="guest-link-title">Guest QR &amp; link</h2>
    {#if !running && ensureSharing}
      <p>Turn on network visibility to share your guest link.</p>
      <button type="button" class="primary" disabled={busy} onclick={() => {
        showLink = false;
        void ensureSharing().then((started) => { if (started) showLink = true; });
      }}>Turn on network visibility</button>
    {:else}
    {#if admission}
    {#if qrSvg}<div class="guest-qr">{@html qrSvg}</div>{/if}
    {#if link}
      <a href={link} target="_blank" rel="noreferrer">{link}</a>
      <button type="button" class="secondary" onclick={() => void copyLink()}>{copied ? "Copied" : "Copy link"}</button>
    {:else}<p>Waiting for a browser address.</p>{/if}
      <p>{admission.expiresAt ? `Guests can join until ${new Date(admission.expiresAt * 1000).toLocaleString()}.` : "Guests can join until you stop sharing."}</p>
      {#if admission.code}<p>Guest code <strong>{admission.code}</strong></p>{/if}
      <button type="button" class="danger" disabled={busy || saving} onclick={() => void save(null, policy ?? minimal(), "stop")}>Stop guest sharing</button>
    {:else}
      <fieldset disabled={busy || saving}>
        {#if invitationOverride}
          <button type="button" class="secondary" onclick={() => (invitationOverride = null)}>Reset to defaults</button>
        {:else if policy}
          <p class="settings-group-hint">Using saved guest permissions.</p>
        {/if}
        <label class="setting-row"><span>Access</span>
          <select value={draft.duration} onchange={(event) => (invitationOverride = change(draft, { duration: event.currentTarget.value as Perms["duration"] }))}>
            <option value="oneHour">1 hour</option><option value="today">Today</option><option value="untilStopped">Until I stop it</option>
          </select>
        </label>
        <label class="setting-row"><span>Require a code</span><input type="checkbox" checked={draft.requireCode} onchange={(event) => (invitationOverride = change(draft, { requireCode: event.currentTarget.checked }))} /></label>
        <details><summary>Permissions{draft.canStartParty ? " · Can start a party" : ""}</summary>{@render editor(draft, null)}</details>
      </fieldset>
      <button type="button" class="primary" data-testid="guest-start" disabled={busy || saving || !loaded || !link} onclick={() => void save(null, draft, "start")}>Create link</button>
    {/if}
    {/if}
    {#if error}<p class="settings-error" role="alert">{error}</p>{/if}
  </div>
{/if}

<style>
  fieldset { border: 0; margin: 0; padding: 0; min-width: 0; }
  .guest-link { position: fixed; inset: 0; z-index: 1000; display: flex; flex-direction: column; align-items: center; justify-content: safe center; gap: 0.6rem; padding: 3rem 1rem; overflow: auto; background: var(--bg, #111); color: var(--text, #eee); text-align: center; }
  .guest-link-close { position: absolute; top: 1rem; right: 1rem; }
  .guest-qr { width: min(60vmin, 400px); background: white; border-radius: 12px; overflow: hidden; }
  .guest-qr :global(svg) { width: 100%; height: auto; display: block; }
  .guest-link a { overflow-wrap: anywhere; }

  .guest-summary { color: var(--muted); overflow-wrap: anywhere; }
  .guest-access { display: flex; flex-direction: column; gap: 0.4rem; }
  .guest-list { list-style: none; margin: 0; padding: 0; display: flex; flex-direction: column; gap: 0.4rem; }
  .guest-actions { display: inline-flex; flex-wrap: wrap; gap: 0.4rem; justify-content: flex-end; }
  .guest-pick { display: flex; flex-direction: column; gap: 0.2rem; padding-left: 1rem; }
</style>
