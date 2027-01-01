<script lang="ts">
  import { confirmDialog } from "./lib/confirm.svelte";
  import UndoNotice from "./UndoNotice.svelte";
  import { isRemoved, removeWithUndo, undoRemoval, undoState } from "./lib/undo-removal.svelte";
  import ConflictTexts from "./ConflictTexts.svelte";
  import { modalDialog } from "./lib/modal-dialog";
  import { formatSeekTime } from "./lib/seek-preview";
  import { noteTargetArgs, noteTargetTitle, trackEditorContext, type NoteEditorRequest } from "./lib/note-editor";
  import { defaultNoteLevel, noteFor, noteLevelChoices, removeNote, saveNote, type NoteLevel } from "./lib/notes";

  let { request, onClose }: { request: NoteEditorRequest; onClose: () => void } = $props();

  const titleId = $props.id();
  const context = $derived(trackEditorContext(request));
  const choices = $derived(request.target ? [] : noteLevelChoices(context));
  let kind = $state<NoteLevel>("track");
  let archive = $state<{ id: string; count: number }>();
  let body = $state("");
  let existing = $state(false);
  let anchored = $state(false);
  let saving = $state(false);
  let error = $state("");
  let loadedFor = "";

  $effect(() => {
    kind = request.target?.kind ?? request.initialKind ?? defaultNoteLevel(context);
    if (!request.target && !choices.some(choice => choice.kind === kind)) kind = choices[0]?.kind ?? "track";
  });
  $effect(() => {
    const args = noteTargetArgs(request, kind);
    const key = JSON.stringify(args);
    if (key === loadedFor) return;
    loadedFor = key;
    let current = true;
    archive = undefined; existing = false; body = ""; anchored = false; error = "";
    // A note just deleted is gone as far as the editor knows, until the delete is undone.
    if (isRemoved(noteKey(args))) return;
    void noteFor(args).then(result => {
      if (!current || !result.note) return;
      archive = { id: result.note.id, count: result.note.conflictCount ?? 0 };
      body = result.note.body; existing = true;
      anchored = result.note.positionSeconds !== undefined;
    }).catch(() => {});
    return () => { current = false; };
  });

  const noteKey = (args: object) => `note:${JSON.stringify(args)}`;
  const canAnchor = $derived(kind === "track" && request.currentPosition !== undefined);
  async function save(event: SubmitEvent) {
    event.preventDefault();
    if (!body.trim() || saving) return;
    saving = true; error = "";
    try {
      const args = noteTargetArgs(request, kind);
      // Writing this note again takes its pending delete back.
      if (undoState.current?.key === noteKey(args)) undoRemoval();
      await saveNote({ ...args, body, ...(canAnchor && anchored ? { positionSeconds: request.currentPosition } : {}) });
      onClose();
    } catch (failure) { error = failure instanceof Error ? failure.message : String(failure); }
    finally { saving = false; }
  }
  function remove() {
    const args = noteTargetArgs(request, kind);
    removeWithUndo({ key: noteKey(args), message: "Deleted note.", name: "the note", approval: { tools: ["delete_note"], target: args }, commit: () => removeNote(args),
      onError: failure => void confirmDialog(failure instanceof Error ? failure.message : String(failure), { title: "Could not delete the note", confirmLabel: "OK" }) });
    onClose();
  }
  const focusField = (node: HTMLElement) => queueMicrotask(() => node.focus());
</script>

<dialog class="note-dialog" aria-labelledby={titleId} use:modalDialog={onClose}>
  <form onsubmit={save}>
    <h2 id={titleId}>{existing ? "Edit note" : "Add note"}</h2>
    <p class="note-target">{noteTargetTitle(request)}</p>
    {#if choices.length > 1}
      <fieldset>
        <legend>Note about</legend>
        {#each choices as choice (choice.kind)}
          <label class="level"><input type="radio" name="note-level" value={choice.kind} bind:group={kind} /><span>{choice.label}<small>{choice.description}</small></span></label>
        {/each}
      </fieldset>
    {/if}
    {#if archive}<ConflictTexts domain="note" recordId={archive.id} count={archive.count} useText={text => body = text} />{/if}
    <label>Note<textarea aria-label="Note text" maxlength="8000" rows="6" bind:value={body} use:focusField placeholder="Bold **text**, italic *text*, [links](https://…) and - lists work"></textarea></label>
    {#if canAnchor}<label class="anchor"><input type="checkbox" bind:checked={anchored} /> Anchor to {formatSeekTime(request.currentPosition ?? 0)} on the progress bar</label>{/if}
    {#if error}<p class="note-error" role="alert">{error}</p>{/if}
    <footer>
      {#if existing}<button type="button" class="danger" disabled={saving} onclick={remove}>Delete note</button>{/if}
      <span class="spacer"></span>
      <button type="button" disabled={saving} onclick={onClose}>Cancel</button>
      <button class="primary" disabled={!body.trim() || saving}>Save</button>
    </footer>
  </form>
</dialog>

<style>
  .note-dialog{width:min(480px,calc(100% - 32px));max-height:calc(100dvh - 32px - var(--sai-top));overflow:auto;padding:20px;border:1px solid var(--line);border-radius:12px;background:var(--surface);color:var(--text)}
  .note-dialog form{display:grid;gap:12px}
  .note-dialog h2{margin:0;font-size:16px}
  .note-target{margin:0;color:var(--muted);font-size:12px;overflow-wrap:anywhere}
  fieldset{display:grid;gap:6px;margin:0;padding:8px 10px;border:1px solid var(--line);border-radius:8px}
  legend{padding:0 4px;font-size:12px;color:var(--muted)}
  .level{display:flex;gap:8px;align-items:flex-start;font-size:13px}
  .level small{display:block;color:var(--muted);font-size:11px}
  .note-dialog label{font-size:13px}
  .note-dialog form>label:not(.anchor){display:grid;gap:5px}
  .note-dialog textarea{resize:vertical;font:inherit}
  .anchor{display:flex;gap:6px;align-items:center}
  footer{display:flex;gap:8px;align-items:center}
  .spacer{flex:1}
  .danger{color:var(--danger,#e79a93)}
  .note-error{margin:0;color:var(--danger,#e79a93);font-size:12px}
</style>
