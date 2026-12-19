<script lang="ts">
import { compareTrackText } from "./lib/track-sort";
  import { onMount, type Snippet } from "svelte";
  import LibrarySourcePicker from "./LibrarySourcePicker.svelte";
  import ListHeader from "./ListHeader.svelte";
  import { libraryOriginLabel, matchesLibraryCopySource } from "./lib/library";
  import ActionMenu from "./ActionMenu.svelte";
  import BookmarkEditDialog from "./BookmarkEditDialog.svelte";
  import type { SeekBookmarkMarker } from "./lib/track-bookmarks";
  import { formatSeekTime } from "./lib/seek-preview";
  import { shortArtistCredit } from "./lib/track-display";
  import { groupBookmarksByTrack, type TrackBookmark, type TrackBookmarkPage } from "./lib/track-bookmarks";

  let { call, query = "", entitySource = "", libraryServers = { jellyfin: false, subsonic: false }, onEntitySource, onQuery, onPlayBookmark, onSaveBookmark, mobileListActions }: {
    call: <T = unknown>(command: string, args?: Record<string, unknown>) => Promise<T>;
    query?: string;
    mobileListActions?: Snippet;
    entitySource?: string;
    libraryServers?: { jellyfin: boolean; subsonic: boolean };
    onEntitySource?: (selection: string) => void;
    onQuery: (query: string) => void;
    onPlayBookmark: (bookmark: TrackBookmark) => void | Promise<void>;
    onSaveBookmark?: (bookmark: SeekBookmarkMarker, name: string, note: string) => Promise<unknown>;
  } = $props();

  type BookmarkSort = "recent" | "title" | "position";
  const preferenceKey = "burrata.libraryBookmarks.view";
  function readPreferences(): { sort: BookmarkSort; grouped: boolean } {
    try {
      const saved = JSON.parse(globalThis.localStorage?.getItem(preferenceKey) ?? "null") as { sort?: unknown; grouped?: unknown } | null;
      return {
        sort: saved?.sort === "title" || saved?.sort === "position" ? saved.sort : "recent",
        grouped: saved?.grouped !== false,
      };
    } catch { return { sort: "recent", grouped: true }; }
  }
  const initial = readPreferences();
  const pageSize = 500;
  let items = $state<TrackBookmark[]>([]);
  let total = $state(0);
  let loading = $state(false);
  let error = $state("");
  let sort = $state<BookmarkSort>(initial.sort);
  let grouped = $state(initial.grouped);
  let source = $state("");
  let expanded = $state<string[]>([]);
  let menu = $state<{ bookmark: TrackBookmark; x: number; y: number } | null>(null);
  let editing = $state<TrackBookmark | null>(null);
  let generation = 0;

  const sourceLabel = (provider: string) => libraryOriginLabel(provider);
  const sources = $derived([...new Set(items.map(item => item.track?.provider).filter((value): value is string => Boolean(value)))].sort());
  const recency = (bookmark: TrackBookmark) => bookmark.updatedAt || bookmark.createdAt || "";
  const titleKey = (bookmark: TrackBookmark) => (bookmark.track?.title || "").toLocaleLowerCase();
  const visible = $derived.by(() => {
    const rows = items.filter(item => matchesLibraryCopySource(item.track?.provider, entitySource) && (!source || item.track?.provider === source));
    const compare = (left: TrackBookmark, right: TrackBookmark) =>
      sort === "recent" ? recency(right).localeCompare(recency(left)) || left.positionSeconds - right.positionSeconds
        : sort === "title" ? compareTrackText(titleKey(left), titleKey(right)) || left.positionSeconds - right.positionSeconds
          : left.positionSeconds - right.positionSeconds || compareTrackText(titleKey(left), titleKey(right));
    return [...rows].sort(compare);
  });
  // Groups follow the chosen order of their first bookmark; bookmarks within a track stay in position order.
  const groups = $derived(groupBookmarksByTrack(visible));

  function savePreferences() {
    try { globalThis.localStorage?.setItem(preferenceKey, JSON.stringify({ sort, grouped })); } catch { /* Preferences are optional. */ }
  }
  async function load(text: string, append = false) {
    const request = ++generation;
    loading = true;
    error = "";
    try {
      const page = await call<TrackBookmarkPage>("list_all_track_bookmarks", { query: text.trim() || null, limit: pageSize, offset: append ? items.length : 0 });
      if (request !== generation) return;
      const received = Array.isArray(page?.items) ? page.items : [];
      items = append ? [...items, ...received] : received;
      total = typeof page?.total === "number" ? page.total : items.length;
    } catch (reason) {
      if (request === generation) error = reason instanceof Error ? reason.message : String(reason);
    } finally {
      if (request === generation) loading = false;
    }
  }
  $effect(() => {
    const text = query;
    const timer = setTimeout(() => void load(text), import.meta.env.MODE === "test" ? 0 : 200);
    return () => { clearTimeout(timer); generation++; };
  });
  onMount(() => {
    const refresh = () => void load(query);
    window.addEventListener("track-bookmarks-changed", refresh);
    return () => window.removeEventListener("track-bookmarks-changed", refresh);
  });
  function toggleNote(id: string) {
    expanded = expanded.includes(id) ? expanded.filter(value => value !== id) : [...expanded, id];
  }
  function trackLabel(bookmark: TrackBookmark) {
    const artist = shortArtistCredit(bookmark.track?.artist);
    return `${bookmark.track?.title || "Untitled recording"}${artist.text ? ` — ${artist.text}` : ""}`;
  }
  function openActions(bookmark: TrackBookmark, trigger: HTMLElement, pointer?: MouseEvent) {
    trigger.focus();
    const rect = trigger.getBoundingClientRect();
    menu = { bookmark, x: pointer?.clientX ?? rect.left, y: pointer?.clientY ?? rect.bottom };
  }
