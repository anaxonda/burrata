<script lang="ts">
  import { onMount } from "svelte";
  import NoteBody from "./NoteBody.svelte";
  import { openNoteEditor } from "./lib/note-editor";
  import { NOTES_CHANGED_EVENT, noteFor, type Note, type NoteKind } from "./lib/notes";

  let { kind, label, args, heading = "Note", addLabel = "Add note", showWhenEmpty = true, showEdit = true }: {
    kind: NoteKind;
    /** Name of the thing the note is about (shown in the editor). */
    label: string;
    /** notes_* arguments that address the target (without kind). */
    args: Record<string, unknown>;
    heading?: string;
    addLabel?: string;
    showWhenEmpty?: boolean;
    /** False when the page offers Add/Edit elsewhere (a ⋯ menu): the card then only shows the note. */
    showEdit?: boolean;
  } = $props();

  let note = $state<Note | null>(null);
  let revision = $state(0);
  onMount(() => {
    const refresh = () => revision++;
    window.addEventListener(NOTES_CHANGED_EVENT, refresh);
    return () => window.removeEventListener(NOTES_CHANGED_EVENT, refresh);
  });
  $effect(() => {
    void revision;
    const request = { ...args, kind };
    let current = true;
    void noteFor(request).then(result => { if (current) note = result?.note ?? null; }).catch(() => { if (current) note = null; });
    return () => { current = false; };
  });
  const edit = () => openNoteEditor({ target: { kind, label, args } });
</script>

{#if note}
  <aside class="note-card" aria-label={heading}>
    <header><strong>{heading}</strong>{#if showEdit}<button type="button" onclick={edit}>Edit</button>{/if}</header>
    <NoteBody body={note.body} />
  </aside>
{:else if showWhenEmpty}
  <button type="button" class="note-add" onclick={edit}>＋ {addLabel}</button>
{/if}

<style>
  .note-card{max-width:62ch;margin:8px 0;padding:8px 12px;border:1px solid var(--line);border-left:3px solid var(--note);border-radius:var(--preset-corner, 8px);background:color-mix(in srgb,var(--raised) 60%,transparent)}
  .note-card header{display:flex;justify-content:space-between;gap:12px;margin-bottom:3px;font-size:11px;color:var(--muted)}
  .note-card button,.note-add{padding:0 4px;border:0;background:transparent;color:var(--accent);font-size:11px;cursor:pointer}
  .note-add{margin:4px 0;color:var(--muted)}
  .note-add:hover{color:var(--accent)}
</style>
