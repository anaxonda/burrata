<script lang="ts">
  import { call } from "./lib/api";
  import { webDevice } from "./lib/web-device.svelte";
  import { ADDRESS_CHANGE_NOTE, GuestPlaylists, indexedDbBackend, type GuestPlaylist } from "./lib/guest-playlists";

  /** A guest's own playlists, kept in this browser. Opens on `burrata:guest-playlists` (optionally adding one track). */
  let { store = new GuestPlaylists(indexedDbBackend()) }: { store?: GuestPlaylists } = $props();

  let open = $state(false);
  let adding = $state<string | null>(null);
  let lists = $state<GuestPlaylist[]>([]);
  let name = $state("");
  let notice = $state("");
  const allowed = $derived(webDevice.allowed);

  async function refresh(): Promise<void> { lists = await store.list(); }
  $effect(() => {
    const show = (event: Event) => {
      adding = (event as CustomEvent<{ trackId?: string }>).detail?.trackId ?? null;
      notice = "";
      open = true;
      void refresh();
    };
    window.addEventListener("burrata:guest-playlists", show);
    return () => window.removeEventListener("burrata:guest-playlists", show);
  });

  async function create(): Promise<void> {
    const made = await store.create(name);
    name = "";
    if (adding) { await store.add(made.id, [adding]); notice = `Added to ${made.name}.`; adding = null; }
    await refresh();
  }
  async function addHere(list: GuestPlaylist): Promise<void> {
    if (!adding) return;
    await store.add(list.id, [adding]);
    notice = `Added to ${list.name}.`;
    adding = null;
    await refresh();
  }
  async function save(list: GuestPlaylist, file: boolean): Promise<void> {
    notice = "";
    try {
      if (file) {
        const text = await store.exportJson(list.id);
        if (!text) return;
        const url = URL.createObjectURL(new Blob([text], { type: "application/json" }));
        const link = document.createElement("a");
        link.href = url; link.download = `${list.name}.json`; link.click();
        URL.revokeObjectURL(url);
        notice = `Exported ${list.name}.`;
      } else {
        const id = await store.saveToServer(list.id, (tool, args) => call(tool, args as Record<string, unknown>));
        if (id) {
          await webDevice.refreshGuestPermissions();
          window.dispatchEvent(new Event("burrata:guest-playlists-changed"));
        }
        notice = id ? `Saved ${list.name} on the host.` : "Could not save it on the host.";
      }
    } catch { notice = file ? "Could not export." : "The host did not allow saving this playlist."; }
  }
  async function remove(list: GuestPlaylist): Promise<void> { await store.delete(list.id); await refresh(); }
</script>

{#if open}
  <div class="guest-playlists" role="dialog" aria-label="My playlists in this browser" data-testid="guest-playlists">
    <div class="guest-playlists-head"><strong>My playlists in this browser</strong><button type="button" aria-label="Close" onclick={() => (open = false)}>×</button></div>
    <p class="guest-playlists-note" data-testid="guest-playlists-note">{ADDRESS_CHANGE_NOTE}</p>
    {#if adding}<p>Pick a playlist for this song, or make a new one.</p>{/if}
    <form onsubmit={(e) => { e.preventDefault(); void create(); }}>
      <input placeholder="New playlist name" bind:value={name} aria-label="New playlist name" />
      <button type="submit" class="primary" data-testid="guest-playlist-create">Create</button>
    </form>
    <ul>
      {#each lists as list (list.id)}
        <li data-testid="guest-playlist">
          <span>{list.name} · {list.trackIds.length} {list.trackIds.length === 1 ? "song" : "songs"}</span>
          <span class="guest-playlist-actions">
            {#if adding}<button type="button" data-testid="guest-playlist-add" onclick={() => void addHere(list)}>Add here</button>{/if}
            <button type="button" data-testid="guest-playlist-export" onclick={() => void save(list, true)}>Export</button>
            {#if allowed.savePlaylistsOnServer}<button type="button" data-testid="guest-playlist-save" onclick={() => void save(list, false)}>Save on the host</button>{/if}
            <button type="button" class="danger" onclick={() => void remove(list)}>Delete</button>
          </span>
        </li>
      {/each}
      {#if !lists.length}<li class="guest-playlists-empty">No playlists yet.</li>{/if}
    </ul>
    {#if notice}<p role="status">{notice}</p>{/if}
  </div>
{/if}

<style>
  .guest-playlists { position: fixed; inset: auto 1rem 5.5rem auto; width: min(26rem, calc(100vw - 2rem)); max-height: 70vh; overflow: auto; z-index: 60; background: var(--panel, #1c1c1f); color: inherit; border: 1px solid var(--border, #3a3a40); border-radius: 0.75rem; padding: 0.9rem; display: flex; flex-direction: column; gap: 0.6rem; }
  .guest-playlists-head { display: flex; justify-content: space-between; align-items: center; }
  .guest-playlists-note { margin: 0; font-size: 0.85em; opacity: 0.8; }
  ul { list-style: none; margin: 0; padding: 0; display: flex; flex-direction: column; gap: 0.5rem; }
  li { display: flex; flex-wrap: wrap; gap: 0.4rem; justify-content: space-between; align-items: center; }
  .guest-playlist-actions { display: inline-flex; flex-wrap: wrap; gap: 0.3rem; }
  form { display: flex; gap: 0.4rem; } form input { flex: 1; min-width: 0; }
</style>
