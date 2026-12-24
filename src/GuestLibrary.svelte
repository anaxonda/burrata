<script lang="ts">
  import { setScrollTop } from "./lib/page-scroll";
  import type { Snippet } from "svelte";
  import Tabs from "./Tabs.svelte";
  import ListHeader from "./ListHeader.svelte";
  import PhoneSheet from "./PhoneSheet.svelte";
  import Dialog from "./Dialog.svelte";
  import ActionMenu from "./ActionMenu.svelte";
  import MenuIcon from "./MenuIcon.svelte";
  import { confirmDialog } from "./lib/confirm.svelte";
  import TrackList from "./TrackList.svelte";
  import type { GuestLibraryAccess, Reach } from "./lib/my-permissions";
  import type { Collection, Track } from "./lib/types";
  import { ADDRESS_CHANGE_NOTE, getGuestPlaylistStore, parseGuestExport, type GuestPlaylists, type ParsedGuestExport, HostRefusedTracks } from "./lib/guest-playlists";
  import { FIRST_CREATE_HINT, isGuestCollection } from "./lib/guest-collections";

  let { access, call, onPlay, onNext, onQueue, playingTrack, bufferingTrack, paused, playbackFailed,
    playlistTool, canCreate = false, canExport = false, editPlaylists, onPlaylistCreated, browserPlaylists = false, store = getGuestPlaylistStore(), pageActions }: {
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
    /** Playlists kept in this browser, shown beside the host's as "Yours". */
    browserPlaylists?: boolean;
    store?: GuestPlaylists;
    /** The phone page's options button, which the other lists carry in this row too. */
    pageActions?: Snippet;
  } = $props();

  type Source = "saved" | "playlists" | "jellyfin" | "subsonic";
  const sourceNames: Record<Source, string> = {
    saved: "Saved music", playlists: "Playlists", jellyfin: "Jellyfin", subsonic: "Subsonic",
  };
  const sources = $derived<Source[]>([
    ...(access.savedLibrary === true ? ["saved" as const] : []),
    ...(access.playlists?.mode === "all" || access.playlists?.mode === "selected" || browserPlaylists ? ["playlists" as const] : []),
    ...(access.jellyfin === true ? ["jellyfin" as const] : []),
    ...(access.subsonic === true ? ["subsonic" as const] : []),
  ]);
  let preferredSource = $state<Source | null>(null);
  const source = $derived(preferredSource && sources.includes(preferredSource) ? preferredSource : sources[0]);
  let playlist = $state<Collection | null>(null);
  const hostCovers = (id: string) => access.playlists?.mode === "all" || access.playlists?.playlists?.includes(id) === true;
  const selectedPlaylist = $derived(source === "playlists" && playlist &&
    (isGuestCollection(playlist.id) ? browserPlaylists : hostCovers(playlist.id)) ? playlist : null);
  const mineSelected = $derived(Boolean(selectedPlaylist && isGuestCollection(selectedPlaylist.id)));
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
  const matching = $derived((current?.collections ?? []).filter(row =>
    row.name.toLocaleLowerCase().includes(query.trim().toLocaleLowerCase())));
  const collections = $derived(matching.filter(row => !isGuestCollection(row.id) && hostCovers(row.id)));
  const mine = $derived(browserPlaylists ? matching.filter(row => isGuestCollection(row.id)) : []);
  const canChooseHostDestination = $derived(Boolean(playlistTool && editPlaylists && editPlaylists.mode !== "none" &&
    (access.playlists?.mode === "all" || access.playlists?.mode === "selected" &&
      access.playlists.playlists?.some(id => editPlaylists?.mode === "all" || editPlaylists?.playlists?.includes(id)))));
  const canChooseDestination = $derived(canChooseHostDestination || browserPlaylists);
  let renaming = $state<string | null>(null);
  /** The name being typed for a new playlist of the guest's own; null when not asking. */
  let naming = $state<string | null>(null);
  let hint = $state(false);
  let editor = $state<{ track: Track } | null>(null);
  /** The open ⋯ menu: the opened playlist's, or the one of the "Yours" section. */
  let menu = $state<{ kind: "playlist" | "yours"; rect: DOMRect } | null>(null);
  let importInput = $state<HTMLInputElement>();
  let destinations = $state<Collection[]>([]);
  const myDestinations = $derived(destinations.filter(row => isGuestCollection(row.id)));
  const hostDestinations = $derived(destinations.filter(row => !isGuestCollection(row.id)));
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

  async function openPlaylistEditor(track: Track) {
    const request = ++editorRequest;
    editor = { track };
    destinations = [];
    destination = "";
    playlistName = "";
    playlistError = "";
    if (!canChooseDestination) return;
    try {
      const rows = await call<Collection[]>("list_collections");
      if (editorRequest !== request) return;
      destinations = rows.filter(row => isGuestCollection(row.id) ? browserPlaylists : hostCovers(row.id) &&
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

  async function firstCreateHintSeen(): Promise<boolean> {
    try {
      if (localStorage.getItem("burrata.guest.playlistHint") === "1") return true;
      localStorage.setItem("burrata.guest.playlistHint", "1");
    } catch { /* storage unavailable: show every time */ }
    return false;
  }
  async function renameMine(name: string) {
    if (!selectedPlaylist || !name.trim()) return;
    await call("rename_collection", { collectionId: selectedPlaylist.id, name: name.trim() });
    playlist = { ...selectedPlaylist, name: name.trim() };
    renaming = null;
    retry++;
  }
  async function deleteMine() {
    const doomed = selectedPlaylist;
    if (!doomed || !(await confirmDialog("It is kept only in this browser, so it cannot be restored.", { title: `Delete "${doomed.name}"?`, confirmLabel: "Delete", danger: true }))) return;
    await call("delete_collection", { collectionId: doomed.id });
    choose("playlists");
  }
  function download(name: string, text: string) {
    const url = URL.createObjectURL(new Blob([text], { type: "application/json" }));
    const link = document.createElement("a");
    link.href = url; link.download = name; link.click();
    URL.revokeObjectURL(url);
  }
  async function exportMine() {
    if (!selectedPlaylist) return;
    const text = await store.exportJson(selectedPlaylist.id.slice("guest:".length));
    if (text) { download(`${selectedPlaylist.name}.json`, text); playlistNotice = "Playlist exported."; }
  }
  async function saveMineToHost() {
    if (!selectedPlaylist || !playlistTool) return;
    try {
      const id = await store.saveToServer(selectedPlaylist.id.slice("guest:".length), (tool, args) => playlistTool(tool, args as Record<string, unknown>));
      playlistNotice = id ? `Saved ${selectedPlaylist.name} on the host.` : "Could not save it on the host.";
      if (id) await onPlaylistCreated?.();
    } catch (failure) {
      playlistNotice = failure instanceof HostRefusedTracks ? failure.message : "The host did not allow saving this playlist.";
    }
  }
  async function importMine(file: File | undefined) {
    if (!file) return;
    let parsed: ParsedGuestExport;
    try { parsed = parseGuestExport(await file.text(), file.name.replace(/\.json$/i, "")); }
    catch { playlistNotice = "That file is not a Burrata playlist."; return; }
    try {
      const made = await call<Collection>("create_collection", { name: parsed.name });
      // Only entries with a saved snapshot can be shown and played; the order and repeats of those are kept.
      const known = new Set(parsed.tracks.map(track => track.id));
      const ids = parsed.trackIds.filter(id => known.has(id));
      if (ids.length) await call("append_playlist_entries", { collectionId: made.id, trackIds: ids, tracks: parsed.tracks });
      playlistNotice = parsed.unresolved
        ? `Imported ${ids.length} ${ids.length === 1 ? "track" : "tracks"}. ${parsed.unresolved} could not be restored: this file was exported by an older version without track details.`
        : "Playlist imported.";
      retry++;
    } catch { playlistNotice = "Could not import that playlist."; }
  }
  async function newMine(name: string) {
    if (!name.trim()) return;
    naming = null;
    await call("create_collection", { name: name.trim() });
    if (!(await firstCreateHintSeen())) hint = true;
    retry++;
  }

  // A new playlist is always the guest's own; "Save to host" is the one way to make one on the host.
  async function writePlaylist() {
    if (!editor || editing) return;
    const { track } = editor;
    let id = destination;
    const name = playlistName.trim();
    if (!id && (!browserPlaylists || !name)) return;
    editing = true;
    playlistError = "";
    try {
      if (!id) {
        const made = await call<Collection>("create_collection", { name });
        id = made.id; destinations = [...destinations, made]; destination = id; playlistName = "";
        if (!(await firstCreateHintSeen())) hint = true;
      }
      if (isGuestCollection(id)) {
        await call("append_playlist_entries", { collectionId: id, tracks: [track] });
        playlistNotice = "Added to your playlist.";
      } else {
        await playlistTool!("add_tracks_to_playlist", { playlistId: id, trackIds: [track.id] });
        playlistNotice = "Added to the host playlist.";
      }
      retry++;
      editor = null;
    } catch {
      playlistError = !id ? "Could not create the playlist." : isGuestCollection(id) ? "Could not add this track to your playlist." : "Could not add this track to the host playlist.";
    } finally {
      editing = false;
    }
  }

  function openMenu(kind: "playlist" | "yours", event: MouseEvent) {
    menu = { kind, rect: (event.currentTarget as HTMLElement).getBoundingClientRect() };
  }
  function fromMenu(run: () => unknown) {
    menu = null;
    void run();
  }

  function choose(next: Source, collection: Collection | null = null) {
    preferredSource = next;
    playlist = collection;
    query = "";
    moveTo(0);
  }

  function moveTo(start: number) {
    offset = start;
    if (scrollElement) setScrollTop(scrollElement, 0);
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

{#snippet hintNote()}
  {#if hint}<p role="status" data-testid="guest-playlist-hint">{FIRST_CREATE_HINT} {ADDRESS_CHANGE_NOTE} On iPhone or iPad, a Home Screen app keeps its own separate storage.</p>{/if}
{/snippet}

<section class="guest-library" aria-label="Shared library" bind:this={scrollElement}>
  {#if source}
    {#snippet playlistBack()}
      {#if selectedPlaylist}
        <!-- The only way back from an own playlist, so it stays when nothing is shared, under an honest name. -->
        <button type="button" aria-label={access.playlists?.mode === "all" || access.playlists?.mode === "selected" ? "Back to shared playlists" : "Back to playlists"} onclick={() => choose("playlists")}>←</button>
        {#if mineSelected || canExport}<button type="button" class="icon-button" aria-label="Playlist actions" aria-haspopup="menu" onclick={event => openMenu("playlist", event)}><MenuIcon name="more" /></button>{/if}
      {:else}{@render pageActions?.()}{/if}
    {/snippet}
    <div class="guest-library-filter sticky-toolbar">
      <ListHeader bind:value={query} {listName} oninput={() => { if (!playlistIndex) moveTo(0); }}
        trailing={playlistBack} />
    </div>
    {#if sources.length > 1}
      <Tabs label="Shared library sources" value={source} items={sources.map(item => ({ id: item, label: sourceNames[item] }))} onchange={id => choose(id as typeof source)} />
    {/if}
    {#if renaming !== null && selectedPlaylist}
      <form class="guest-rename" onsubmit={event => { event.preventDefault(); void renameMine(renaming ?? ""); }}>
        <input aria-label="Playlist name" bind:value={renaming} maxlength="160" />
        <button type="submit" class="primary">Rename</button>
      </form>
    {/if}
    {@render hintNote()}
    {#if playlistNotice}<p role="status">{playlistNotice}</p>{/if}
    {#if current?.failed}
      <p role="alert">Could not load {listName}.</p>
      <button type="button" onclick={() => retry++}>Retry</button>
    {:else if !current}
      <p role="status">Loading {listName}…</p>
    {:else if playlistIndex}
      {#if collections.length}
        {#if browserPlaylists}<h3 class="guest-group">Shared by the host</h3>{/if}
        {#each collections as collection (collection.id)}
          <button type="button" class="guest-playlist-row" onclick={() => choose("playlists", collection)}>{collection.name}</button>
        {/each}
      {/if}
      {#if browserPlaylists}
        <div class="guest-group-row">
          <h3 class="guest-group">Yours</h3>
          <button type="button" class="icon-button" aria-label="Your playlists actions" aria-haspopup="menu" onclick={event => openMenu("yours", event)}><MenuIcon name="more" /></button>
        </div>
        <p class="guest-note">Saved on this device</p>
        {#each mine as collection (collection.id)}
          <button type="button" class="guest-playlist-row" onclick={() => choose("playlists", collection)}>{collection.name}</button>
        {:else}
          <p>No playlists of your own yet.</p>
        {/each}
        <div class="guest-actions">
          <button type="button" class="primary" data-testid="guest-playlist-new" onclick={() => naming = ""}>New playlist</button>
        </div>
      {:else if !collections.length}
        <p>No matching playlists.</p>
      {/if}
    {:else if current.tracks?.length}
      <TrackList tracks={current.tracks} listLabel={listName} {onPlay} {onNext} {onQueue} {playingTrack}
        onPlaylist={canChooseDestination ? track => openPlaylistEditor(track) : undefined}
        reorderHandles={mineSelected} reorderCount={mineSelected ? current.total : undefined} reorderable={mineSelected && !query.trim()} onReorder={mineSelected && !query.trim() ? async (from, to) => { await call("move_playlist_entry", { collectionId: selectedPlaylist!.id, from, to }); retry++; } : undefined}
        removeContext={mineSelected ? "playlist" : undefined}
        onRemoveRow={mineSelected ? async (track, index) => { await call("remove_playlist_entries", { collectionId: selectedPlaylist!.id, positions: [(track as Track & { guestPosition?: number }).guestPosition ?? offset + index] }); retry++; } : undefined}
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
  {/if}
</section>

{#if browserPlaylists}<input bind:this={importInput} type="file" accept="application/json,.json" hidden onchange={event => { void importMine(event.currentTarget.files?.[0]); event.currentTarget.value = ""; }} />{/if}

{#if menu}
  <ActionMenu label={menu.kind === "yours" ? "Your playlists actions" : "Playlist actions"} role="menu" anchorRect={menu.rect} onClose={() => menu = null}>
    {#if menu.kind === "yours"}
      <button type="button" role="menuitem" onclick={() => fromMenu(() => importInput?.click())}><MenuIcon name="download" /><span>Import</span></button>
    {:else if mineSelected}
      {#if canCreate && playlistTool}<button type="button" role="menuitem" data-testid="guest-playlist-save" disabled={!selectedPlaylist?.trackCount} onclick={() => fromMenu(saveMineToHost)}><MenuIcon name="plus" /><span>Save to host</span></button>{/if}
      <button type="button" role="menuitem" onclick={() => fromMenu(exportMine)}><MenuIcon name="export" /><span>Export</span></button>
      <button type="button" role="menuitem" onclick={() => fromMenu(() => renaming = selectedPlaylist?.name ?? "")}><MenuIcon name="edit" /><span>Rename</span></button>
      <button type="button" role="menuitem" class="destructive" onclick={() => fromMenu(deleteMine)}><MenuIcon name="trash" /><span>Delete</span></button>
    {:else}
      <button type="button" role="menuitem" disabled={exporting} onclick={() => fromMenu(exportPlaylist)}><MenuIcon name="export" /><span>Export playlist</span></button>
    {/if}
  </ActionMenu>
{/if}

{#if editor}
  <PhoneSheet label="Add to playlist" title="Add to playlist" onClose={closePlaylistEditor}>
    <form class="playlist-editor" onsubmit={event => { event.preventDefault(); void writePlaylist(); }}>
      {#if destinations.length}
        <label>Playlist
          <select aria-label="Playlist" bind:value={destination} disabled={editing}>
            {#if browserPlaylists}<option value="">New playlist</option>{/if}
            {#if myDestinations.length && hostDestinations.length}
              <optgroup label="Yours">{#each myDestinations as row (row.id)}<option value={row.id}>{row.name}</option>{/each}</optgroup>
              <optgroup label="Shared by the host">{#each hostDestinations as row (row.id)}<option value={row.id}>{row.name}</option>{/each}</optgroup>
            {:else}
              {#each destinations as row (row.id)}<option value={row.id}>{row.name}</option>{/each}
            {/if}
          </select>
        </label>
      {/if}
      {#if !destination && browserPlaylists}<label>Name <input bind:value={playlistName} maxlength="160" disabled={editing} /></label>{/if}
      {#if playlistError}<p role="alert">{playlistError}</p>{/if}
      <button type="submit" class="primary" disabled={editing || (!destination && (!browserPlaylists || !playlistName.trim()))}>Add track</button>
    </form>
  </PhoneSheet>
{/if}

{#if naming !== null}
  <Dialog title="New playlist" size="sm" onClose={() => naming = null}>
    <form class="playlist-editor" onsubmit={event => { event.preventDefault(); void newMine(naming ?? ""); }}>
      <!-- svelte-ignore a11y_autofocus -->
      <label>Playlist name <input autofocus bind:value={naming} maxlength="160" /></label>
      <button type="submit" class="primary" disabled={!naming.trim()}>Create playlist</button>
    </form>
  </Dialog>
{/if}

<style>
  .guest-library { min-height: 0; flex: 1; overflow: auto; }
  .guest-library-filter { padding: var(--sai-top) 8px 0; }
  :global(.app-shell.phone) .guest-library-filter { padding-top: 0; }
  .guest-library :is(nav, .guest-library-pages) { display: flex; flex-wrap: wrap; gap: 6px; padding: 8px; }
  .guest-library p { margin-inline: 8px; }
  /* Flat list rows like the rest of the app (the bare buttons rendered as one fused grey block with rounded ends). */
  .guest-playlist-row { display: block; width: 100%; padding: 8px 12px; min-height: 48px; text-align: start; background: transparent; border: 0; border-bottom: 1px solid var(--line); border-radius: 0; box-shadow: none; font-weight: 600; }
  .guest-playlist-row:hover, .guest-playlist-row:focus-visible { background: var(--raised); }
  .guest-actions { align-items: center; }
  .guest-actions > button { box-sizing: border-box; height: 44px; min-height: 44px; margin: 0; padding-block: 0; display: inline-flex; align-items: center; justify-content: center; }
  .guest-group { margin: 12px 8px 0; font-size: 12px; text-transform: uppercase; letter-spacing: .04em; color: var(--muted); }
  .guest-note { margin: 0 8px; font-size: 12px; color: var(--muted); }
  .guest-actions, .guest-rename { display: flex; gap: 6px; padding: 8px; }
  .guest-group-row { display: flex; align-items: flex-end; justify-content: space-between; padding-inline-end: 8px; }
  .playlist-editor { display: grid; gap: 8px; padding: 8px; }
</style>
