<script lang="ts">
  import { sheetDialog } from "./lib/sheet-dialog";
  import ConflictTexts from "./ConflictTexts.svelte";
  import { formatSeekTime } from "./lib/seek-preview";
  import type { SeekBookmarkMarker } from "./lib/track-bookmarks";

  let { bookmark, focus = "note", noteOnly = false, onSave, onClose }: {
    bookmark: SeekBookmarkMarker;
    focus?: "name" | "note";
    noteOnly?: boolean;
    onSave: (bookmark: SeekBookmarkMarker, name: string, note: string) => Promise<unknown>;
    onClose: () => void;
  } = $props();

  const titleId = $props.id();
  let name = $state("");
  let note = $state("");
  let saving = $state(false);
  let saveError = $state("");

  $effect(() => {
    name = bookmark.name;
    note = bookmark.note;
    saveError = "";
  });

  async function save(event: SubmitEvent) {
    event.preventDefault();
    if ((!noteOnly && !name.trim()) || saving) return;
    saving = true;
    saveError = "";
    try {
      await onSave(bookmark, noteOnly ? bookmark.name : name.trim(), note);
      onClose();
    } catch (error) {
      saveError = error instanceof Error ? error.message : String(error);
    } finally {
      saving = false;
    }
  }
  function focusField(node: HTMLElement, field: "name" | "note") {
    if (focus === field) queueMicrotask(() => node.focus());
  }
</script>

<dialog class="bookmark-dialog" aria-labelledby={titleId} use:sheetDialog={onClose}>
  <form onsubmit={save}>
    <h2 id={titleId}>{noteOnly ? "Edit note" : "Edit bookmark"} at {formatSeekTime(bookmark.positionSeconds)}</h2>
    {#if !noteOnly}<label>Name<input aria-label="Bookmark name" maxlength="200" bind:value={name} use:focusField={"name"} /></label>{/if}
    <ConflictTexts domain="bookmark" recordId={bookmark.id} count={bookmark.conflictCount} useText={text => note = text} />
    <label>Note<textarea aria-label="Bookmark note" maxlength="4000" rows="4" bind:value={note} use:focusField={"note"}></textarea></label>
    {#if saveError}<p class="bookmark-dialog-error" role="alert">{saveError}</p>{/if}
    <footer>
      <button type="button" disabled={saving} onclick={onClose}>Cancel</button>
      <button class="primary" disabled={(!noteOnly && !name.trim()) || saving}>Save</button>
    </footer>
  </form>
</dialog>

<style>
  .bookmark-dialog{width:min(440px,calc(100% - 32px));max-height:calc(100dvh - 32px - var(--sai-top));overflow:auto;padding:20px;border:1px solid var(--line);border-radius:var(--preset-corner, 12px);background:var(--surface);color:var(--text)}
  .bookmark-dialog form{display:grid;gap:12px}
  .bookmark-dialog h2{margin:0;font-size:16px}
  .bookmark-dialog label{display:grid;gap:5px;font-size:13px}
  .bookmark-dialog textarea{resize:vertical;font:inherit}
  .bookmark-dialog footer{display:flex;justify-content:flex-end;gap:8px}
  .bookmark-dialog-error{margin:0;color:var(--danger,#e79a93);font-size:12px}
</style>
