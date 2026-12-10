<script lang="ts">
  import { onMount } from "svelte";
  import NoteEditor from "./NoteEditor.svelte";
  import { OPEN_NOTE_EDITOR, type NoteEditorRequest } from "./lib/note-editor";

  let request = $state<NoteEditorRequest | null>(null);
  onMount(() => {
    const open = (event: Event) => { request = (event as CustomEvent<NoteEditorRequest>).detail; };
    window.addEventListener(OPEN_NOTE_EDITOR, open);
    return () => window.removeEventListener(OPEN_NOTE_EDITOR, open);
  });
</script>

{#if request}<NoteEditor {request} onClose={() => request = null} />{/if}
