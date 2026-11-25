<script lang="ts">
  import ActionMenu from "./ActionMenu.svelte";
  import MenuIcon from "./MenuIcon.svelte";
  import { modalDialog } from "./lib/modal-dialog";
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
  let name = $state("");
  let note = $state("");
  let saving = $state(false);
  let saveError = $state("");

  function edit(bookmark: SeekBookmarkMarker, focus: "name" | "note") {
    name = bookmark.name;
    note = bookmark.note;
    saveError = "";
    editing = { bookmark, focus };
  }
  function act(callback: () => unknown) { callback(); onClose(); }
  async function save(event: SubmitEvent) {
    event.preventDefault();
    if (!editing || !name.trim() || saving) return;
    saving = true;
    saveError = "";
    try {
      await onSave(editing.bookmark, name.trim(), note);
      editing = null;
      onClose();
    } catch (error) {
      saveError = error instanceof Error ? error.message : String(error);
    } finally {
      saving = false;
    }
  }
  function focusField(node: HTMLElement, field: "name" | "note") {
    if (editing?.focus === field) queueMicrotask(() => node.focus());
  }
</script>

{#if editing}
  <dialog class="bookmark-dialog" aria-labelledby="bookmark-dialog-title" use:modalDialog={() => { editing = null; onClose(); }}>
    <form onsubmit={save}>
      <h2 id="bookmark-dialog-title">Edit bookmark at {formatSeekTime(editing.bookmark.positionSeconds)}</h2>
      <label>Name<input aria-label="Bookmark name" maxlength="200" bind:value={name} use:focusField={"name"} /></label>
      <label>Note<textarea aria-label="Bookmark note" maxlength="4000" rows="4" bind:value={note} use:focusField={"note"}></textarea></label>
      {#if saveError}<p class="bookmark-dialog-error" role="alert">{saveError}</p>{/if}
      <footer>
        <button type="button" onclick={() => { editing = null; onClose(); }}>Cancel</button>
        <button class="primary" disabled={!name.trim() || saving}>Save</button>
      </footer>
    </form>
  </dialog>
{:else if request.kind === "add"}
  {@const position = request.positionSeconds}
  <ActionMenu role="menu" class="seek-bookmark-menu" label="Seek bar actions" anchor={request.anchor} {playerHeight} {onClose}>
    <button role="menuitem" class="primary-action" onclick={() => act(() => onAdd(position))}><MenuIcon name="plus" /><span>Add bookmark at {formatSeekTime(position)}</span></button>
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

<style>
  .bookmark-dialog{width:min(440px,calc(100% - 32px));max-height:calc(100dvh - 32px);overflow:auto;padding:20px;border:1px solid var(--line);border-radius:12px;background:var(--surface);color:var(--text)}
  .bookmark-dialog form{display:grid;gap:12px}
  .bookmark-dialog h2{margin:0;font-size:16px}
  .bookmark-dialog label{display:grid;gap:5px;font-size:13px}
  .bookmark-dialog textarea{resize:vertical;font:inherit}
  .bookmark-dialog footer{display:flex;justify-content:flex-end;gap:8px}
  .bookmark-dialog-error{margin:0;color:var(--danger,#e79a93);font-size:12px}
</style>
