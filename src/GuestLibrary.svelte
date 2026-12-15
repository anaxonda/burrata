<script lang="ts">
  import ListHeader from "./ListHeader.svelte";
  import PhoneSheet from "./PhoneSheet.svelte";
  import TrackList from "./TrackList.svelte";
  import type { GuestLibraryAccess, Reach } from "./lib/my-permissions";
  import type { Collection, Track } from "./lib/types";

  let { access, call, onPlay, onNext, onQueue, playingTrack, bufferingTrack, paused, playbackFailed,
    playlistTool, canCreate = false, canExport = false, editPlaylists, onPlaylistCreated, onBrowserPlaylists }: {
    access: GuestLibraryAccess;
    call: <T>(command: string, args?: Record<string, unknown>) => Promise<T>;
    onPlay: (track: Track, tracks: Track[], index: number) => void | Promise<void>;
    onNext?: (track: Track) => void;
    onQueue?: (track: Track) => void;
    playingTrack?: Track | null;
    bufferingTrack?: Track | null;
    paused?: boolean;
    playbackFailed?: boolean;
    playlistTool?: <T>(command: string, args: Record<string, unknown>) => Promise<T>;
    canCreate?: boolean;
    canExport?: boolean;
    editPlaylists?: { mode: Reach; playlists?: string[] };
    onPlaylistCreated?: () => Promise<void>;
    onBrowserPlaylists?: () => void;
  } = $props();

  type Source = "saved" | "playlists" | "jellyfin" | "subsonic";
  const sourceNames: Record<Source, string> = {
    saved: "Saved music", playlists: "Playlists", jellyfin: "Jellyfin", subsonic: "Subsonic",
  };
  const sources = $derived<Source[]>([
    ...(access.savedLibrary === true ? ["saved" as const] : []),
    ...(access.playlists?.mode === "all" || access.playlists?.mode === "selected" ? ["playlists" as const] : []),
    ...(access.jellyfin === true ? ["jellyfin" as const] : []),
    ...(access.subsonic === true ? ["subsonic" as const] : []),
  ]);
  let preferredSource = $state<Source | null>(null);
  const source = $derived(preferredSource && sources.includes(preferredSource) ? preferredSource : sources[0]);
  let playlist = $state<Collection | null>(null);
  const selectedPlaylist = $derived(source === "playlists" && playlist &&
    (access.playlists?.mode === "all" || access.playlists?.playlists?.includes(playlist.id)) ? playlist : null);
  const playlistIndex = $derived(source === "playlists" && !selectedPlaylist);
  const listName = $derived(selectedPlaylist?.name ?? (source ? sourceNames[source] : "library"));
  let query = $state("");
  let offset = $state(0);
  const limit = 100;
  let scrollElement = $state<HTMLElement>();
  type Result = { key: string; tracks?: Track[]; collections?: Collection[]; total?: number; failed?: true };
  let result = $state<Result | null>(null);
  let retry = $state(0);
  const requestKey = $derived(JSON.stringify([source, selectedPlaylist?.id, playlistIndex ? "" : query.trim(), offset, retry]));
  const current = $derived(result?.key === requestKey ? result : null);
  const collections = $derived((current?.collections ?? []).filter(row =>
    (access.playlists?.mode === "all" || access.playlists?.playlists?.includes(row.id)) &&
    row.name.toLocaleLowerCase().includes(query.trim().toLocaleLowerCase())));
  const canChooseDestination = $derived(Boolean(playlistTool && editPlaylists && editPlaylists.mode !== "none" &&
    (access.playlists?.mode === "all" || access.playlists?.mode === "selected" &&
      access.playlists.playlists?.some(id => editPlaylists?.mode === "all" || editPlaylists?.playlists?.includes(id)))));
  let editor = $state<{ track: Track | null } | null>(null);
  let destinations = $state<Collection[]>([]);
  let destination = $state("");
  let playlistName = $state("");
  let editing = $state(false);
  let playlistError = $state("");
  let playlistNotice = $state("");
  let exporting = $state(false);
  let editorRequest = 0;

  async function exportPlaylist() {
    if (!selectedPlaylist || !canExport || exporting) return;
    exporting = true;
    try {
      await call("export_portable_playlist", { collectionId: selectedPlaylist.id });
      playlistNotice = "Playlist exported.";
    } catch {
      playlistNotice = "Could not export the host playlist.";
    } finally { exporting = false; }
  }

  async function openPlaylistEditor(track: Track | null) {
    const request = ++editorRequest;
    editor = { track };
    destinations = [];
    destination = "";
    playlistName = "";
    playlistError = "";
    if (!track || !canChooseDestination) return;
    try {
      const rows = await call<Collection[]>("list_collections");
      if (editorRequest !== request) return;
      destinations = rows.filter(row => (access.playlists?.mode === "all" || access.playlists?.playlists?.includes(row.id)) &&
        (editPlaylists?.mode === "all" || editPlaylists?.playlists?.includes(row.id)));
      destination = destinations.find(row => row.id === selectedPlaylist?.id)?.id ?? destinations[0]?.id ?? "";
    } catch {
      if (editorRequest === request) playlistError = "Could not load editable playlists.";
    }
  }

  function closePlaylistEditor() {
    if (!editing) { editorRequest++; editor = null; }
  }
  $effect(() => {
    const refresh = () => { if (source === "playlists") retry++; };
    window.addEventListener("burrata:guest-playlists-changed", refresh);
    return () => window.removeEventListener("burrata:guest-playlists-changed", refresh);
  });

  async function writePlaylist() {
    if (!editor || !playlistTool || editing) return;
    const { track } = editor;
    let id = destination;
    const name = playlistName.trim();
    if (!id && (!canCreate || !name)) return;
    editing = true;
    playlistError = "";
    try {
      if (!id) {
        const created = await playlistTool<{ playlistId: string }>("create_playlist", { name });
        if (!created.playlistId) throw new Error("The server did not return a playlist.");
        id = created.playlistId;
        destinations = [...destinations, { id, name, trackCount: 0 }];
        destination = id;
        playlistName = "";
        await onPlaylistCreated?.();
        retry++;
      }
      if (track) await playlistTool("add_tracks_to_playlist", { playlistId: id, trackIds: [track.id] });
      playlistNotice = track ? "Added to the host playlist." : "Playlist created on the host.";
      if (track) retry++;
      editor = null;
    } catch {
      playlistError = id && track ? "Could not add this track to the host playlist." : "Could not create the host playlist.";
    } finally {
      editing = false;
    }
  }

  function choose(next: Source, collection: Collection | null = null) {
    preferredSource = next;
    playlist = collection;
    query = "";
    moveTo(0);
  }

  function moveTo(start: number) {
    offset = start;
    if (scrollElement) scrollElement.scrollTop = 0;
  }

  $effect(() => {
    const key = requestKey;
    const selected = source;
    if (!selected) return;
    const index = playlistIndex;
    const id = selectedPlaylist?.id;
    const page = { query: index ? "" : query.trim(), offset, limit };
    let active = true;
    const load = async () => {
      try {
        if (index) {
          const rows = await call<Collection[]>("list_collections");
          if (active) result = { key, collections: rows };
        } else {
          const tracks = selected === "jellyfin" || selected === "subsonic"
            ? await call<{ tracks: Track[]; total: number }>(`browse_${selected}`, page)
            : await call<{ tracks: Track[]; total: number }>("list_tracks_page", {
                ...page, view: id ? "collections" : "library", ...(id ? { collectionId: id } : {}),
              });
          if (active) result = { key, tracks: tracks.tracks, total: tracks.total };
        }
      } catch {
        if (active) result = { key, failed: true };
      }
    };
    const timer = setTimeout(() => void load(), page.query && !index ? 150 : 0);
    return () => { active = false; clearTimeout(timer); };
  });
