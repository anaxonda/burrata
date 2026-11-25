<script lang="ts">
  import { onMount } from "svelte";
  import { formatSeekTime } from "./lib/seek-preview";
  import { shortArtistCredit } from "./lib/track-display";
  import { groupBookmarksByTrack, type TrackBookmark, type TrackBookmarkPage } from "./lib/track-bookmarks";

  let { call, query = "", onQuery, onPlayBookmark }: {
    call: <T = unknown>(command: string, args?: Record<string, unknown>) => Promise<T>;
    query?: string;
    onQuery: (query: string) => void;
    onPlayBookmark: (bookmark: TrackBookmark) => void | Promise<void>;
  } = $props();

  const pageSize = 200;
  let items = $state<TrackBookmark[]>([]);
  let total = $state(0);
  let loading = $state(false);
  let error = $state("");
  let generation = 0;
  const groups = $derived(groupBookmarksByTrack(items));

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
</script>

<section class="library-bookmarks" aria-label="Bookmarks">
  <div class="controls">
    <input type="search" aria-label="Filter bookmarks" placeholder="Filter bookmarks by name, note, title or artist…" value={query} oninput={event => onQuery(event.currentTarget.value)} />
    <small>{items.length} of {total} bookmarks</small>
  </div>
  {#if error}<p role="alert">{error}</p><button onclick={() => void load(query)}>Retry</button>{/if}
  {#if loading && !items.length}<p role="status">Loading bookmarks…</p>{/if}
  {#if !loading && !error && !items.length}
    <p>{query.trim() ? "No bookmarks match this filter." : "No bookmarks yet. Right-click the seek bar while a track plays to add one."}</p>
  {/if}
  <ul class="bookmark-groups">
    {#each groups as group (group.key)}
      {@const artist = shortArtistCredit(group.track.artist)}
      <li class="bookmark-group">
        <header>
          <strong>{group.track.title || "Untitled recording"}</strong>
          {#if artist.text}<span title={artist.truncated ? artist.full : undefined}>{artist.text}</span>{/if}
        </header>
        <ul>
          {#each group.bookmarks as bookmark (bookmark.id)}
            <li>
              <button class="bookmark-row" aria-label={`Play ${group.track.title} from ${bookmark.name} at ${formatSeekTime(bookmark.positionSeconds)}`} onclick={() => void onPlayBookmark(bookmark)}>
                <span class="bookmark-time">{formatSeekTime(bookmark.positionSeconds)}</span>
                <span class="bookmark-copy"><span class="bookmark-name">{bookmark.name}</span>{#if bookmark.note.trim()}<small class="bookmark-note">{bookmark.note}</small>{/if}</span>
              </button>
            </li>
          {/each}
        </ul>
      </li>
    {/each}
  </ul>
  {#if items.length < total}<button disabled={loading} onclick={() => void load(query, true)}>Load more</button>{/if}
</section>

<style>
  .library-bookmarks{display:flex;flex-direction:column;gap:1rem;min-width:0}
  .controls{display:flex;flex-wrap:wrap;align-items:center;gap:.5rem}
  .controls input{min-width:min(320px,100%);flex:0 1 420px}
  .bookmark-groups,.bookmark-group ul{list-style:none;margin:0;padding:0}
  .bookmark-groups{display:flex;flex-direction:column;gap:.75rem}
  .bookmark-group{padding:.6rem .75rem;border:1px solid var(--line);border-radius:8px;min-width:0}
  .bookmark-group header{display:flex;flex-wrap:wrap;align-items:baseline;gap:.25rem .6rem;margin-bottom:.4rem;min-width:0}
  .bookmark-group header strong{overflow-wrap:anywhere}
  .bookmark-group header span{color:var(--muted);font-size:.85rem;overflow-wrap:anywhere}
  .bookmark-row{display:flex;align-items:flex-start;gap:.75rem;width:100%;padding:.35rem .4rem;border:0;border-radius:5px;background:transparent;color:inherit;text-align:left;white-space:normal}
  .bookmark-row:hover{background:color-mix(in srgb,var(--accent) 12%,transparent)}
  .bookmark-time{flex:none;min-width:3.5rem;font-variant-numeric:tabular-nums;color:var(--accent)}
  .bookmark-copy{display:flex;flex-direction:column;gap:.15rem;min-width:0}
  .bookmark-name{overflow-wrap:anywhere}
  .bookmark-note{color:var(--muted);white-space:pre-wrap;overflow-wrap:anywhere}
</style>
