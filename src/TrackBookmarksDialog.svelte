<script lang="ts">
  import UndoNotice from "./UndoNotice.svelte";
  import { isRemoved } from "./lib/undo-removal.svelte";
  import { onMount } from "svelte";
  import { modalDialog } from "./lib/modal-dialog";
  import BookmarkEditDialog from "./BookmarkEditDialog.svelte";
  import { formatSeekTime } from "./lib/seek-preview";
  import type { SeekBookmarkMarker, TrackBookmark } from "./lib/track-bookmarks";
  import type { Track } from "./lib/types";

  let { track, call, onPlay, onSave, onDelete, onClose }: {
    track: Track;
    call: <T = unknown>(command: string, args?: Record<string, unknown>) => Promise<T>;
    onPlay: (bookmark: TrackBookmark) => void | Promise<void>;
    onSave: (bookmark: SeekBookmarkMarker, name: string, note: string) => Promise<unknown>;
    onDelete: (bookmark: SeekBookmarkMarker) => Promise<unknown> | void;
    onClose: () => void;
  } = $props();
  const titleId = $props.id();
  let items = $state<TrackBookmark[]>([]);
  let loading = $state(true);
  let failure = $state("");
  let editing = $state<TrackBookmark | null>(null);
  async function load() {
    try {
      const page = await call<TrackBookmark[] | { items: TrackBookmark[] }>("list_track_bookmarks", { track });
      items = (Array.isArray(page) ? page : page?.items ?? []).slice().sort((left, right) => left.positionSeconds - right.positionSeconds);
      failure = "";
    } catch (error) { failure = error instanceof Error ? error.message : String(error); }
    loading = false;
  }
  onMount(() => {
    void load();
    const reload = () => void load();
    window.addEventListener("track-bookmarks-changed", reload);
    return () => window.removeEventListener("track-bookmarks-changed", reload);
  });
  const shown = $derived(items.filter(bookmark => !isRemoved(`bookmark:${bookmark.id}`)));
  async function remove(bookmark: TrackBookmark) {
    await onDelete(bookmark);
    // Re-read the list: a refused delete must not look like it worked.
    await load();
  }
  async function save(bookmark: SeekBookmarkMarker, name: string, note: string) {
    await onSave(bookmark, name, note);
    await load();
  }
</script>
{#if editing}
  <BookmarkEditDialog bookmark={editing} focus="note" onSave={save} onClose={() => editing = null} />
{:else}
<dialog class="track-bookmarks-dialog" aria-labelledby={titleId} use:modalDialog={onClose}>
  <header><h2 id={titleId}>Bookmarks · {track.title}</h2><button type="button" class="close" aria-label="Close bookmarks" onclick={onClose}>×</button></header>
  {#if loading}<p class="muted">Loading…</p>
  {:else if failure}<p role="alert">{failure}</p>
  {:else if !shown.length}<p class="muted">No bookmarks on this track yet.</p>
  {:else}
    <ul>
      {#each shown as bookmark (bookmark.id)}
        <li>
          <button type="button" class="play" onclick={() => { void onPlay(bookmark); onClose(); }} title="Play from here">
            <strong>{formatSeekTime(bookmark.positionSeconds)}</strong>
            <span>{bookmark.name}{#if bookmark.note.trim()}<small>{bookmark.note}</small>{/if}</span>
          </button>
          <button type="button" aria-label={`Edit ${bookmark.name}`} onclick={() => editing = bookmark}>Edit</button>
          <button type="button" class="destructive danger" aria-label={`Delete ${bookmark.name}`} onclick={() => void remove(bookmark)}>Delete</button>
        </li>
      {/each}
    </ul>
  {/if}
  <UndoNotice local />
</dialog>
{/if}
<style>
  dialog { width: min(520px, calc(100vw - 24px)); max-height: calc(100dvh - 32px - var(--sai-top)); overflow: auto; padding: 14px; border: 1px solid var(--line); border-radius: var(--preset-corner, 12px); background: var(--surface); color: var(--text); }
  header { display: flex; align-items: center; justify-content: space-between; gap: 8px; }
  h2 { font-size: 1rem; margin: 0; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  ul { list-style: none; margin: 10px 0 0; padding: 0; display: grid; gap: 4px; }
  li { display: flex; align-items: center; gap: 6px; }
  .play { flex: 1; min-width: 0; display: flex; gap: 10px; align-items: baseline; text-align: left; min-height: 44px; background: transparent; border: 0; color: inherit; }
  .play strong { font-variant-numeric: tabular-nums; color: var(--accent); }
  .play span { display: grid; min-width: 0; } .play small { color: var(--muted); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .destructive { color: var(--danger, #f08a7c); }
  .muted { color: var(--muted); }
</style>