</script>

{#snippet createPlaylistButton()}
  <button type="button" onclick={() => void openPlaylistEditor(null)}>New host playlist</button>
{/snippet}

{#snippet browserPlaylistsButton()}
  {#if onBrowserPlaylists}<button type="button" onclick={onBrowserPlaylists}>My playlists in this browser</button>{/if}
{/snippet}

<section class="guest-library" aria-label="Shared library" bind:this={scrollElement}>
  {#if source}
    {#snippet playlistBack()}
      {#if selectedPlaylist}
        <button type="button" aria-label="Back to shared playlists" onclick={() => choose("playlists")}>←</button>
        {#if canExport}<button type="button" disabled={exporting} onclick={() => void exportPlaylist()}>Export playlist</button>{/if}
      {:else if canCreate && playlistTool && (playlistIndex || !sources.includes("playlists"))}{@render createPlaylistButton()}{/if}
    {/snippet}
    <div class="guest-library-filter sticky-toolbar">
      <ListHeader bind:value={query} {listName} oninput={() => { if (!playlistIndex) moveTo(0); }}
        trailing={playlistBack} />
    </div>
    {#if sources.length > 1}
      <nav aria-label="Shared library sources" class="section-switcher">
        {#each sources as item (item)}
          <button type="button" aria-pressed={source === item} onclick={() => choose(item)}>{sourceNames[item]}</button>
        {/each}
      </nav>
    {/if}
    {#if playlistIndex || !sources.includes("playlists")}{@render browserPlaylistsButton()}{/if}
    {#if playlistNotice}<p role="status">{playlistNotice}</p>{/if}
    {#if current?.failed}
      <p role="alert">Could not load {listName}.</p>
      <button type="button" onclick={() => retry++}>Retry</button>
    {:else if !current}
      <p role="status">Loading {listName}…</p>
    {:else if playlistIndex}
      {#each collections as collection (collection.id)}
        <button type="button" class="guest-playlist-row" onclick={() => choose("playlists", collection)}>{collection.name}</button>
      {:else}
        <p>No matching playlists.</p>
      {/each}
    {:else if current.tracks?.length}
      <TrackList tracks={current.tracks} listLabel={listName} {onPlay} {onNext} {onQueue} {playingTrack}
        onPlaylist={playlistTool && (canCreate || canChooseDestination) ? track => openPlaylistEditor(track) : undefined}
        {bufferingTrack} {paused} {playbackFailed} showNotes={false} presentation="playlist" scrollContainer={scrollElement} />
      {#if offset > 0 || offset + limit < (current.total ?? 0)}
        <div class="guest-library-pages">
          {#if offset > 0}<button type="button" onclick={() => moveTo(offset - limit)}>Previous tracks</button>{/if}
          {#if offset + limit < (current.total ?? 0)}<button type="button" onclick={() => moveTo(offset + limit)}>Next tracks</button>{/if}
        </div>
      {/if}
    {:else}
      <p>No matching tracks.</p>
    {/if}
  {:else}
    <p>The host has not shared any music yet.</p>
    {#if canCreate && playlistTool}{@render createPlaylistButton()}{/if}
    {@render browserPlaylistsButton()}
  {/if}
</section>

{#if editor}
  <PhoneSheet label="Host playlist" title={editor.track ? "Add to a host playlist" : "New host playlist"} onClose={closePlaylistEditor}>
    <form class="host-playlist-editor" onsubmit={event => { event.preventDefault(); void writePlaylist(); }}>
      {#if editor.track && destinations.length}
        <label>Host playlist
          <select aria-label="Host playlist" bind:value={destination} disabled={editing}>
            {#if canCreate}<option value="">New playlist</option>{/if}
            {#each destinations as row (row.id)}<option value={row.id}>{row.name}</option>{/each}
          </select>
        </label>
      {/if}
      {#if !destination && canCreate}<label>Name <input bind:value={playlistName} maxlength="160" disabled={editing} /></label>{/if}
      {#if playlistError}<p role="alert">{playlistError}</p>{/if}
      <button type="submit" class="primary" disabled={editing || (!destination && (!canCreate || !playlistName.trim()))}>
        {editor.track ? "Add track" : "Create playlist"}
      </button>
    </form>
  </PhoneSheet>
{/if}

<style>
  .guest-library { min-height: 0; flex: 1; overflow: auto; }
  .guest-library-filter { padding: env(safe-area-inset-top, 0px) 8px 0; }
  .guest-library :is(nav, .guest-library-pages) { display: flex; flex-wrap: wrap; gap: 6px; padding: 8px; }
  .guest-library p { margin-inline: 8px; }
  .guest-playlist-row { display: block; width: 100%; padding: 8px; min-height: 44px; text-align: start; }
  .host-playlist-editor { display: grid; gap: 8px; padding: 8px; }
</style>