</script>

{#snippet bookmarkRow(bookmark: TrackBookmark, showTrack: boolean)}
  {@const note = bookmark.note.trim()}
  {@const open = expanded.includes(bookmark.id)}
  <li class="bookmark-item" title={note || undefined}>
    <button class="bookmark-row" aria-label={`Play ${bookmark.track?.title ?? "recording"} from ${bookmark.name} at ${formatSeekTime(bookmark.positionSeconds)}`} onclick={() => void onPlayBookmark(bookmark)}
      oncontextmenu={(event) => { if (onSaveBookmark) { event.preventDefault(); openActions(bookmark, event.currentTarget, event); } }}
      onkeydown={(event) => { if (onSaveBookmark && (event.key === "ContextMenu" || (event.shiftKey && event.key === "F10"))) { event.preventDefault(); openActions(bookmark, event.currentTarget); } }}>
      <span class="bookmark-time">{formatSeekTime(bookmark.positionSeconds)}</span>
      <span class="bookmark-name">{bookmark.name}</span>
      {#if note && !open}<span class="bookmark-note">{note}</span>{/if}
      {#if showTrack}<span class="bookmark-track" title={bookmark.track?.artist ?? undefined}>{trackLabel(bookmark)}</span>{/if}
    </button>
    {#if onSaveBookmark}
      <button type="button" class="note-toggle" aria-label={`Actions for ${bookmark.name}`} onclick={(event) => openActions(bookmark, event.currentTarget)} aria-haspopup="menu">…</button>
    {/if}
    {#if note}
      <button type="button" class="note-toggle" aria-expanded={open} aria-label={`${open ? "Hide" : "Show"} the note for ${bookmark.name}`} title={open ? "Hide note" : "Show full note"} onclick={() => toggleNote(bookmark.id)}>{open ? "▴" : "▾"}</button>
      {#if open}<p class="bookmark-note-full">{bookmark.note}</p>{/if}
    {/if}
  </li>
{/snippet}

{#if menu}
  {@const current = menu}
  <ActionMenu role="menu" label={`Actions for ${current.bookmark.name}`} anchor={current} onClose={() => { menu = null; }}>
    <button class="primary-action" role="menuitem" onclick={() => { editing = current.bookmark; menu = null; }}>{current.bookmark.note.trim() ? "Edit note" : "Add note"}</button>
  </ActionMenu>
{/if}
{#if editing && onSaveBookmark}
  <BookmarkEditDialog bookmark={editing} noteOnly onSave={onSaveBookmark} onClose={() => { editing = null; }} />
{/if}

<section class="library-bookmarks" aria-label="Bookmarks">
  {#snippet bookmarkOptions()}
    {#if onEntitySource}<LibrarySourcePicker entity value={entitySource} servers={libraryServers} onchange={onEntitySource} />{/if}
    {#if sources.length > 1 || source}
      <select aria-label="Added from" bind:value={source}>
        <option value="">Added from: All</option>
        {#each sources as provider (provider)}<option value={provider}>{sourceLabel(provider)}</option>{/each}
      </select>
    {/if}
    <select aria-label="Sort bookmarks" bind:value={sort} onchange={savePreferences}>
      <option value="recent">Most recent</option>
      <option value="title">Track title</option>
      <option value="position">Position</option>
    </select>
    <div class="section-switcher" role="group" aria-label="Bookmark layout">
      <button type="button" aria-pressed={grouped} onclick={() => { grouped = true; savePreferences(); }}>By track</button>
      <button type="button" aria-pressed={!grouped} onclick={() => { grouped = false; savePreferences(); }}>Flat list</button>
    </div>
  {/snippet}
  <div class="controls">
    <ListHeader dock bind:value={() => query, onQuery} ariaLabel="Filter bookmarks" listName="bookmarks" options={bookmarkOptions} trailing={mobileListActions}
      activeCount={Number(Boolean(onEntitySource && entitySource)) + Number(Boolean(source))}
      onClear={() => { source = ""; onEntitySource?.(""); }} />
    <small>{visible.length === items.length ? `${items.length} of ${total}` : `${visible.length} shown · ${items.length} of ${total} loaded`} bookmarks</small>
  </div>
  {#if error}<p role="alert">{error}</p><button onclick={() => void load(query)}>Retry</button>{/if}
  {#if loading && !items.length}<p role="status">Loading bookmarks…</p>{/if}
  {#if !loading && !error && !visible.length}
    <p>{query.trim() || source || entitySource ? "No bookmarks match this filter." : "No bookmarks yet. Right-click the seek bar while a track plays to add one."}</p>
  {/if}
  {#if grouped}
    <ul class="bookmark-groups">
      {#each groups as group (group.key)}
        {@const artist = shortArtistCredit(group.track?.artist)}
        <li class="bookmark-group">
          <header>
            <strong>{group.track?.title || "Untitled recording"}</strong>
            {#if artist.text}<span title={artist.truncated ? artist.full : undefined}>{artist.text}</span>{/if}
            <small aria-label={`${group.bookmarks.length} ${group.bookmarks.length === 1 ? "bookmark" : "bookmarks"} on this track`}>{group.bookmarks.length} {group.bookmarks.length === 1 ? "bookmark" : "bookmarks"}</small>
          </header>
          <ul>{#each group.bookmarks as bookmark (bookmark.id)}{@render bookmarkRow(bookmark, false)}{/each}</ul>
        </li>
      {/each}
    </ul>
  {:else}
    <ul class="bookmark-flat">{#each visible as bookmark (bookmark.id)}{@render bookmarkRow(bookmark, true)}{/each}</ul>
  {/if}
  {#if items.length < total}<button disabled={loading} onclick={() => void load(query, true)}>Load more</button>{/if}
</section>

<style>
  .library-bookmarks{display:flex;flex-direction:column;gap:.75rem;min-width:0}
  .controls{display:flex;flex-wrap:wrap;align-items:center;gap:.5rem}
  .controls :global(.list-filter input){min-width:160px;flex:0 1 360px}
  .controls small{color:var(--muted)}
  .bookmark-groups,.bookmark-group ul,.bookmark-flat{list-style:none;margin:0;padding:0;min-width:0}
  .bookmark-groups{display:flex;flex-direction:column;gap:.35rem}
  .bookmark-group header{display:flex;align-items:baseline;gap:.5rem;min-width:0;padding:.3rem .4rem .15rem;font-size:13px}
  .bookmark-group header strong{min-width:0;overflow:hidden;text-overflow:ellipsis;white-space:nowrap}
  .bookmark-group header span{flex:0 1 auto;min-width:0;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;color:var(--muted);font-size:12px}
  .bookmark-group header small{flex:none;margin-inline-start:auto;color:var(--muted);font-size:11px;white-space:nowrap}
  .bookmark-item{display:flex;flex-wrap:wrap;align-items:center;gap:0 .25rem;min-width:0;border-bottom:1px solid var(--line)}
  .bookmark-item:hover{background:color-mix(in srgb,var(--raised) 72%,transparent)}
  .bookmark-row{display:flex;align-items:baseline;gap:.6rem;flex:1 1 0;min-width:0;min-height:32px;padding:.3rem .4rem;border:0;border-radius:0;background:transparent;color:inherit;text-align:left;white-space:nowrap;font-size:13px}
  .bookmark-time{flex:none;min-width:3.2rem;font-variant-numeric:tabular-nums;color:var(--accent)}
  .bookmark-name{flex:0 1 auto;min-width:0;max-width:40%;overflow:hidden;text-overflow:ellipsis}
  .bookmark-note{flex:1 1 0;min-width:0;overflow:hidden;text-overflow:ellipsis;color:var(--muted);font-size:12px}
  .bookmark-track{flex:0 1 auto;min-width:0;max-width:45%;margin-inline-start:auto;overflow:hidden;text-overflow:ellipsis;color:var(--muted);font-size:12px}
  .note-toggle{flex:none;width:28px;height:28px;padding:0;border:0;border-radius:50%;background:transparent;color:var(--muted);cursor:pointer}
  .note-toggle:hover{color:var(--accent)}
  /* Phone: wrap names, notes and track labels instead of truncating them; keep the note toggle a real touch target. */
  @media (max-width: PHONE_MAX_WIDTH){
    .bookmark-row{flex-wrap:wrap;white-space:normal;align-items:baseline;min-height:44px;row-gap:2px}
    .bookmark-name,.bookmark-note,.bookmark-track{max-width:none;flex:1 1 100%;overflow:visible;text-overflow:clip;overflow-wrap:anywhere;margin-inline-start:0}
    .bookmark-time{flex:0 0 auto}
    .bookmark-name{flex:1 1 0}
    .note-toggle{width:44px;height:44px}
    .bookmark-group header{flex-wrap:wrap}
    .bookmark-group header strong,.bookmark-group header span{white-space:normal;overflow-wrap:anywhere}
  }
  .bookmark-note-full{flex:1 0 100%;margin:0;padding:0 .6rem .45rem 4.2rem;color:var(--muted);font-size:12px;white-space:pre-wrap;overflow-wrap:anywhere}
</style>
