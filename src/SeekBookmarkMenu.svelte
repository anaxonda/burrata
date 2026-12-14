<script lang="ts">
  import ActionMenu from "./ActionMenu.svelte";
  import MenuIcon from "./MenuIcon.svelte";
  import BookmarkEditDialog from "./BookmarkEditDialog.svelte";
  import { formatSeekTime } from "./lib/seek-preview";
  import type { SeekBookmarkMarker, SeekBookmarkRequest } from "./lib/track-bookmarks";

  let { request, playerHeight = 90, onAdd, onSeek, onSave, onDelete, onClose }: {
    request: SeekBookmarkRequest;
    playerHeight?: number;
    onAdd: (positionSeconds: number) => Promise<unknown> | void;
    onSeek: (positionSeconds: number) => void;
    onSave: (bookmark: SeekBookmarkMarker, name: string, note: string) => Promise<unknown>;
    onDelete: (bookmark: SeekBookmarkMarker) => Promise<unknown> | void;
    onClose: () => void;
  } = $props();

  let editing = $state<{ bookmark: SeekBookmarkMarker; focus: "name" | "note" } | null>(null);
  function edit(bookmark: SeekBookmarkMarker, focus: "name" | "note") {
    editing = { bookmark, focus };
  }
  function act(callback: () => unknown) { callback(); onClose(); }
</script>

{#if editing}
  <BookmarkEditDialog bookmark={editing.bookmark} focus={editing.focus} {onSave} onClose={() => { editing = null; onClose(); }} />
{:else if request.kind === "add"}
  {@const position = request.positionSeconds}
  <ActionMenu role="menu" class="seek-bookmark-menu" label="Seek bar actions" title={formatSeekTime(position)} anchor={request.anchor} {playerHeight} {onClose}>
    <button role="menuitem" onclick={() => act(() => onSeek(position))}><MenuIcon name="play" /><span>Play from {formatSeekTime(position)}</span></button>
    <button role="menuitem" class="primary-action" onclick={() => act(() => onAdd(position))}><MenuIcon name="plus" /><span>Add bookmark at {formatSeekTime(position)}</span></button>
  </ActionMenu>
{:else if request.kind === "cluster"}
  <ActionMenu role="menu" class="seek-bookmark-menu" label="Bookmarks here" title={`Bookmarks (${request.bookmarks.length})`} closeLabel="Close bookmark list" anchor={request.anchor} {playerHeight} {onClose}>
    {#each request.bookmarks as bookmark (bookmark.id)}
      <button role="menuitem" onclick={() => act(() => onSeek(bookmark.positionSeconds))}><MenuIcon name="play" /><span>{formatSeekTime(bookmark.positionSeconds)} · {bookmark.name}</span></button>
    {/each}
    {#if request.bookmarks.length}<button role="menuitem" class="menu-section" onclick={() => edit(request.bookmarks[0], "name")}><MenuIcon name="edit" /><span>Edit first…</span></button>{/if}
  </ActionMenu>
{:else}
  {@const bookmark = request.bookmark}
  <ActionMenu role="menu" class="seek-bookmark-menu" label={`Bookmark ${bookmark.name}`} title={bookmark.name} subtitle={formatSeekTime(bookmark.positionSeconds)} closeLabel="Close bookmark actions" anchor={request.anchor} {playerHeight} {onClose}>
    <button role="menuitem" onclick={() => act(() => onSeek(bookmark.positionSeconds))}><MenuIcon name="play" /><span>Play from {formatSeekTime(bookmark.positionSeconds)}</span></button>
    <button role="menuitem" onclick={() => edit(bookmark, "name")}><MenuIcon name="edit" /><span>Rename</span></button>
    <button role="menuitem" onclick={() => edit(bookmark, "note")}><MenuIcon name="edit" /><span>{bookmark.note.trim() ? "Edit note" : "Add note"}</span></button>
    <button role="menuitem" class="menu-section destructive" onclick={() => act(() => onDelete(bookmark))}><MenuIcon name="remove" /><span>Delete bookmark</span></button>
  </ActionMenu>
{/if}
