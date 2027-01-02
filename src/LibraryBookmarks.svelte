<script lang="ts">
  import { autoPage } from "./lib/auto-page";
  import EmptyState from "./EmptyState.svelte";
  import PageError from "./PageError.svelte";
  import MenuIcon from "./MenuIcon.svelte";
import { isPhone } from "./lib/phone.svelte";
const phone = $derived(isPhone());
import ListStatusLine from "./ListStatusLine.svelte";
  import { loadState, type ListFilterSpec, type ListFilterState } from "./lib/list-filters";
  import { compareTrackText } from "./lib/track-sort";
  import { onMount, type Snippet } from "svelte";
  import LibrarySourcePicker from "./LibrarySourcePicker.svelte";
  import ListHeader from "./ListHeader.svelte";
  import ListRow from "./ListRow.svelte";
  import { libraryOriginLabel, matchesLibraryCopySource } from "./lib/library";
  import ActionMenu from "./ActionMenu.svelte";
  import ListCount from "./ListCount.svelte";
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
  const touch = typeof matchMedia === "function" && matchMedia("(pointer: coarse)").matches;

  let filterState: ListFilterState = $state(loadState({ id: "bookmarks", sorts: [{ id: "recent" }, { id: "title" }, { id: "position" }], defaultSort: "recent", defaultDir: "desc", groups: ["track", "none"], defaultGroup: "track" }));
  const pageSize = 500;
  let items = $state<TrackBookmark[]>([]);
  let total = $state(0);
  let loading = $state(false);
  let error = $state("");
  const grouped = $derived(filterState.group !== "none");
  let expanded = $state<string[]>([]);
  let menu = $state<{ bookmark: TrackBookmark; x: number; y: number } | null>(null);
  let editing = $state<TrackBookmark | null>(null);
  let generation = 0;

  const sourceLabel = (provider: string) => libraryOriginLabel(provider);
  const sources = $derived([...new Set(items.map(item => item.track?.provider).filter((value): value is string => Boolean(value)))].sort());
  const filterSpec: ListFilterSpec = $derived({
    id: "bookmarks", sorts: [{ id: "recent", label: "Most recent" }, { id: "title", label: "Track title" }, { id: "position", label: "Position" }], defaultSort: "recent", defaultDir: "desc",
    sources: sources.map(provider => ({ id: provider, label: sourceLabel(provider) })), groups: ["track", "none"], defaultGroup: "track",
  });
  const recency = (bookmark: TrackBookmark) => bookmark.updatedAt || bookmark.createdAt || "";
  const titleKey = (bookmark: TrackBookmark) => (bookmark.track?.title || "").toLocaleLowerCase();
  const visible = $derived.by(() => {
    const rows = items.filter(item => matchesLibraryCopySource(item.track?.provider, entitySource) && (!filterState.sources.length || filterState.sources.includes(item.track?.provider ?? "")));
    const sign = filterState.dir === "desc" ? -1 : 1;
    // "Most recent" is newest first by default (direction desc); title and position read ascending by default.
    const compare = (left: TrackBookmark, right: TrackBookmark) =>
      filterState.sort === "recent" ? -sign * recency(right).localeCompare(recency(left)) || left.positionSeconds - right.positionSeconds
        : filterState.sort === "title" ? sign * compareTrackText(titleKey(left), titleKey(right)) || left.positionSeconds - right.positionSeconds
          : sign * (left.positionSeconds - right.positionSeconds) || compareTrackText(titleKey(left), titleKey(right));
    return [...rows].sort(compare);
  });
  // Groups follow the chosen order of their first bookmark; bookmarks within a track stay in position order.
  const groups = $derived(groupBookmarksByTrack(visible));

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
    <ListRow class="bookmark-row" icon="⚑" title={bookmark.name} meta={formatSeekTime(bookmark.positionSeconds)}
      subtitle={[showTrack ? trackLabel(bookmark) : "", note && !open ? note : ""].filter(Boolean).join(" · ")}
      label={`Play ${bookmark.track?.title ?? "recording"} from ${bookmark.name} at ${formatSeekTime(bookmark.positionSeconds)}`} onclick={() => void onPlayBookmark(bookmark)}
      onmenu={onSaveBookmark ? point => { menu = { bookmark, x: point.x, y: point.y }; } : undefined} menuLabel={`Actions for ${bookmark.name}`}>
      {#snippet trailing()}{#if note}<button type="button" class="note-toggle" aria-expanded={open} aria-label={`${open ? "Hide" : "Show"} the note for ${bookmark.name}`} title={open ? "Hide note" : "Show full note"} onclick={() => toggleNote(bookmark.id)}><svg viewBox="0 0 16 16" width="16" height="16" aria-hidden="true" class:open><path d="M3.5 6l4.5 4.5L12.5 6" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round" /></svg></button>{:else}<span class="note-toggle-slot" aria-hidden="true"></span>{/if}{/snippet}
    </ListRow>
    {#if note && open}<p class="bookmark-note-full">{bookmark.note}</p>{/if}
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
  {#snippet entitySourcePicker()}
    {#if onEntitySource}<LibrarySourcePicker inline entity value={entitySource} servers={libraryServers} onchange={onEntitySource} />{/if}
  {/snippet}
  <div class="controls">
    <ListHeader dock bind:value={() => query, onQuery} ariaLabel="Filter bookmarks" listName="bookmarks" spec={filterSpec} bind:filter={filterState} sourceControls={onEntitySource ? entitySourcePicker : undefined} resultCount={items.length || !(loading || error) ? visible.length : undefined} noun="bookmark" trailing={mobileListActions}
      activeCount={Number(Boolean(onEntitySource && entitySource))} />
    {#if (items.length || !(loading || error)) && (!phone || query || items.length !== total)}{#if visible.length === items.length}<ListCount shown={items.length} {total} noun="bookmark" />{:else}<small>{visible.length} shown · {items.length} of {total} loaded bookmarks</small>{/if}{/if}
  </div>
  <ListStatusLine spec={filterSpec} bind:filter={filterState} shown={visible.length} total={items.length} noun="bookmark" />
  {#if error}<PageError message={error} onRetry={() => void load(query)} />{/if}
  {#if loading && !items.length}<p role="status">Loading bookmarks…</p>{/if}
  {#if !loading && !error && !visible.length}
    {#if query.trim() || filterState.sources.length || entitySource}<EmptyState icon="search" title="No bookmarks match this filter" />{:else}<EmptyState icon="note" title="No bookmarks yet" hint={touch ? "While a track plays, open Now Playing and choose Add bookmark in the ••• menu." : "Right-click the seek bar while a track plays to add one."} />{/if}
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
  {#if items.length < total}<button use:autoPage={{ key: `${query}:${items.length}`, enabled: !loading && !error, onMore: () => load(query, true) }} disabled={loading} onclick={() => void load(query, true)}>Load more</button>{/if}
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
  .bookmark-item{display:block;min-width:0;list-style:none}
  .note-toggle{flex:none;width:44px;height:44px;padding:0;border:0;border-radius:50%;background:transparent;color:var(--muted);cursor:pointer}
  .note-toggle:hover{color:var(--accent)}
  .note-toggle svg{transition:transform .15s}
  .note-toggle svg.open{transform:rotate(180deg)}
  /* Rows without a note keep the toggle's width so the times line up down the list. */
  .note-toggle-slot{flex:none;width:44px;height:44px}
  /* Phone: the title has the first line to itself, artist and count share the second. */
  @media (max-width: PHONE_MAX_WIDTH){
    .bookmark-group header{flex-wrap:wrap}
    .bookmark-group header strong{flex:1 0 100%}
    .bookmark-group header span{flex:1 1 0;min-width:0;overflow:hidden;text-overflow:ellipsis;white-space:nowrap}
  }
  .bookmark-note-full{margin:0;padding:0 .6rem .45rem 60px;color:var(--muted);font-size:12px;white-space:pre-wrap;overflow-wrap:anywhere}
</style>
