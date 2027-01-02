<script lang="ts">
  import SettingChoice from "./SettingChoice.svelte";
  import SettingRow from "./SettingRow.svelte";
  type Collection = { id: string; name: string; trackCount: number };
  type Preferences = { favoritesPlaylistId: string; shortcuts: (string | null)[]; shortcutBindings?: string[] };
  let { part = "all", preferences, collections, call, onchange, oncollections, includeYtdlpSearchDefault = false, onYtdlpSearchDefaultChange = () => {} }: {
    /** Render one part so Settings can place each in its own group. */
    part?: "all" | "favorites" | "shortcuts" | "exports";
    preferences: Preferences;
    collections: Collection[];
    call: <T = unknown>(command: string, args?: Record<string, unknown>) => Promise<T>;
    onchange: (value: Preferences) => void;
    oncollections?: () => void | Promise<void>;
    includeYtdlpSearchDefault?: boolean;
    onYtdlpSearchDefaultChange?: (enabled: boolean) => void;
  } = $props();
  let shortcutsOpen = $state(false);
  let newName = $state("");
  let bindings = $state<string[]>([]);
  let saving = $state(false);
  let error = $state("");

  async function assign(slot: number, collectionId: string) {
    await run(async () => {
      const updated = await call<Preferences>("set_playlist_shortcut", {
        slot, collectionId: collectionId || null,
      });
      onchange(updated);
    });
  }

  async function saveBinding(slot: number) {
    await run(async () => {
      const updated = await call<Preferences>("set_playlist_shortcut_binding", {
        slot, binding: bindings[slot],
      });
      onchange(updated);
      bindings = [...(updated.shortcutBindings ?? [])];
    });
  }

  async function setFavoritesPlaylist(collectionId: string) {
    await run(async () => {
      const updated = await call<Preferences>("set_favorites_playlist", { collectionId });
      onchange(updated);
    });
  }

  async function createAndAssign() {
    const name = newName.trim();
    if (!name) return;
    await run(async () => {
      const created = await call<Collection>("create_collection", { name });
      const current = [...preferences.shortcuts];
      const slot = current.findIndex(value => !value);
      if (slot >= 0) {
        const updated = await call<Preferences>("set_playlist_shortcut", { slot, collectionId: created.id });
        onchange(updated);
      }
      newName = "";
      await onchangeCollections();
    });
  }

  async function run(action: () => Promise<void>) {
    saving = true;
    error = "";
    try { await action(); }
    catch (failure) { error = String(failure); }
    finally { saving = false; }
  }

  async function onchangeCollections() { await oncollections?.(); }
  $effect(() => { bindings = [...(preferences.shortcutBindings ?? Array.from({ length: 9 }, (_, index) => `Alt+${index + 1}`))]; });
</script>

{#if part === "all" || part === "favorites"}
  <SettingRow id="playlist-settings-title" label="Liked Songs playlist" hint="Where the heart saves songs." info="Existing playlists keep their tracks when you switch.">
    <SettingChoice label="Liked Songs playlist" value={preferences.favoritesPlaylistId} disabled={saving} options={[...(collections.some(collection => collection.id === preferences.favoritesPlaylistId) ? [] : [{ value: preferences.favoritesPlaylistId, label: "Missing playlist · choose a new target" }]), ...collections.map(collection => ({ value: collection.id, label: collection.name }))]} onchange={value => void setFavoritesPlaylist(value)} />
  </SettingRow>
{/if}
{#if part === "all" || part === "shortcuts"}
  <details class="playlist-shortcuts" id="playlist-shortcuts-settings" bind:open={shortcutsOpen}>
    <summary>Playlist shortcuts</summary>
    {#if shortcutsOpen}
    <p>Assign playlists and keys to the nine shortcut slots.</p>
  <div class="slots">
    {#each Array.from({ length: 9 }, (_, index) => index) as slot}
      <div class="slot-card">
        <label>
          <span class="key">{slot + 1}</span>
          <SettingChoice label={`Playlist shortcut ${slot + 1}`} value={preferences.shortcuts[slot] ?? ""} disabled={saving} options={[{ value: "", label: "Unassigned" }, ...collections.map(collection => ({ value: collection.id, label: collection.name }))]} onchange={value => void assign(slot, value)} />
        </label>
        <label class="binding">
          <span>Key</span>
          <input aria-label={`Shortcut key ${slot + 1}`} value={bindings[slot] ?? ""} disabled={saving}
            onchange={event => { bindings[slot] = event.currentTarget.value; void saveBinding(slot); }} />
        </label>
      </div>
    {/each}
  </div>
  <form onsubmit={event => { event.preventDefault(); void createAndAssign(); }}>
    <input bind:value={newName} maxlength="120" placeholder="New playlist name" aria-label="New playlist name" disabled={saving} />
    <button type="submit" class="primary" disabled={saving || !newName.trim()}>Create playlist</button>
  </form>
    {/if}
  </details>
{/if}
{#if part === "all" || part === "exports"}
  <SettingRow id="playlist-export-settings" label="Search links in exported playlists" info="Songs without a link get a search that some players use to find them online. Each export can change this.">
    <input type="checkbox" class="setting-switch" role="switch" id="playlist-export-search-links-setting" checked={includeYtdlpSearchDefault}
      onchange={event => onYtdlpSearchDefaultChange(event.currentTarget.checked)} />
  </SettingRow>
{/if}
{#if error}<p class="error" role="alert">{error}</p>{/if}

<style>
  p { margin:0 0 8px; color:var(--muted); font-size:12px; }
  .playlist-shortcuts > summary { cursor:pointer; font-weight:600; padding:10px 0; font-size:13px; }
  .slots { display:grid; grid-template-columns:repeat(3,minmax(0,1fr)); gap:8px; margin-bottom:8px; }
  .slot-card { min-width:0; display:grid; gap:6px; padding:8px; border:1px solid var(--line); border-radius:var(--preset-corner, 8px); }
  .binding { margin-left:34px; }
  .binding > span { width:25px; color:var(--muted); font-size:10px; }
  .slot-card label { display:flex; flex-direction:row; align-items:center; gap:8px; min-width:0; margin:0; }
  .key { display:grid; place-items:center; width:26px; height:26px; flex:none; border:1px solid var(--line); border-radius:var(--preset-corner, 6px); color:var(--muted); font-size:11px; }
  .slot-card select,.slot-card input,form input { min-width:0; width:100%; }
  form { display:flex; gap:8px; }
  form button { flex:none; }
  .error { color:var(--danger,#d66); }
  @media(max-width:600px) { .slots { grid-template-columns:repeat(2,minmax(0,1fr)); } }
  /* Two cards leave no room for the playlist name on a phone. */
  @media(max-width:480px) { .slots { grid-template-columns:minmax(0,1fr); } }
</style>
